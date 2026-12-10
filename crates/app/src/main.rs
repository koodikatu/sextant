//! Sextant binary: bootstrap and wiring only.

mod cli;
mod logging;

fn main() {
    // `args_os`, not `args`: `args` panics on an argument that is not valid UTF-8.
    let args = std::env::args_os().skip(1);
    match cli::parse(args.map(|arg| arg.to_string_lossy().into_owned())) {
        cli::Command::Version => {
            // A command-line flag answers on stdout, before logging, windows or graphics start.
            #[allow(clippy::print_stdout)]
            {
                println!("{}", cli::version_line());
            }
            return;
        }
        cli::Command::Mcp => {
            // The MCP bridge: stdout carries the protocol, so nothing else may write to it, and
            // nothing is logged. It ends when the client closes stdin.
            if sextant_mcp::bridge::run_stdio().is_err() {
                std::process::exit(1);
            }
            return;
        }
        cli::Command::Run => {}
    }

    // Held until exit: dropping it flushes the log file.
    let _logging = logging::init();

    gpui_kit::application()
        // The icons gpui-kit's components draw; without them they render blank.
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            sextant_ui::init(cx);
            // Questions such as "Save the changes?" show in Sextant's themed prompt. macOS keeps
            // its native alert, which follows the system's look and keyboard conventions.
            #[cfg(not(target_os = "macos"))]
            sextant_ui::prompts::use_themed_prompts(cx);
            // A quit from the Dock, a logout or a shutdown asks first, like the Quit command.
            #[cfg(target_os = "macos")]
            sextant_ui::system_quit::answer_macos_quits(cx);
            // Run without an app bundle (`cargo run`), the Dock shows Sextant's icon, not the
            // generic one of an executable.
            #[cfg(target_os = "macos")]
            sextant_ui::app_icon::show_in_macos_dock();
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
            // is read stay first. The tour is offered once it is read.
            match sextant_ui::app_state::default_path() {
                Some(path) => sextant_ui::app_state::load(path, cx).detach(),
                None => tracing::warn!("no home directory: the app's state is not remembered"),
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
                // AI assistants' access follows its setting: off unless the user turned it on.
                // The socket opens off the UI thread, so it doesn't delay the window.
                cx.update(|cx| {
                    sextant_ui::assistants::watch(sextant_ui::assistants::default_socket_path(), cx)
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
