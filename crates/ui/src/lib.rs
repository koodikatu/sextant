//! Sextant's user interface: gpui views, components, theme and keymap.
//!
//! Keep behavior in models that can be tested headlessly; `render` only maps state to elements.

pub mod i18n;
pub mod theme;

use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, Entity, FocusHandle, KeyBinding, SharedString, Task,
    TitlebarOptions, Window, WindowBounds, WindowOptions, actions, div, prelude::*, px, size,
};
use sextant_core::{APP_ID, APP_NAME};

use crate::theme::ActiveTokens as _;

actions!(
    sextant,
    [
        /// Quit the application.
        Quit,
        /// Close the active window.
        CloseWindow
    ]
);

/// Initializes gpui-kit, the message catalog and the theme, then registers global actions and the
/// default keymap. Call once at startup, before opening a window.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    i18n::init(cx);
    theme::init(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());
    // gpui resolves `secondary-` only for bindings loaded at runtime, so the static defaults name
    // the platform's main modifier: Command on macOS, Control elsewhere.
    let (quit, close_window) = if cfg!(target_os = "macos") {
        ("cmd-q", "cmd-w")
    } else {
        ("ctrl-q", "ctrl-w")
    };
    cx.bind_keys([
        KeyBinding::new(quit, Quit, None),
        KeyBinding::new(close_window, CloseWindow, None),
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
        focus_handle.focus(window, cx);
        let title = main_window_title(cx);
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .track_focus(&self.focus_handle)
            .on_action(|_: &CloseWindow, window, _| window.remove_window())
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .bg(tokens.surface_canvas)
            .text_color(tokens.text_primary)
            .text_xl()
            .child(self.title.clone())
    }
}

/// The main window's title: the product name, through the message catalog.
fn main_window_title(cx: &App) -> SharedString {
    crate::t!(cx, "main-window-title", app = APP_NAME)
}

/// The options for the main window: titled with the app name and centered on screen.
pub fn main_window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(main_window_title(cx)),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1200.), px(800.)),
            cx,
        ))),
        // Matches the desktop entry, so Wayland and X11 desktops show its name and icon.
        app_id: Some(APP_ID.to_owned()),
        ..Default::default()
    }
}

/// Opens the main window. Call [`init`] first.
///
/// The window opens asynchronously: the task resolves to the window and its [`RootView`] once it
/// is open. gpui-kit mounts the view inside its own root, which hosts dialogs, menus and
/// notifications.
pub fn open_main_window(
    cx: &mut App,
) -> Task<gpui_kit::Result<(AnyWindowHandle, Entity<RootView>)>> {
    let options = main_window_options(cx);
    tracing::info!("opening the main window");
    gpui_kit::open_window(options, cx, |window, cx| {
        theme::follow_system(window, cx);
        cx.new(|cx| RootView::new(window, cx))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Keystroke, TestAppContext, VisualTestContext};

    async fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<RootView>) {
        cx.update(init);
        cx.update(open_main_window).await.unwrap()
    }

    #[gpui_kit::test]
    async fn main_window_is_titled_with_app_name(cx: &mut TestAppContext) {
        let (window, view) = open(cx).await;
        let title = view.read_with(cx, |view, _| view.title().clone());
        assert_eq!(title.as_ref(), "Sextant");

        let mut vcx = VisualTestContext::from_window(window, cx);
        assert_eq!(vcx.window_title().as_deref(), Some("Sextant"));
    }

    #[gpui_kit::test]
    fn main_window_options_use_app_name(cx: &mut TestAppContext) {
        cx.update(init);
        let options = cx.update(|cx| main_window_options(cx));
        let title = options.titlebar.and_then(|t| t.title).map(String::from);
        assert_eq!(title.as_deref(), Some("Sextant"));
        assert_eq!(
            options.app_id.as_deref(),
            Some("io.github.koodikatu.Sextant")
        );
    }

    #[gpui_kit::test]
    async fn close_window_shortcut_closes_the_window(cx: &mut TestAppContext) {
        let (window, _) = open(cx).await;
        assert_eq!(cx.windows().len(), 1);

        cx.simulate_keystrokes(window, "secondary-w");
        cx.run_until_parked();

        assert!(cx.windows().is_empty());
    }

    #[gpui_kit::test]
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
