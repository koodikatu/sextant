//! The palettes: the few colors a theme is chosen by. Every other color is derived from them.

use super::Color;

/// Whether a theme is light or dark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    /// Dark surfaces with light text.
    Dark,
    /// Light surfaces with dark text.
    Light,
}

/// The hues of a palette. Each one reads as text on every surface of its theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hues {
    /// Accent, notices and an open transaction.
    pub blue: Color,
    /// Success and the dev environment. A bluish green, so it stays apart from `red` for people
    /// with red-green color blindness.
    pub teal: Color,
    /// SQL strings.
    pub green: Color,
    /// Warnings, staging, uncommitted changes and SQL types.
    pub amber: Color,
    /// SQL numbers.
    pub orange: Color,
    /// Errors and the prod environment.
    pub red: Color,
    /// SQL keywords.
    pub violet: Color,
    /// SQL functions.
    pub cyan: Color,
}

/// The colors a theme is chosen by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// Light or dark; decides how the other colors are derived.
    pub appearance: Appearance,
    /// The background of content panes.
    pub background: Color,
    /// The default text color.
    pub foreground: Color,
    /// The hues.
    pub hues: Hues,
}

impl Palette {
    /// Night, the dark theme.
    pub const NIGHT: Self = Self {
        appearance: Appearance::Dark,
        background: Color::rgb(0x14_18_1e),
        foreground: Color::rgb(0xe8_eb_f0),
        hues: Hues {
            blue: Color::rgb(0x7a_ae_f5),
            teal: Color::rgb(0x4f_c7_a2),
            green: Color::rgb(0x96_cc_85),
            amber: Color::rgb(0xe2_b4_5a),
            orange: Color::rgb(0xeb_a2_6a),
            red: Color::rgb(0xf2_84_72),
            violet: Color::rgb(0xb8_a4_f2),
            cyan: Color::rgb(0x6f_c6_d8),
        },
    };

    /// Day, the light theme.
    pub const DAY: Self = Self {
        appearance: Appearance::Light,
        background: Color::rgb(0xff_ff_ff),
        foreground: Color::rgb(0x1c_20_27),
        hues: Hues {
            blue: Color::rgb(0x1d_57_c0),
            teal: Color::rgb(0x09_6b_51),
            green: Color::rgb(0x29_6b_27),
            amber: Color::rgb(0x82_55_00),
            orange: Color::rgb(0x97_48_07),
            // Deep enough to stay apart from `amber` for people with deuteranopia, who see both
            // as similar browns when they are as light as each other.
            red: Color::rgb(0x9c_28_28),
            violet: Color::rgb(0x6a_3f_c4),
            cyan: Color::rgb(0x09_67_75),
        },
    };
}
