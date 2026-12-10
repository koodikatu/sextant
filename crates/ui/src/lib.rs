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
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use sextant_core::APP_ID;
use sextant_core::connection::ProfileId;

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
    // to read every window's tabs and may warn in any window.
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

/// Quits, once [`confirm_quit`] lets it.
fn quit(cx: &mut App) {
    confirm_quit(cx, |cx| cx.quit());
}

/// What runs once quitting may go ahead.
type Quitting = Box<dyn FnOnce(&mut App)>;

/// Runs `quit` once nothing would be lost silently, asking first:
///
/// 1. If editors in any window have unsaved changes, one question asks whether to lose them. It
///    shows in the first window that has some.
/// 2. Then, for each connection with an open transaction, the warning before closing it, naming
///    the connection. It shows in a window with a tab of that connection, or else in the active
///    window. Confirming rolls the transaction back.
///
/// Cancelling any of them keeps the app, the changes and the transactions, and `quit` never runs.
/// With nothing to ask, `quit` runs before this returns.
pub fn confirm_quit(cx: &mut App, quit: impl FnOnce(&mut App) + 'static) {
    let quit: Quitting = Box::new(quit);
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
    let Some(handle) = ask_in else {
        quit_after_transactions(quit, HashSet::new(), cx);
        return;
    };
    // Taken by the answer, or below if the question couldn't be asked.
    let pending = Rc::new(RefCell::new(Some(quit)));
    let answer = pending.clone();
    let asked = handle
        .update(cx, |_, window, cx| {
            window.activate_window();
            workspace::of_window(window, cx).is_some_and(|workspace| {
                workspace.update(cx, |workspace, cx| {
                    workspace.confirm_discard(
                        unsaved,
                        workspace::Discarding::Quit,
                        window,
                        cx,
                        move |_, cx| {
                            if let Some(quit) = answer.borrow_mut().take() {
                                // Deferred: the window that asked is still being updated.
                                cx.defer(move |cx| {
                                    quit_after_transactions(quit, HashSet::new(), cx)
                                });
                            }
                        },
                    )
                })
            })
        })
        .unwrap_or(false);
    if asked {
        return;
    }
    let quit = pending.borrow_mut().take();
    if let Some(quit) = quit {
        quit_after_transactions(quit, HashSet::new(), cx);
    }
}

/// Runs `quit` once no connection has an open transaction the user hasn't let go yet: warns
/// about the next one, rolls it back once confirmed, and goes on with the rest. `let_go` are the
/// connections already confirmed: one whose rollback failed is not asked about again, as
/// quitting closes its connection, which ends the transaction anyway.
fn quit_after_transactions(quit: Quitting, mut let_go: HashSet<ProfileId>, cx: &mut App) {
    let next = connections::manager(cx)
        .read(cx)
        .open_transactions()
        .into_iter()
        .find(|id| !let_go.contains(id));
    let Some((id, handle)) = next.and_then(|id| Some((id.clone(), window_showing(&id, cx)?)))
    else {
        quit(cx);
        return;
    };
    let_go.insert(id.clone());
    let pending = Rc::new(RefCell::new(Some((quit, let_go))));
    let confirmed = pending.clone();
    let asked = handle.update(cx, |_, window, cx| {
        window.activate_window();
        transactions::confirm_closing(
            &id,
            transactions::Closing::Quit,
            window,
            cx,
            move |_, cx| {
                if let Some((quit, let_go)) = confirmed.borrow_mut().take() {
                    cx.defer(move |cx| quit_after_transactions(quit, let_go, cx));
                }
            },
        );
    });
    if asked.is_err() {
        let taken = pending.borrow_mut().take();
        if let Some((quit, let_go)) = taken {
            quit_after_transactions(quit, let_go, cx);
        }
    }
}

/// The window to warn about `id`'s connection in: one with a tab of that connection, or else
/// the active window, or else any main window.
fn window_showing(id: &ProfileId, cx: &mut App) -> Option<AnyWindowHandle> {
    let windows = cx.windows();
    let shows = windows.iter().copied().find(|handle| {
        handle
            .update(cx, |_, window, cx| {
                workspace::of_window(window, cx)
                    .is_some_and(|workspace| workspace.read(cx).connection_tab(id).is_some())
            })
            .unwrap_or(false)
    });
    shows
        .or_else(|| cx.active_window())
        .or_else(|| windows.first().copied())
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

    /// Counts how often the `quit` given to [`confirm_quit`] runs.
    fn quit_counter() -> (Rc<std::cell::Cell<usize>>, impl FnOnce(&mut App) + 'static) {
        let count = Rc::new(std::cell::Cell::new(0));
        let counted = count.clone();
        (count, move |_: &mut App| counted.set(counted.get() + 1))
    }

    #[gpui_kit::test]
    async fn with_nothing_to_lose_quitting_goes_ahead_at_once(cx: &mut TestAppContext) {
        // No window at all, as on a platform that keeps running without one.
        cx.update(init);
        let (quit, counted) = quit_counter();
        cx.update(|cx| confirm_quit(cx, counted));
        assert_eq!(quit.get(), 1);

        // A window with no unsaved tab and no open transaction.
        cx.update(open_main_window).await.unwrap();
        let (quit, counted) = quit_counter();
        cx.update(|cx| confirm_quit(cx, counted));
        assert_eq!(quit.get(), 1, "before confirm_quit returned");
        assert!(!cx.has_pending_prompt());
    }

    #[gpui_kit::test]
    fn without_an_open_transaction_no_window_is_needed_to_warn(cx: &mut TestAppContext) {
        cx.update(init);
        let id = ProfileId::new("not-open");
        assert!(cx.update(|cx| window_showing(&id, cx)).is_none());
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
