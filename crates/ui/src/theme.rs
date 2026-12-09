//! Sextant's theme: two palettes, the tokens derived from them, and their installation into
//! gpui-kit (ADR 0006).
//!
//! Views read colors with [`ActiveTokens::tokens`] and measurements from [`scale`]. gpui-kit's own
//! components are themed from the same tokens, so both always agree.

mod color;
mod palette;
pub mod scale;
mod tokens;

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeConfig, ThemeMode};
use gpui_kit::{App, Global, SharedString, Window, WindowAppearance};

pub use color::Color;
pub use palette::{Appearance, Hues, Palette};
pub use tokens::Tokens;

/// The tokens of both themes, kept for the lifetime of the app.
struct ThemeTokens {
    night: Tokens,
    day: Tokens,
}

impl Global for ThemeTokens {}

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

/// Derives both themes and installs them as gpui-kit's light and dark themes. Call after
/// `gpui_kit::init`.
pub(crate) fn init(cx: &mut App) {
    let night = Tokens::derive(&Palette::NIGHT);
    let day = Tokens::derive(&Palette::DAY);
    cx.set_global(ThemeTokens { night, day });

    let fonts = crate::fonts::theme_families(cx);
    let mode = Theme::global(cx).mode;
    let theme = Theme::global_mut(cx);
    theme.dark_theme = Rc::new(config("Sextant Night", &night, fonts.clone()));
    theme.light_theme = Rc::new(config("Sextant Day", &day, fonts));
    // Reloads the theme for the current mode from the configurations set above.
    Theme::change(mode, None, cx);
}

/// Shows the theme matching the window's appearance, and keeps following it when the system
/// switches between light and dark.
pub(crate) fn follow_system(window: &mut Window, cx: &mut App) {
    apply_appearance(window.appearance(), cx);
    window
        .observe_window_appearance(|window, cx| apply_appearance(window.appearance(), cx))
        .detach();
}

fn apply_appearance(appearance: WindowAppearance, cx: &mut App) {
    Theme::change(appearance, None, cx);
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

    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Hsla, Rgba, TestAppContext};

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
    fn the_theme_follows_the_system_appearance(cx: &mut TestAppContext) {
        start(cx);
        cx.update(|cx| {
            apply_appearance(WindowAppearance::Dark, cx);
            assert_eq!(cx.tokens().appearance, Appearance::Dark);
            apply_appearance(WindowAppearance::VibrantDark, cx);
            assert_eq!(cx.tokens().appearance, Appearance::Dark);
            apply_appearance(WindowAppearance::Light, cx);
            assert_eq!(cx.tokens().appearance, Appearance::Light);
            apply_appearance(WindowAppearance::VibrantLight, cx);
            assert_eq!(cx.tokens().appearance, Appearance::Light);
        });
    }
}
