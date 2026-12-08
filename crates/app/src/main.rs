//! Sextant binary: bootstrap and wiring only.

fn main() {
    gpui_kit::application()
        // The icons gpui-kit's components draw; without them they render blank.
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            sextant_ui::init(cx);

            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let opened = sextant_ui::open_main_window(cx);
            cx.spawn(async move |cx| {
                if let Err(err) = opened.await {
                    // No logging infrastructure exists yet; stderr is the only channel at startup.
                    #[allow(clippy::print_stderr)]
                    {
                        eprintln!("failed to open the main window: {err:#}");
                    }
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            cx.activate(true);
        });
}
