//! Sextant binary: bootstrap and wiring only.

mod cli;
mod logging;

fn main() {
    // `args_os`, not `args`: `args` panics on an argument that is not valid UTF-8.
    let args = std::env::args_os().skip(1);
    if cli::parse(args.map(|arg| arg.to_string_lossy().into_owned())) == cli::Command::Version {
        // A command-line flag answers on stdout, before logging, windows or graphics start.
        #[allow(clippy::print_stdout)]
        {
            println!("{}", cli::version_line());
        }
        return;
    }

    // Held until exit: dropping it flushes the log file.
    let _logging = logging::init();

    gpui_kit::application()
        // The icons gpui-kit's components draw; without them they render blank.
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            sextant_ui::init(cx);
            match sextant_ui::connections::default_path() {
                Some(path) => sextant_ui::connections::load_with_os_keychain(path, cx).detach(),
                None => tracing::warn!("no home directory: connections can't be saved"),
            }
            match sextant_ui::keymap::default_path() {
                Some(path) => sextant_ui::keymap::watch(path, cx),
                None => tracing::warn!("no home directory: using the default shortcuts only"),
            }

            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let opened = sextant_ui::open_main_window(cx);
            cx.spawn(async move |cx| {
                if let Err(err) = opened.await {
                    tracing::error!("failed to open the main window: {err:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            cx.activate(true);
        });

    tracing::info!("{} exiting", sextant_core::APP_NAME);
}
