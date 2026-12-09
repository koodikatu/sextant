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
            // The window opens once the settings are read, with the user's theme and layout.
            let settings_loaded = match sextant_ui::settings::default_path() {
                Some(path) => Some(sextant_ui::settings::watch(path, cx)),
                None => {
                    tracing::warn!("no home directory: using the default settings, unsaved");
                    None
                }
            };
            match sextant_ui::keymap::default_path() {
                Some(path) => sextant_ui::keymap::watch(path, cx),
                None => tracing::warn!("no home directory: using the default shortcuts only"),
            }
            // Read in the background: the window doesn't wait for it, and commands run before it
            // is read stay first.
            match sextant_ui::palette::default_state_path() {
                Some(path) => sextant_ui::palette::load_recent(path, cx).detach(),
                None => tracing::warn!("no home directory: recent commands are not remembered"),
            }

            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            cx.spawn(async move |cx| {
                if let Some(loaded) = settings_loaded {
                    loaded.await;
                }
                // Its retention limits are settings, so the query history opens after them.
                cx.update(|cx| match sextant_ui::queries::default_path() {
                    Some(path) => sextant_ui::queries::open(path, cx).detach(),
                    None => {
                        tracing::warn!("no home directory: the query history is kept until quit");
                        sextant_ui::queries::open_in_memory(cx).detach();
                    }
                });
                let opened = cx.update(sextant_ui::open_main_window);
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
