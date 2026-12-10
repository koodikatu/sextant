//! The design tokens: every color the interface uses, derived from a [`Palette`].

use sextant_core::connection::ProfileColor;

use super::{Appearance, Color, Hues, Palette};

/// Every color the interface uses, named by its role.
///
/// Views take their colors from here (`cx.tokens()`), never from literals. The same names, with
/// usage notes, are in the design system this module implements (ADR 0006).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tokens {
    /// Light or dark.
    pub appearance: Appearance,

    /// Window chrome: sidebar, tab bar, status bar.
    pub surface_chrome: Color,
    /// The area behind panes; it shows in the gaps between them.
    pub surface_canvas: Color,
    /// Content panes: SQL editor, results grid, forms.
    pub surface_pane: Color,
    /// Floating layers: command palette, menus, tooltips, dialogs.
    pub surface_popover: Color,
    /// Fill of secondary buttons and key hints. Carries `text_primary` only.
    pub surface_raised: Color,

    /// Default text and icons on every surface.
    pub text_primary: Color,
    /// Secondary text: labels, column headers, inactive tabs.
    pub text_muted: Color,
    /// Line numbers, placeholders, NULL. On pane, canvas and chrome only; not on popovers or
    /// selected rows.
    pub text_faint: Color,

    /// Hairline dividers and pane outlines. Translucent; never the only sign of a control.
    pub border_subtle: Color,
    /// Outline of inputs: at least 3:1 on every surface.
    pub border_strong: Color,
    /// Keyboard focus: the ring around a focused control or cell.
    pub border_focus: Color,
    /// The outline of the pane that holds keyboard focus: the focus hue toned down towards the
    /// pane surface, drawn at the normal outline width. Calmer than `border_focus`, and still at
    /// least 3:1 on every surface.
    pub border_focus_pane: Color,

    /// Translucent overlay on a row or control under the pointer.
    pub state_hover: Color,
    /// Translucent overlay on the selected row, tab or tree item.
    pub state_selected: Color,
    /// Translucent fill behind selected text and a selected cell range.
    pub state_selection: Color,

    /// The one accent: primary button fill, links, the caret.
    pub accent: Color,
    /// Text and icons on an accent fill.
    pub accent_contrast: Color,
    /// Translucent tint behind an accent-colored label.
    pub accent_soft: Color,

    /// Success text and icons. Always shown with a word or an icon.
    pub status_success: Color,
    /// Translucent tint behind a success message.
    pub status_success_soft: Color,
    /// Warning text and icons. Always shown with a word or an icon.
    pub status_warning: Color,
    /// Translucent tint behind a warning message.
    pub status_warning_soft: Color,
    /// Error text and icons, and the fill of a destructive button.
    pub status_danger: Color,
    /// Translucent tint behind an error panel.
    pub status_danger_soft: Color,
    /// Text on a `status_danger` fill.
    pub status_danger_contrast: Color,
    /// Neutral notices and progress.
    pub status_info: Color,

    /// Development connections.
    pub env_dev: Color,
    /// Staging connections.
    pub env_staging: Color,
    /// Production connections.
    pub env_prod: Color,
    /// Connections with no environment set.
    pub env_none: Color,
    /// The colors a user can give a connection instead of its environment's (see
    /// [`Tokens::connection_color`]). Each one marks a connection on every surface.
    pub connection_hues: Hues,

    /// Auto-commit is on.
    pub txn_auto: Color,
    /// A transaction is open with nothing to commit yet.
    pub txn_open: Color,
    /// A transaction holds uncommitted changes.
    pub txn_dirty: Color,

    /// SQL keywords.
    pub syntax_keyword: Color,
    /// String literals.
    pub syntax_string: Color,
    /// Numeric literals.
    pub syntax_number: Color,
    /// Function names.
    pub syntax_function: Color,
    /// Type names and casts.
    pub syntax_type: Color,
    /// Comments.
    pub syntax_comment: Color,
    /// Operators and punctuation.
    pub syntax_operator: Color,

    /// Translucent overlay on every second row of the results grid.
    pub grid_stripe: Color,
    /// The NULL marker. In a selected or tinted cell use `text_muted` instead.
    pub grid_null: Color,
    /// Background of a cell with an unsaved edit.
    pub grid_edited: Color,
    /// Background of a row waiting to be inserted.
    pub grid_added: Color,
    /// Background of a row waiting to be deleted.
    pub grid_deleted: Color,
}

/// The amounts that differ between dark and light themes. Opacities are bytes, 0 to 255.
struct Recipe {
    /// What surfaces are shaded towards to make canvas and chrome, and by how much.
    shade: Color,
    canvas: f32,
    chrome: f32,
    /// How far popovers and raised fills are lifted towards `lift`.
    lift: Color,
    popover: f32,
    raised: f32,
    /// The color of the translucent state overlays, and their opacities.
    overlay: Color,
    hover: u8,
    selected: u8,
    border: u8,
    stripe: u8,
    /// How far text and strong borders sit from the background towards the foreground.
    muted: f32,
    faint: f32,
    border_strong: f32,
    /// How far the focused pane's outline is toned down from the focus hue towards the background.
    focus_pane: f32,
    /// Opacities of the tints.
    accent_soft: u8,
    selection: u8,
    status_soft: u8,
    accent_contrast: Color,
    danger_contrast: Color,
}

const DARK: Recipe = Recipe {
    shade: Color::BLACK,
    canvas: 0.16,
    chrome: 0.32,
    lift: Color::WHITE,
    popover: 0.06,
    raised: 0.09,
    overlay: Color::WHITE,
    hover: 0x0e,
    selected: 0x17,
    border: 0x18,
    stripe: 0x06,
    muted: 0.85,
    faint: 0.56,
    border_strong: 0.45,
    focus_pane: 0.30,
    accent_soft: 0x21,
    selection: 0x4c,
    status_soft: 0x1a,
    accent_contrast: Color::rgb(0x0d_14_20),
    danger_contrast: Color::rgb(0x1d_0c_08),
};

const LIGHT: Recipe = Recipe {
    shade: Color::rgb(0xdd_e2_ea),
    canvas: 0.40,
    chrome: 0.80,
    lift: Color::BLACK,
    popover: 0.0,
    raised: 0.035,
    overlay: Color::BLACK,
    hover: 0x0c,
    selected: 0x12,
    border: 0x17,
    stripe: 0x05,
    muted: 0.85,
    faint: 0.72,
    border_strong: 0.56,
    focus_pane: 0.20,
    accent_soft: 0x1a,
    selection: 0x38,
    status_soft: 0x17,
    accent_contrast: Color::WHITE,
    danger_contrast: Color::WHITE,
};

impl Tokens {
    /// Derives every token from a palette.
    pub fn derive(palette: &Palette) -> Self {
        let recipe = match palette.appearance {
            Appearance::Dark => &DARK,
            Appearance::Light => &LIGHT,
        };
        let (background, foreground, hues) = (palette.background, palette.foreground, palette.hues);
        let text_muted = background.mix(foreground, recipe.muted);
        let text_faint = background.mix(foreground, recipe.faint);
        let status_success_soft = hues.teal.with_alpha(recipe.status_soft);
        let status_warning_soft = hues.amber.with_alpha(recipe.status_soft);
        let status_danger_soft = hues.red.with_alpha(recipe.status_soft);

        Self {
            appearance: palette.appearance,

            surface_chrome: background.mix(recipe.shade, recipe.chrome),
            surface_canvas: background.mix(recipe.shade, recipe.canvas),
            surface_pane: background,
            surface_popover: background.mix(recipe.lift, recipe.popover),
            surface_raised: background.mix(recipe.lift, recipe.raised),

            text_primary: foreground,
            text_muted,
            text_faint,

            border_subtle: recipe.overlay.with_alpha(recipe.border),
            border_strong: background.mix(foreground, recipe.border_strong),
            border_focus: hues.blue,
            border_focus_pane: hues.blue.mix(background, recipe.focus_pane),

            state_hover: recipe.overlay.with_alpha(recipe.hover),
            state_selected: recipe.overlay.with_alpha(recipe.selected),
            state_selection: hues.blue.with_alpha(recipe.selection),

            accent: hues.blue,
            accent_contrast: recipe.accent_contrast,
            accent_soft: hues.blue.with_alpha(recipe.accent_soft),

            status_success: hues.teal,
            status_success_soft,
            status_warning: hues.amber,
            status_warning_soft,
            status_danger: hues.red,
            status_danger_soft,
            status_danger_contrast: recipe.danger_contrast,
            status_info: hues.blue,

            env_dev: hues.teal,
            env_staging: hues.amber,
            env_prod: hues.red,
            env_none: text_muted,
            connection_hues: hues,

            txn_auto: text_muted,
            txn_open: hues.blue,
            txn_dirty: hues.amber,

            syntax_keyword: hues.violet,
            syntax_string: hues.green,
            syntax_number: hues.orange,
            syntax_function: hues.cyan,
            syntax_type: hues.amber,
            syntax_comment: text_faint,
            syntax_operator: text_muted,

            grid_stripe: recipe.overlay.with_alpha(recipe.stripe),
            grid_null: text_faint,
            grid_edited: status_warning_soft,
            grid_added: status_success_soft,
            grid_deleted: status_danger_soft,
        }
    }

    /// The color of a connection the user gave `color`.
    pub fn connection_color(&self, color: ProfileColor) -> Color {
        let hues = &self.connection_hues;
        match color {
            ProfileColor::Blue => hues.blue,
            ProfileColor::Teal => hues.teal,
            ProfileColor::Green => hues.green,
            ProfileColor::Amber => hues.amber,
            ProfileColor::Orange => hues.orange,
            ProfileColor::Red => hues.red,
            ProfileColor::Violet => hues.violet,
            ProfileColor::Cyan => hues.cyan,
        }
    }

    /// The surfaces text and controls can sit on, from chrome to raised fills.
    pub fn surfaces(&self) -> [Color; 5] {
        [
            self.surface_chrome,
            self.surface_canvas,
            self.surface_pane,
            self.surface_popover,
            self.surface_raised,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEMES: [(&str, Palette); 2] = [("night", Palette::NIGHT), ("day", Palette::DAY)];

    /// WCAG 2 AA for body text.
    const TEXT: f32 = 4.5;
    /// WCAG 2 AA for control outlines, focus rings and icons.
    const NON_TEXT: f32 = 3.0;

    #[track_caller]
    fn assert_contrast(theme: &str, what: &str, color: Color, ground: Color, at_least: f32) {
        let ratio = color.contrast(ground);
        assert!(
            ratio >= at_least,
            "{theme}: {what} {} on {} is {ratio:.2}:1, needs {at_least}:1",
            color.to_hex(),
            ground.to_hex(),
        );
    }

    /// The grounds secondary text may sit on: chrome, canvas, pane and popover, each plain,
    /// hovered and selected.
    fn text_grounds(tokens: &Tokens) -> Vec<Color> {
        let plain = &tokens.surfaces()[..4];
        let mut grounds = plain.to_vec();
        grounds.extend(plain.iter().map(|&ground| tokens.state_hover.over(ground)));
        grounds.extend(
            plain
                .iter()
                .map(|&ground| tokens.state_selected.over(ground)),
        );
        grounds
    }

    #[test]
    fn the_derived_colors_match_the_design_system() {
        let night = Tokens::derive(&Palette::NIGHT);
        let day = Tokens::derive(&Palette::DAY);
        let derived = |tokens: &Tokens| {
            [
                tokens.surface_chrome,
                tokens.surface_canvas,
                tokens.surface_pane,
                tokens.surface_popover,
                tokens.surface_raised,
                tokens.text_muted,
                tokens.text_faint,
                tokens.border_subtle,
                tokens.border_strong,
                tokens.border_focus_pane,
                tokens.state_hover,
                tokens.state_selected,
                tokens.state_selection,
                tokens.accent_soft,
                tokens.status_success_soft,
                tokens.status_warning_soft,
                tokens.status_danger_soft,
                tokens.grid_stripe,
            ]
            .map(Color::to_hex)
        };
        assert_eq!(
            derived(&night),
            [
                "#0e1014ff",
                "#111419ff",
                "#14181eff",
                "#22262cff",
                "#292d32ff",
                "#c8cbd1ff",
                "#8b8e94ff",
                "#ffffff18",
                "#73777dff",
                "#5b81b5ff",
                "#ffffff0e",
                "#ffffff17",
                "#7aaef54c",
                "#7aaef521",
                "#4fc7a21a",
                "#e2b45a1a",
                "#f284721a",
                "#ffffff06",
            ]
        );
        assert_eq!(
            derived(&day),
            [
                "#e4e8eeff",
                "#f1f3f7ff",
                "#ffffffff",
                "#ffffffff",
                "#f6f6f6ff",
                "#3e4147ff",
                "#5c5e63ff",
                "#00000017",
                "#808286ff",
                "#4a79cdff",
                "#0000000c",
                "#00000012",
                "#1d57c038",
                "#1d57c01a",
                "#096b5117",
                "#82550017",
                "#9c282817",
                "#00000005",
            ]
        );
    }

    #[test]
    fn roles_point_at_the_intended_hues() {
        for (_, palette) in THEMES {
            let tokens = Tokens::derive(&palette);
            let hues = palette.hues;
            assert_eq!(tokens.appearance, palette.appearance);
            assert_eq!(tokens.text_primary, palette.foreground);
            assert_eq!(
                [
                    tokens.accent,
                    tokens.border_focus,
                    tokens.status_info,
                    tokens.txn_open
                ],
                [hues.blue; 4]
            );
            assert_eq!([tokens.status_success, tokens.env_dev], [hues.teal; 2]);
            assert_eq!(
                [
                    tokens.status_warning,
                    tokens.env_staging,
                    tokens.txn_dirty,
                    tokens.syntax_type
                ],
                [hues.amber; 4]
            );
            assert_eq!([tokens.status_danger, tokens.env_prod], [hues.red; 2]);
            assert_eq!(
                [
                    tokens.syntax_keyword,
                    tokens.syntax_string,
                    tokens.syntax_number,
                    tokens.syntax_function
                ],
                [hues.violet, hues.green, hues.orange, hues.cyan]
            );
            assert_eq!(
                [tokens.env_none, tokens.txn_auto, tokens.syntax_operator],
                [tokens.text_muted; 3]
            );
            assert_eq!(
                [tokens.grid_null, tokens.syntax_comment],
                [tokens.text_faint; 2]
            );
            assert_eq!(
                [tokens.grid_added, tokens.grid_edited, tokens.grid_deleted],
                [
                    tokens.status_success_soft,
                    tokens.status_warning_soft,
                    tokens.status_danger_soft
                ]
            );
        }
    }

    #[test]
    fn text_is_readable_on_every_ground_it_may_sit_on() {
        for (theme, palette) in THEMES {
            let tokens = Tokens::derive(&palette);
            let grounds = text_grounds(&tokens);

            for &ground in &grounds {
                assert_contrast(theme, "text_muted", tokens.text_muted, ground, TEXT);
            }
            let raised = tokens.surface_raised;
            for ground in grounds
                .iter()
                .copied()
                .chain([raised, tokens.state_hover.over(raised)])
            {
                assert_contrast(theme, "text_primary", tokens.text_primary, ground, TEXT);
            }
            // Faint text is limited to chrome, canvas and pane, plain or hovered.
            for &surface in &tokens.surfaces()[..3] {
                for ground in [surface, tokens.state_hover.over(surface)] {
                    assert_contrast(theme, "text_faint", tokens.text_faint, ground, TEXT);
                }
            }
        }
    }

    #[test]
    fn every_hue_reads_as_text() {
        for (theme, palette) in THEMES {
            let tokens = Tokens::derive(&palette);
            let hues = palette.hues;
            let named = [
                ("blue", hues.blue),
                ("teal", hues.teal),
                ("green", hues.green),
                ("amber", hues.amber),
                ("orange", hues.orange),
                ("red", hues.red),
                ("violet", hues.violet),
                ("cyan", hues.cyan),
            ];
            for ground in text_grounds(&tokens) {
                for (name, hue) in named {
                    assert_contrast(theme, name, hue, ground, TEXT);
                }
            }
        }
    }

    #[test]
    fn fills_carry_their_text() {
        for (theme, palette) in THEMES {
            let tokens = Tokens::derive(&palette);
            assert_contrast(
                theme,
                "accent_contrast",
                tokens.accent_contrast,
                tokens.accent,
                TEXT,
            );
            assert_contrast(
                theme,
                "status_danger_contrast",
                tokens.status_danger_contrast,
                tokens.status_danger,
                TEXT,
            );
            let tints = [
                ("success", tokens.status_success, tokens.status_success_soft),
                ("warning", tokens.status_warning, tokens.status_warning_soft),
                ("danger", tokens.status_danger, tokens.status_danger_soft),
                ("accent", tokens.accent, tokens.accent_soft),
            ];
            for surface in tokens.surfaces() {
                for (name, text, tint) in tints {
                    let fill = tint.over(surface);
                    assert_contrast(theme, name, text, fill, TEXT);
                    assert_contrast(
                        theme,
                        "text_primary on a tint",
                        tokens.text_primary,
                        fill,
                        TEXT,
                    );
                }
                let selection = tokens.state_selection.over(surface);
                assert_contrast(
                    theme,
                    "text_primary on selection",
                    tokens.text_primary,
                    selection,
                    TEXT,
                );
            }
        }
    }

    #[test]
    fn outlines_and_focus_are_visible_on_every_surface() {
        for (theme, palette) in THEMES {
            let tokens = Tokens::derive(&palette);
            for surface in tokens.surfaces() {
                assert_contrast(
                    theme,
                    "border_strong",
                    tokens.border_strong,
                    surface,
                    NON_TEXT,
                );
                assert_contrast(
                    theme,
                    "border_focus",
                    tokens.border_focus,
                    surface,
                    NON_TEXT,
                );
                assert_contrast(
                    theme,
                    "border_focus_pane",
                    tokens.border_focus_pane,
                    surface,
                    NON_TEXT,
                );
            }
        }
    }

    #[test]
    fn the_focused_pane_outline_is_calmer_than_the_focus_ring() {
        for (theme, palette) in THEMES {
            let tokens = Tokens::derive(&palette);
            for surface in tokens.surfaces() {
                let pane = tokens.border_focus_pane.contrast(surface);
                let ring = tokens.border_focus.contrast(surface);
                assert!(
                    pane < ring,
                    "{theme}: the pane outline ({pane:.2}:1) must stand out less than the focus \
                     ring ({ring:.2}:1) on {}",
                    surface.to_hex(),
                );
            }
            // Still the focus hue, so it reads as focus and not as a plain outline.
            assert!(
                difference(
                    linear(tokens.border_focus_pane),
                    linear(tokens.border_focus)
                ) < difference(
                    linear(tokens.border_focus_pane),
                    linear(tokens.border_strong)
                ),
                "{theme}: the pane outline must stay closer to the focus hue than to a plain border",
            );
        }
    }

    /// How far apart two colors look: the CIE76 color difference (ΔE*ab) between them in CIELAB.
    /// About 2 is just noticeable side by side; 10 and more reads as a different color.
    fn difference(a: [f32; 3], b: [f32; 3]) -> f32 {
        let (a, b) = (lab(a), lab(b));
        a.iter()
            .zip(b)
            .map(|(a, b)| (a - b).powi(2))
            .sum::<f32>()
            .sqrt()
    }

    /// The color's linear-light sRGB channels, 0 to 1.
    fn linear(color: Color) -> [f32; 3] {
        [color.r, color.g, color.b].map(|channel| {
            let value = f32::from(channel) / 255.0;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        })
    }

    /// Linear sRGB to CIELAB, with the D65 white point.
    fn lab([r, g, b]: [f32; 3]) -> [f32; 3] {
        let x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.950_47;
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.088_83;
        let f = |t: f32| {
            if t > 0.008_856 {
                t.cbrt()
            } else {
                7.787 * t + 16.0 / 116.0
            }
        };
        let (fx, fy, fz) = (f(x), f(y), f(z));
        [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
    }

    /// How people with each kind of color vision see linear sRGB: unchanged, and the complete
    /// forms of the three color vision deficiencies, simulated with the matrices of Machado,
    /// Oliveira and Fernandes (2009) at severity 1.
    const VISION: [(&str, Option<[[f32; 3]; 3]>); 4] = [
        ("typical vision", None),
        (
            "protanopia",
            Some([
                [0.152_286, 1.052_583, -0.204_868],
                [0.114_503, 0.786_281, 0.099_216],
                [-0.003_882, -0.048_116, 1.051_998],
            ]),
        ),
        (
            "deuteranopia",
            Some([
                [0.367_322, 0.860_646, -0.227_968],
                [0.280_085, 0.672_501, 0.047_413],
                [-0.011_820, 0.042_940, 0.968_881],
            ]),
        ),
        (
            "tritanopia",
            Some([
                [1.255_528, -0.076_749, -0.178_779],
                [-0.078_411, 0.930_809, 0.147_602],
                [0.004_733, 0.691_367, 0.303_900],
            ]),
        ),
    ];

    /// `color` as seen through `vision`, in linear sRGB.
    fn seen(color: Color, vision: Option<[[f32; 3]; 3]>) -> [f32; 3] {
        let rgb = linear(color);
        match vision {
            None => rgb,
            Some(matrix) => matrix.map(|row| {
                row.iter()
                    .zip(rgb)
                    .map(|(weight, channel)| weight * channel)
                    .sum::<f32>()
                    .clamp(0.0, 1.0)
            }),
        }
    }

    #[test]
    fn the_color_difference_matches_reference_values() {
        // White is L* 100 with no tint; the four-digit sRGB matrix leaves it a hair off.
        let white = lab(linear(Color::WHITE));
        for (got, want) in white.into_iter().zip([100.0, 0.0, 0.0]) {
            assert!((got - want).abs() < 0.1, "{white:?}");
        }
        // sRGB red is L* 53.24, a* 80.09, b* 67.20.
        let red = lab(linear(Color::rgb(0xff_00_00)));
        for (got, want) in red.into_iter().zip([53.24, 80.09, 67.20]) {
            assert!((got - want).abs() < 0.1, "{red:?}");
        }
        assert!((difference(linear(Color::WHITE), linear(Color::BLACK)) - 100.0).abs() < 0.1);
        // Simulated deficiencies leave grays gray and keep red apart from blue, but put red and
        // green close together for red-green deficiencies.
        let gray = Color::rgb(0x80_80_80);
        let (red, green, blue) = (
            Color::rgb(0xd0_30_30),
            Color::rgb(0x50_90_30),
            Color::rgb(0x30_50_d0),
        );
        for (name, vision) in VISION {
            assert!(difference(seen(gray, vision), linear(gray)) < 1.0, "{name}");
            assert!(
                difference(seen(red, vision), seen(blue, vision)) > 40.0,
                "{name}"
            );
        }
        let [_, protanopia, deuteranopia, _] = VISION.map(|(_, vision)| vision);
        for vision in [protanopia, deuteranopia] {
            let simulated = difference(seen(red, vision), seen(green, vision));
            assert!(simulated < difference(linear(red), linear(green)) / 3.0);
        }
    }

    #[test]
    fn environment_colors_are_distinguishable_in_both_themes() {
        // Typical vision sees the environments as clearly different colors. With a complete
        // color vision deficiency they still differ at a glance; the environment's name is always
        // shown too, so color is never the only cue (ADR 0006).
        const TYPICAL: f32 = 30.0;
        const DEFICIENT: f32 = 12.0;
        for (theme, palette) in THEMES {
            let tokens = Tokens::derive(&palette);
            let environments = [
                ("dev", tokens.env_dev),
                ("staging", tokens.env_staging),
                ("prod", tokens.env_prod),
                ("none", tokens.env_none),
            ];
            for (vision_name, vision) in VISION {
                let at_least = if vision.is_none() { TYPICAL } else { DEFICIENT };
                for (index, (first, a)) in environments.iter().enumerate() {
                    for (second, b) in &environments[index + 1..] {
                        let apart = difference(seen(*a, vision), seen(*b, vision));
                        assert!(
                            apart >= at_least,
                            "{theme}, {vision_name}: {first} and {second} are only \
                             {apart:.1} apart, need {at_least}",
                        );
                    }
                }
            }
            // Each environment color stands out as a mark on every surface.
            for surface in tokens.surfaces() {
                for (name, color) in environments {
                    assert_contrast(theme, name, color, surface, NON_TEXT);
                }
            }
        }
    }

    #[test]
    fn connection_colors_mark_connections_on_every_surface() {
        for (theme, palette) in THEMES {
            let tokens = Tokens::derive(&palette);
            let colors: Vec<_> = ProfileColor::ALL
                .into_iter()
                .map(|color| tokens.connection_color(color))
                .collect();
            for (index, color) in colors.iter().enumerate() {
                // Every name gives its own hue.
                assert!(!colors[index + 1..].contains(color), "{theme}");
                for surface in tokens.surfaces() {
                    assert_contrast(theme, "connection", *color, surface, NON_TEXT);
                }
            }
            assert_eq!(tokens.connection_color(ProfileColor::Red), tokens.env_prod);
            // A production connection's band, tab banner and status bar are filled with the
            // production color; their text must read on it.
            assert_contrast(
                theme,
                "production band text",
                tokens.status_danger_contrast,
                tokens.env_prod,
                TEXT,
            );
        }
    }

    #[test]
    fn surfaces_step_away_from_the_pane() {
        let night = Tokens::derive(&Palette::NIGHT);
        assert!(night.surface_chrome.luminance() < night.surface_canvas.luminance());
        assert!(night.surface_canvas.luminance() < night.surface_pane.luminance());
        assert!(night.surface_pane.luminance() < night.surface_popover.luminance());
        assert!(night.surface_popover.luminance() < night.surface_raised.luminance());

        let day = Tokens::derive(&Palette::DAY);
        assert!(day.surface_chrome.luminance() < day.surface_canvas.luminance());
        assert!(day.surface_canvas.luminance() < day.surface_pane.luminance());
        assert_eq!(day.surface_popover, day.surface_pane);
        assert!(day.surface_raised.luminance() < day.surface_pane.luminance());
    }
}
