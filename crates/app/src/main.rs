//! Sextant binary: bootstrap and wiring only.

use gpui::Application;

fn main() {
    Application::new().run(|cx| {
        sextant_ui::init(cx);

        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        if let Err(err) = sextant_ui::open_main_window(cx) {
            // No logging infrastructure exists yet; stderr is the only channel at startup.
            #[allow(clippy::print_stderr)]
            {
                eprintln!("failed to open the main window: {err:#}");
            }
            cx.quit();
            return;
        }
        cx.activate(true);
    });
}
