//! Sextant's user interface: gpui views, components, theme and keymap.
//!
//! Keep behavior in models that can be tested headlessly; `render` only maps state to elements.

pub mod commands;
pub mod connections;
pub mod fonts;
pub mod i18n;
pub mod keymap;
pub mod palette;
pub mod queries;
pub mod results;
pub mod safety;
pub mod schema_browser;
pub mod schema_model;
pub mod settings;
pub mod sql_editor;
pub mod theme;
pub mod transactions;
pub mod workspace;

use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Task, TitlebarOptions, WindowBounds,
    WindowOptions, actions, px, size,
};
use sextant_core::APP_ID;

pub use crate::workspace::Workspace;
use crate::workspace::main_window_title;

actions!(
    sextant,
    [
        /// Quit the application.
        Quit
    ]
);

/// Registers the bundled fallback fonts if the system needs them, initializes gpui-kit, the message
/// catalog, the theme and the default settings, then registers every command and applies the
/// default keymap. Call once at startup, before opening a window. To also use the user's settings
/// and keymap files, call [`settings::watch`] and
/// [`keymap::watch`] afterwards.
pub fn init(cx: &mut App) {
    // First: gpui-kit's theme resolves fonts while it initializes.
    fonts::init(cx);
    gpui_kit::init(cx);
    i18n::init(cx);
    theme::init(cx);
    settings::init(cx);
    // Deferred: the window the shortcut was pressed in is busy dispatching it, and `quit` needs
    // to read every window's tabs.
    cx.on_action(|_: &Quit, cx| cx.defer(quit));
    commands::register(
        cx,
        [
            commands::CommandSpec::new(Quit, |cx| crate::t!(cx, "command-quit"))
                .default_keys(&["secondary-q"]),
        ],
    );
    results::init(cx);
    workspace::init(cx);
    connections::init(cx);
    transactions::init(cx);
    schema_model::init(cx);
    schema_browser::init(cx);
    sql_editor::init(cx);
    queries::init(cx);
    keymap::init(cx);
}

/// Quits, after asking if editors in any window have unsaved changes. The question shows in the
/// first window that has some.
fn quit(cx: &mut App) {
    let mut unsaved = 0;
    let mut ask_in = None;
    for handle in cx.windows() {
        let count = handle
            .update(cx, |_, window, cx| {
                workspace::of_window(window, cx)
                    .map_or(0, |workspace| workspace.read(cx).dirty_tab_count(cx))
            })
            .unwrap_or(0);
        if count > 0 {
            unsaved += count;
            ask_in.get_or_insert(handle);
        }
    }
    let asked = ask_in.is_some_and(|handle| {
        handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                workspace::of_window(window, cx).is_some_and(|workspace| {
                    workspace.update(cx, |workspace, cx| {
                        workspace.confirm_discard(
                            unsaved,
                            workspace::AfterDiscard::Quit,
                            window,
                            cx,
                        )
                    })
                })
            })
            .unwrap_or(false)
    });
    if !asked {
        cx.quit();
    }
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
/// The window opens asynchronously: the task resolves to the window and its [`Workspace`] once
/// it is open. gpui-kit mounts the view inside its own root, which hosts dialogs, menus and
/// notifications.
pub fn open_main_window(
    cx: &mut App,
) -> Task<gpui_kit::Result<(AnyWindowHandle, Entity<Workspace>)>> {
    let options = main_window_options(cx);
    tracing::info!("opening the main window");
    let opening = gpui_kit::open_window(options, cx, |window, cx| {
        theme::follow_system(window, cx);
        cx.new(|cx| Workspace::new(window, cx))
    });
    cx.spawn(async move |cx| {
        let (window, workspace) = opening.await?;
        // Problems found in the settings and the keymap before the window existed show once it
        // is open.
        window.update(cx, |_, window, cx| {
            settings::show_problems(window, cx);
            keymap::show_problems(window, cx);
        })?;
        Ok((window, workspace))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Keystroke, TestAppContext, VisualTestContext};

    async fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Workspace>) {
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

    /// The headless text system has no fonts at all, like a system without font packages: the
    /// window opens with the bundled fonts named on the theme. macOS always has system fonts, so
    /// the check is skipped there.
    #[cfg(not(target_os = "macos"))]
    #[gpui_kit::test]
    async fn starts_with_the_bundled_fonts_on_a_system_without_fonts(cx: &mut TestAppContext) {
        use gpui_kit::component::ActiveTheme as _;

        assert!(cx.update(|cx| cx.text_system().all_font_names().is_empty()));
        let (_, view) = open(cx).await;
        view.read_with(cx, |_, cx| {
            assert_eq!(cx.theme().font_family.as_ref(), fonts::UI_FAMILY);
            assert_eq!(cx.theme().mono_font_family.as_ref(), fonts::MONO_FAMILY);
        });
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

        cx.simulate_keystrokes(window, "secondary-shift-w");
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
