//! Sextant's user interface: gpui views, components, theme and keymap.
//!
//! Keep behavior in models that can be tested headlessly; `render` only maps state to elements.

use gpui::{
    App, Bounds, Context, FocusHandle, KeyBinding, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions, actions, div, prelude::*, px, rgb, size,
};
use sextant_core::APP_NAME;

actions!(
    sextant,
    [
        /// Quit the application.
        Quit,
        /// Close the active window.
        CloseWindow
    ]
);

/// Registers global actions and the default keymap. Call once at startup.
pub fn init(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.bind_keys([
        KeyBinding::new("secondary-q", Quit, None),
        KeyBinding::new("secondary-w", CloseWindow, None),
    ]);
}

/// The root view of a Sextant window.
pub struct RootView {
    title: SharedString,
    focus_handle: FocusHandle,
}

impl RootView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window);
        let title: SharedString = APP_NAME.into();
        window.set_window_title(&title);
        Self {
            title,
            focus_handle,
        }
    }

    /// The text shown in the window's title bar.
    pub fn title(&self) -> &SharedString {
        &self.title
    }
}

impl Render for RootView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus_handle)
            .on_action(|_: &CloseWindow, window, _| window.remove_window())
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .bg(rgb(0x1e1e2e))
            .text_color(rgb(0xcdd6f4))
            .text_xl()
            .child(self.title.clone())
    }
}

/// The options for the main window: titled with the app name and centered on screen.
pub fn main_window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(APP_NAME.into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1200.), px(800.)),
            cx,
        ))),
        app_id: Some(APP_NAME.to_lowercase()),
        ..Default::default()
    }
}

/// Opens the main window.
pub fn open_main_window(cx: &mut App) -> gpui::Result<WindowHandle<RootView>> {
    cx.open_window(main_window_options(cx), |window, cx| {
        cx.new(|cx| RootView::new(window, cx))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Keystroke, TestAppContext, VisualTestContext};

    fn open(cx: &mut TestAppContext) -> WindowHandle<RootView> {
        cx.update(init);
        cx.update(open_main_window).unwrap()
    }

    #[gpui::test]
    fn main_window_is_titled_with_app_name(cx: &mut TestAppContext) {
        let handle = open(cx);
        let title = handle
            .read_with(cx, |view, _| view.title().clone())
            .unwrap();
        assert_eq!(title.as_ref(), "Sextant");

        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        assert_eq!(vcx.window_title().as_deref(), Some("Sextant"));
    }

    #[gpui::test]
    fn main_window_options_use_app_name(cx: &mut TestAppContext) {
        let options = cx.update(|cx| main_window_options(cx));
        let title = options.titlebar.and_then(|t| t.title).map(String::from);
        assert_eq!(title.as_deref(), Some("Sextant"));
        assert_eq!(options.app_id.as_deref(), Some("sextant"));
    }

    #[gpui::test]
    fn close_window_shortcut_closes_the_window(cx: &mut TestAppContext) {
        let handle = open(cx);
        assert_eq!(cx.windows().len(), 1);

        cx.simulate_keystrokes(handle.into(), "secondary-w");
        cx.run_until_parked();

        assert!(cx.windows().is_empty());
    }

    #[gpui::test]
    fn quit_is_bound_to_secondary_q(cx: &mut TestAppContext) {
        cx.update(init);
        let keystrokes: Vec<Keystroke> = cx.update(|cx| {
            cx.key_bindings()
                .borrow()
                .bindings_for_action(&Quit)
                .flat_map(|b| b.keystrokes().iter().map(|k| k.inner().clone()))
                .collect()
        });
        let expected = if cfg!(target_os = "macos") {
            "cmd-q"
        } else {
            "ctrl-q"
        };
        assert_eq!(keystrokes, [Keystroke::parse(expected).unwrap()]);
    }
}
