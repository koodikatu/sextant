//! Sextant's theme: two palettes, the tokens derived from them, and their installation into
//! gpui-kit (ADR 0006).
//!
//! Views read colors with [`ActiveTokens::tokens`] and measurements from [`scale`]. gpui-kit's own
//! components are themed from the same tokens, so both always agree.
//!
//! Which of the two themes shows is decided by the user's [`ThemePreference`]: by default the one
//! matching the system's appearance, or always the light or the dark one. The command palette
//! changes it; the settings read and save it through [`preference`], [`set_preference`] and
//! [`observe_preference`].

mod color;
mod palette;
pub mod scale;
mod tokens;

use std::rc::Rc;

use gpui_kit::base::Edges;
use gpui_kit::component::highlighter::HighlightThemeStyle;
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeConfig, ThemeMode};
use gpui_kit::{
    App, Global, Hsla, Pixels, Rgba, SharedString, Subscription, Window, WindowAppearance, actions,
};
pub use sextant_core::theme::ThemePreference;

pub use color::Color;
pub use palette::{Appearance, Hues, Palette};
pub use tokens::Tokens;

use crate::commands::{self, CommandSpec};

actions!(
    theme,
    [
        /// Show the light or the dark theme to match the system's appearance.
        FollowSystemTheme,
        /// Always show the light theme.
        UseLightTheme,
        /// Always show the dark theme.
        UseDarkTheme,
    ]
);

/// The tokens of both themes, kept for the lifetime of the app.
struct ThemeTokens {
    night: Tokens,
    day: Tokens,
}

impl Global for ThemeTokens {}

/// Which theme shows: the user's preference, and the system's appearance it may follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ThemeChoice {
    preference: ThemePreference,
    system: Appearance,
}

impl Global for ThemeChoice {}

impl ThemeChoice {
    /// The appearance to show.
    fn appearance(self) -> Appearance {
        match self.preference {
            ThemePreference::System => self.system,
            ThemePreference::Light => Appearance::Light,
            ThemePreference::Dark => Appearance::Dark,
        }
    }
}

/// Access to the tokens of the theme that is currently shown.
pub trait ActiveTokens {
    /// The tokens of the active theme: Night when the app is dark, Day when it is light.
    fn tokens(&self) -> &Tokens;
}

impl ActiveTokens for App {
    fn tokens(&self) -> &Tokens {
        let tokens = self.global::<ThemeTokens>();
        if self.theme().is_dark() {
            &tokens.night
        } else {
            &tokens.day
        }
    }
}

/// Derives both themes, installs them as gpui-kit's light and dark themes, and registers the
/// commands that choose between them. Call after `gpui_kit::init`.
///
/// Until a window reports its appearance, the system's appearance is the app's.
pub(crate) fn init(cx: &mut App) {
    let night = Tokens::derive(&Palette::NIGHT);
    let day = Tokens::derive(&Palette::DAY);
    cx.set_global(ThemeTokens { night, day });

    let fonts = crate::fonts::theme_families(cx);
    let theme = Theme::global_mut(cx);
    theme.dark_theme = Rc::new(config("Sextant Night", &night, fonts.clone()));
    theme.light_theme = Rc::new(config("Sextant Day", &day, fonts));
    theme.notification.margins = notification_margins();

    let system = appearance_of(cx.window_appearance());
    set_choice(
        ThemeChoice {
            preference: ThemePreference::default(),
            system,
        },
        cx,
    );

    cx.on_action(|_: &FollowSystemTheme, cx| set_preference(ThemePreference::System, cx));
    cx.on_action(|_: &UseLightTheme, cx| set_preference(ThemePreference::Light, cx));
    cx.on_action(|_: &UseDarkTheme, cx| set_preference(ThemePreference::Dark, cx));
    // No default shortcuts: switching themes is rare. Users can bind them in the keymap file.
    commands::register(
        cx,
        [
            CommandSpec::new(FollowSystemTheme, |cx| {
                crate::t!(cx, "command-follow-system-theme")
            }),
            CommandSpec::new(UseLightTheme, |cx| crate::t!(cx, "command-use-light-theme")),
            CommandSpec::new(UseDarkTheme, |cx| crate::t!(cx, "command-use-dark-theme")),
        ],
    );
}

/// The user's theme preference.
pub fn preference(cx: &App) -> ThemePreference {
    choice(cx).preference
}

/// Sets the user's theme preference and shows the theme it asks for in every window.
///
/// On macOS the native window frame and title bar follow it too. While the preference forces an
/// appearance, the windows report that appearance as the system's; once it follows the system
/// again, they report the real one.
pub fn set_preference(preference: ThemePreference, cx: &mut App) {
    cx.set_window_appearance(match preference {
        ThemePreference::System => None,
        ThemePreference::Light => Some(WindowAppearance::Light),
        ThemePreference::Dark => Some(WindowAppearance::Dark),
    });
    let choice = ThemeChoice {
        preference,
        ..choice(cx)
    };
    set_choice(choice, cx);
}

/// Calls `callback` with the new preference each time the theme preference changes, whether
/// from the command palette or through [`set_preference`]. Changes of the system's appearance
/// alone don't call it. Several changes within one update are reported once, with the final
/// preference. The callback runs as long as the subscription is kept.
pub fn observe_preference(
    cx: &mut App,
    mut callback: impl FnMut(ThemePreference, &mut App) + 'static,
) -> Subscription {
    let mut last = preference(cx);
    cx.observe_global::<ThemeChoice>(move |cx| {
        let current = preference(cx);
        if current != last {
            last = current;
            callback(current, cx);
        }
    })
}

/// Keeps track of the window's appearance, so the theme follows the system when the user's
/// preference says so, including when the system switches between light and dark.
pub(crate) fn follow_system(window: &mut Window, cx: &mut App) {
    system_appearance_changed(window.appearance(), cx);
    window
        .observe_window_appearance(|window, cx| {
            system_appearance_changed(window.appearance(), cx);
        })
        .detach();
}

/// Records the system's new appearance, and shows the matching theme if the preference follows
/// the system.
fn system_appearance_changed(appearance: WindowAppearance, cx: &mut App) {
    let choice = ThemeChoice {
        system: appearance_of(appearance),
        ..choice(cx)
    };
    set_choice(choice, cx);
}

fn choice(cx: &App) -> ThemeChoice {
    cx.try_global::<ThemeChoice>()
        .copied()
        .unwrap_or_else(|| ThemeChoice {
            preference: ThemePreference::default(),
            system: appearance_of(cx.window_appearance()),
        })
}

/// Stores `choice` and loads the theme it shows. The theme is loaded even when it was already
/// showing, so the configurations installed by [`init`] take effect.
fn set_choice(choice: ThemeChoice, cx: &mut App) {
    if cx.try_global::<ThemeChoice>() != Some(&choice) {
        cx.set_global(choice);
    }
    let mode = match choice.appearance() {
        Appearance::Dark => ThemeMode::Dark,
        Appearance::Light => ThemeMode::Light,
    };
    Theme::change(mode, None, cx);
}

fn appearance_of(appearance: WindowAppearance) -> Appearance {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => Appearance::Dark,
        WindowAppearance::Light | WindowAppearance::VibrantLight => Appearance::Light,
    }
}

/// How far notifications sit from the window's edges: the same on every side, so a notification in
/// the top right corner is as far from the top as from the right.
///
/// gpui-kit's default adds the height of its own title bar to the top margin, to keep
/// notifications clear of it. Sextant doesn't draw that title bar: its windows have the system's,
/// which sits outside the window's content.
fn notification_margins() -> Edges<Pixels> {
    Edges::all(scale::SPACE_LG)
}

/// Expresses the tokens as a gpui-kit theme, so its components use the same colors. `fonts` names
/// the interface and monospace families when the bundled fallback fonts are in use; `None` keeps
/// gpui-kit's platform defaults.
fn config(
    name: &'static str,
    tokens: &Tokens,
    fonts: Option<(SharedString, SharedString)>,
) -> ThemeConfig {
    let hex = |color: Color| Some(SharedString::from(color.to_hex()));

    let mut config = ThemeConfig::default();
    config.name = name.into();
    config.mode = match tokens.appearance {
        Appearance::Dark => ThemeMode::Dark,
        Appearance::Light => ThemeMode::Light,
    };
    if let Some((ui, mono)) = fonts {
        config.font_family = Some(ui);
        config.mono_font_family = Some(mono);
    }
    config.font_size = Some(f32::from(scale::TEXT_UI));
    config.mono_font_size = Some(f32::from(scale::TEXT_MONO));
    config.radius = Some(f32::from(scale::RADIUS_MD) as usize);
    config.radius_lg = Some(f32::from(scale::RADIUS_LG) as usize);

    let colors = &mut config.colors;
    colors.background = hex(tokens.surface_pane);
    colors.foreground = hex(tokens.text_primary);
    colors.muted = hex(tokens.surface_raised);
    colors.muted_foreground = hex(tokens.text_muted);
    colors.border = hex(tokens.border_subtle);
    colors.input = hex(tokens.border_strong);
    colors.ring = hex(tokens.border_focus);
    colors.caret = hex(tokens.accent);
    colors.selection = hex(tokens.state_selection);
    colors.link = hex(tokens.accent);

    colors.primary = hex(tokens.accent);
    colors.primary_foreground = hex(tokens.accent_contrast);
    colors.secondary = hex(tokens.surface_raised);
    colors.secondary_foreground = hex(tokens.text_primary);
    colors.accent = hex(tokens.state_hover);
    colors.accent_foreground = hex(tokens.text_primary);

    colors.success = hex(tokens.status_success);
    colors.warning = hex(tokens.status_warning);
    colors.danger = hex(tokens.status_danger);
    colors.danger_foreground = hex(tokens.status_danger_contrast);
    colors.info = hex(tokens.status_info);

    colors.popover = hex(tokens.surface_popover);
    colors.popover_foreground = hex(tokens.text_primary);

    colors.sidebar = hex(tokens.surface_chrome);
    colors.sidebar_foreground = hex(tokens.text_primary);
    colors.sidebar_border = hex(tokens.border_subtle);
    colors.title_bar = hex(tokens.surface_chrome);
    colors.title_bar_border = hex(tokens.border_subtle);
    colors.status_bar = hex(tokens.surface_chrome);
    colors.status_bar_border = hex(tokens.border_subtle);
    colors.tab_bar = hex(tokens.surface_chrome);
    colors.tab = hex(tokens.surface_chrome);
    colors.tab_foreground = hex(tokens.text_muted);
    colors.tab_active = hex(tokens.surface_canvas);
    colors.tab_active_foreground = hex(tokens.text_primary);

    colors.list = hex(tokens.surface_pane);
    colors.list_hover = hex(tokens.state_hover);
    colors.list_active = hex(tokens.state_selected);
    colors.list_even = hex(tokens.grid_stripe);
    colors.table = hex(tokens.surface_pane);
    colors.table_head = hex(tokens.surface_pane);
    colors.table_head_foreground = hex(tokens.text_muted);
    colors.table_hover = hex(tokens.state_hover);
    colors.table_active = hex(tokens.state_selected);
    colors.table_active_border = hex(tokens.border_focus);
    colors.table_even = hex(tokens.grid_stripe);
    colors.table_row_border = hex(tokens.border_subtle);

    config.highlight = highlight_style(tokens);
    config
}

/// The code editor's colors: its background, line numbers and the highlight of each kind of SQL
/// token, by the names the SQL highlighter gives them (`sql_editor::Highlight::name`).
///
/// gpui-kit can only build a highlight style for a token from its theme file format, so the
/// syntax colors are read from that format; the editor's own colors are set directly.
fn highlight_style(tokens: &Tokens) -> Option<HighlightThemeStyle> {
    let style = |color: Color| serde_json::json!({ "color": color.to_hex() });
    let syntax = serde_json::json!({
        "syntax": {
            "keyword": style(tokens.syntax_keyword),
            "string": style(tokens.syntax_string),
            "number": style(tokens.syntax_number),
            "comment": style(tokens.syntax_comment),
            "operator": style(tokens.syntax_operator),
            "type": style(tokens.syntax_type),
            "function": style(tokens.syntax_function),
            "variable.special": style(tokens.syntax_function),
        },
    });
    let mut highlight: HighlightThemeStyle = serde_json::from_value(syntax)
        .inspect_err(|err| tracing::warn!(%err, "cannot build the editor's highlight style"))
        .ok()?;
    let hsla = |color: Color| Some(Hsla::from(Rgba::from(color)));
    highlight.editor_background = hsla(tokens.surface_pane);
    highlight.editor_foreground = hsla(tokens.text_primary);
    highlight.editor_active_line = hsla(tokens.state_hover);
    highlight.editor_line_number = hsla(tokens.text_faint);
    highlight.editor_active_line_number = hsla(tokens.text_muted);
    Some(highlight)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};

    /// A gpui color as 8-bit channels, so colors that took different routes compare exactly.
    fn channels(color: Hsla) -> [u8; 4] {
        let rgba = Rgba::from(color);
        [rgba.r, rgba.g, rgba.b, rgba.a].map(|channel| (channel * 255.0).round() as u8)
    }

    fn of(color: Color) -> [u8; 4] {
        [color.r, color.g, color.b, color.a]
    }

    fn start(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            init(cx);
        });
    }

    #[gpui_kit::test]
    fn tokens_follow_the_theme_mode(cx: &mut TestAppContext) {
        start(cx);
        cx.update(|cx| {
            Theme::change(ThemeMode::Dark, None, cx);
            assert_eq!(*cx.tokens(), Tokens::derive(&Palette::NIGHT));
            assert_eq!(cx.theme().theme_name().as_ref(), "Sextant Night");

            Theme::change(ThemeMode::Light, None, cx);
            assert_eq!(*cx.tokens(), Tokens::derive(&Palette::DAY));
            assert_eq!(cx.theme().theme_name().as_ref(), "Sextant Day");
        });
    }

    #[gpui_kit::test]
    fn notifications_sit_as_far_from_the_top_as_from_the_right(cx: &mut TestAppContext) {
        start(cx);
        for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Dark] {
            cx.update(|cx| {
                Theme::change(mode, None, cx);
                let margins = cx.theme().notification.margins.clone();
                assert_eq!(margins, Edges::all(scale::SPACE_LG), "{mode:?}");
                assert_eq!(margins.top, margins.right, "{mode:?}");
            });
        }
    }

    #[gpui_kit::test]
    async fn a_notification_sits_in_the_top_right_corner(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::component::notification::Notification;
        use gpui_kit::test::TestQueryExt as _;

        cx.update(crate::init);
        let (window, _) = cx.update(crate::open_main_window).await.unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.push_notification(Notification::new().title("A notification"), cx);
        })
        .unwrap();
        // Let the notification finish sliding in.
        for _ in 0..10 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(100));
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.update_window(window, |_, window, _| {
            let viewport = window.viewport_size();
            let toast = window
                .elements()
                .into_iter()
                .find(|element| {
                    let path = element.path();
                    path.iter()
                        .any(|id| format!("{id:?}").contains("notification-list"))
                        && path
                            .last()
                            .is_some_and(|id| format!("{id:?}") == "Name(\"notification\")")
                })
                .expect("the notification is shown");
            let bounds = toast.bounds();
            assert!(toast.visible(), "{bounds:?}");
            let top = bounds.top();
            let right = viewport.width - bounds.right();
            assert_eq!(top, right, "{bounds:?} in {viewport:?}");
            assert_eq!(top, scale::SPACE_LG, "{bounds:?} in {viewport:?}");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn the_editor_highlights_sql_with_the_syntax_tokens(cx: &mut TestAppContext) {
        use crate::sql_editor::Highlight;
        use gpui_kit::base::input::HighlightStyleResolver as _;

        start(cx);
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            cx.update(|cx| {
                Theme::change(mode, None, cx);
                let tokens = *cx.tokens();
                let highlight = cx.theme().highlight_theme.clone();
                let color_of = |kind: Highlight| {
                    highlight
                        .style(kind.name())
                        .and_then(|style| style.color)
                        .map(channels)
                };
                for (kind, token) in [
                    (Highlight::Keyword, tokens.syntax_keyword),
                    (Highlight::String, tokens.syntax_string),
                    (Highlight::Number, tokens.syntax_number),
                    (Highlight::Comment, tokens.syntax_comment),
                    (Highlight::Operator, tokens.syntax_operator),
                    (Highlight::Type, tokens.syntax_type),
                    (Highlight::Parameter, tokens.syntax_function),
                ] {
                    assert_eq!(color_of(kind), Some(of(token)), "{kind:?} in {mode:?}");
                }
                let style = &highlight.style;
                assert_eq!(
                    style.editor_background.map(channels),
                    Some(of(tokens.surface_pane))
                );
                assert_eq!(
                    style.editor_line_number.map(channels),
                    Some(of(tokens.text_faint))
                );
            });
        }
    }

    #[gpui_kit::test]
    fn gpui_kit_components_use_the_tokens(cx: &mut TestAppContext) {
        start(cx);
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            cx.update(|cx| {
                Theme::change(mode, None, cx);
                let tokens = *cx.tokens();
                let theme = cx.theme();
                let pairs = [
                    (theme.background, tokens.surface_pane),
                    (theme.foreground, tokens.text_primary),
                    (theme.muted_foreground, tokens.text_muted),
                    (theme.border, tokens.border_subtle),
                    (theme.input, tokens.border_strong),
                    (theme.ring, tokens.border_focus),
                    (theme.primary, tokens.accent),
                    (theme.primary_foreground, tokens.accent_contrast),
                    (theme.danger, tokens.status_danger),
                    (theme.success, tokens.status_success),
                    (theme.warning, tokens.status_warning),
                    (theme.popover, tokens.surface_popover),
                    (theme.sidebar, tokens.surface_chrome),
                    (theme.status_bar, tokens.surface_chrome),
                    (theme.tab_active, tokens.surface_canvas),
                    (theme.selection, tokens.state_selection),
                    (theme.table_hover, tokens.state_hover),
                    (theme.table_active, tokens.state_selected),
                    (theme.table_even, tokens.grid_stripe),
                ];
                for (index, (themed, token)) in pairs.into_iter().enumerate() {
                    assert_eq!(channels(themed), of(token), "pair {index} in {mode:?}");
                }
                assert_eq!(theme.font_size, scale::TEXT_UI);
                assert_eq!(theme.mono_font_size, scale::TEXT_MONO);
                assert_eq!(theme.radius, scale::RADIUS_MD);
                assert_eq!(theme.radius_lg, scale::RADIUS_LG);
            });
        }
    }

    #[test]
    fn the_config_names_fonts_only_when_given_them() {
        let tokens = Tokens::derive(&Palette::NIGHT);
        let defaults = config("Defaults", &tokens, None);
        assert_eq!(defaults.font_family, None);
        assert_eq!(defaults.mono_font_family, None);

        let named = config("Named", &tokens, Some(("Sans".into(), "Mono".into())));
        assert_eq!(named.font_family.as_deref(), Some("Sans"));
        assert_eq!(named.mono_font_family.as_deref(), Some("Mono"));
    }

    #[gpui_kit::test]
    fn the_theme_uses_the_bundled_fonts_when_they_are_in_use(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(crate::fonts::register_if_needed(cx, &[]));
        });
        start(cx);
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            cx.update(|cx| {
                Theme::change(mode, None, cx);
                let theme = cx.theme();
                assert_eq!(
                    theme.font_family.as_ref(),
                    crate::fonts::UI_FAMILY,
                    "{mode:?}"
                );
                assert_eq!(
                    theme.mono_font_family.as_ref(),
                    crate::fonts::MONO_FAMILY,
                    "{mode:?}"
                );
            });
        }
    }

    #[gpui_kit::test]
    fn the_theme_follows_the_system_appearance_by_default(cx: &mut TestAppContext) {
        start(cx);
        cx.update(|cx| {
            assert_eq!(preference(cx), ThemePreference::System);
            for (system, shown) in [
                (WindowAppearance::Dark, Appearance::Dark),
                (WindowAppearance::Light, Appearance::Light),
                (WindowAppearance::VibrantDark, Appearance::Dark),
                (WindowAppearance::VibrantLight, Appearance::Light),
            ] {
                system_appearance_changed(system, cx);
                assert_eq!(cx.tokens().appearance, shown, "{system:?}");
                assert_eq!(cx.theme().is_dark(), shown == Appearance::Dark);
            }
        });
    }

    #[gpui_kit::test]
    fn a_light_or_dark_preference_overrides_the_system(cx: &mut TestAppContext) {
        start(cx);
        cx.update(|cx| {
            system_appearance_changed(WindowAppearance::Light, cx);
            set_preference(ThemePreference::Dark, cx);
            assert_eq!(preference(cx), ThemePreference::Dark);
            assert_eq!(*cx.tokens(), Tokens::derive(&Palette::NIGHT));
            assert_eq!(cx.theme().theme_name().as_ref(), "Sextant Night");

            // The system switching doesn't change a forced theme.
            system_appearance_changed(WindowAppearance::Dark, cx);
            system_appearance_changed(WindowAppearance::Light, cx);
            assert_eq!(cx.tokens().appearance, Appearance::Dark);

            set_preference(ThemePreference::Light, cx);
            system_appearance_changed(WindowAppearance::Dark, cx);
            assert_eq!(*cx.tokens(), Tokens::derive(&Palette::DAY));

            // Following the system again shows its latest appearance at once.
            set_preference(ThemePreference::System, cx);
            assert_eq!(cx.tokens().appearance, Appearance::Dark);
            system_appearance_changed(WindowAppearance::Light, cx);
            assert_eq!(cx.tokens().appearance, Appearance::Light);
        });
    }

    #[gpui_kit::test]
    fn observers_hear_preference_changes_only(cx: &mut TestAppContext) {
        start(cx);
        let heard = Rc::new(std::cell::RefCell::new(Vec::new()));
        let subscription = cx.update(|cx| {
            let heard = heard.clone();
            observe_preference(cx, move |preference, _| heard.borrow_mut().push(preference))
        });
        cx.update(|cx| set_preference(ThemePreference::Dark, cx));
        cx.update(|cx| system_appearance_changed(WindowAppearance::Dark, cx));
        cx.update(|cx| set_preference(ThemePreference::Dark, cx));
        cx.update(|cx| set_preference(ThemePreference::System, cx));
        cx.update(|cx| system_appearance_changed(WindowAppearance::Light, cx));
        // Changes within one update are reported once, with the final preference.
        cx.update(|cx| {
            set_preference(ThemePreference::Dark, cx);
            set_preference(ThemePreference::Light, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            *heard.borrow(),
            [
                ThemePreference::Dark,
                ThemePreference::System,
                ThemePreference::Light
            ]
        );

        drop(subscription);
        cx.update(|cx| set_preference(ThemePreference::Dark, cx));
        cx.run_until_parked();
        assert_eq!(heard.borrow().len(), 3, "a dropped subscription is silent");
    }

    #[gpui_kit::test]
    fn the_commands_are_registered_without_default_shortcuts(cx: &mut TestAppContext) {
        cx.update(crate::init);
        cx.update(|cx| {
            for (name, label) in [
                ("theme::FollowSystemTheme", "Follow the system theme"),
                ("theme::UseLightTheme", "Use the light theme"),
                ("theme::UseDarkTheme", "Use the dark theme"),
            ] {
                let command = crate::commands::find(cx, name).expect(name);
                assert_eq!(command.label(cx).as_ref(), label);
                assert_eq!(command.key_context(), None, "{name} applies everywhere");
                assert!(command.defaults().is_empty(), "{name}");
            }
        });
    }

    /// Opens the command palette in `window` and runs the best match for `query`.
    fn run_from_palette(cx: &mut TestAppContext, window: AnyWindowHandle, query: &str) {
        let render = |cx: &mut TestAppContext| {
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.run_until_parked();
        };
        cx.simulate_keystrokes(window, "secondary-shift-p");
        render(cx);
        cx.simulate_input(window, query);
        render(cx);
        cx.simulate_keystrokes(window, "enter");
        render(cx);
    }

    #[gpui_kit::test]
    async fn the_command_palette_switches_the_theme(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (window, _) = cx.update(crate::open_main_window).await.unwrap();
        cx.run_until_parked();
        let shown =
            |cx: &mut TestAppContext| cx.update(|cx| (preference(cx), cx.tokens().appearance));
        // The test platform's windows are light.
        assert_eq!(shown(cx), (ThemePreference::System, Appearance::Light));

        run_from_palette(cx, window, "dark theme");
        assert_eq!(shown(cx), (ThemePreference::Dark, Appearance::Dark));

        run_from_palette(cx, window, "light theme");
        assert_eq!(shown(cx), (ThemePreference::Light, Appearance::Light));

        cx.update(|cx| system_appearance_changed(WindowAppearance::Dark, cx));
        run_from_palette(cx, window, "system theme");
        assert_eq!(shown(cx), (ThemePreference::System, Appearance::Dark));
    }
}
