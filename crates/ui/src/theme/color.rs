//! A plain sRGB color with the arithmetic the theme is derived with.
//!
//! This is the only module that builds colors from raw numbers. Everything else takes its colors
//! from [`Tokens`](super::Tokens).

use gpui_kit::{Fill, Hsla, Rgba};

/// An sRGB color with 8 bits per channel and straight alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    /// Red, 0 to 255.
    pub r: u8,
    /// Green, 0 to 255.
    pub g: u8,
    /// Blue, 0 to 255.
    pub b: u8,
    /// Opacity, 0 (transparent) to 255 (opaque).
    pub a: u8,
}

impl Color {
    /// Opaque white.
    pub const WHITE: Self = Self::rgb(0xff_ff_ff);
    /// Opaque black.
    pub const BLACK: Self = Self::rgb(0x00_00_00);

    /// An opaque color from a `0xRRGGBB` number.
    pub const fn rgb(hex: u32) -> Self {
        Self {
            r: (hex >> 16) as u8,
            g: (hex >> 8) as u8,
            b: hex as u8,
            a: 0xff,
        }
    }

    /// The same color with its opacity replaced.
    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// The opaque color `amount` of the way from `self` to `other`; `amount` is clamped to 0–1.
    /// Both colors are treated as opaque.
    pub fn mix(self, other: Self, amount: f32) -> Self {
        let amount = amount.clamp(0.0, 1.0);
        let channel = |from: u8, to: u8| {
            let (from, to) = (f32::from(from), f32::from(to));
            (from + (to - from) * amount).round() as u8
        };
        Self {
            r: channel(self.r, other.r),
            g: channel(self.g, other.g),
            b: channel(self.b, other.b),
            a: 0xff,
        }
    }

    /// The opaque color seen when `self` is painted over the opaque `ground`.
    pub fn over(self, ground: Self) -> Self {
        ground.mix(self, f32::from(self.a) / 255.0)
    }

    /// Relative luminance as defined by WCAG 2, ignoring opacity.
    pub fn luminance(self) -> f32 {
        let linear = |channel: u8| {
            let value = f32::from(channel) / 255.0;
            if value <= 0.039_28 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.r) + 0.7152 * linear(self.g) + 0.0722 * linear(self.b)
    }

    /// The WCAG 2 contrast ratio between two opaque colors, from 1 (none) to 21.
    pub fn contrast(self, other: Self) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        let (lighter, darker) = if a >= b { (a, b) } else { (b, a) };
        (lighter + 0.05) / (darker + 0.05)
    }

    /// The color as `#rrggbbaa`, the form gpui-kit's theme configuration reads.
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
    }
}

impl From<Color> for Rgba {
    fn from(color: Color) -> Self {
        Rgba {
            r: f32::from(color.r) / 255.0,
            g: f32::from(color.g) / 255.0,
            b: f32::from(color.b) / 255.0,
            a: f32::from(color.a) / 255.0,
        }
    }
}

impl From<Color> for Hsla {
    fn from(color: Color) -> Self {
        Rgba::from(color).into()
    }
}

impl From<Color> for Fill {
    fn from(color: Color) -> Self {
        Rgba::from(color).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_splits_the_channels() {
        let color = Color::rgb(0x12_ab_ef);
        assert_eq!(
            (color.r, color.g, color.b, color.a),
            (0x12, 0xab, 0xef, 0xff)
        );
    }

    #[test]
    fn mix_moves_from_one_color_to_the_other() {
        let (from, to) = (Color::rgb(0x00_20_40), Color::rgb(0x40_a0_c0));
        assert_eq!(from.mix(to, 0.0), from);
        assert_eq!(from.mix(to, 1.0), to);
        assert_eq!(from.mix(to, 0.5), Color::rgb(0x20_60_80));
        assert_eq!(from.mix(to, 7.0), to, "the amount is clamped");
    }

    #[test]
    fn over_composites_by_opacity() {
        let ground = Color::rgb(0x10_10_10);
        assert_eq!(Color::WHITE.with_alpha(0).over(ground), ground);
        assert_eq!(Color::WHITE.over(ground), Color::WHITE);
        assert_eq!(
            Color::WHITE.with_alpha(0x80).over(ground),
            Color::rgb(0x88_88_88)
        );
    }

    #[test]
    fn contrast_matches_the_wcag_reference_values() {
        assert!((Color::WHITE.contrast(Color::BLACK) - 21.0).abs() < 0.01);
        assert!((Color::BLACK.contrast(Color::WHITE) - 21.0).abs() < 0.01);
        assert!((Color::WHITE.contrast(Color::WHITE) - 1.0).abs() < 0.001);
        // #767676 is the well-known lightest grey that reaches 4.5:1 on white.
        let grey = Color::rgb(0x76_76_76);
        assert!((grey.contrast(Color::WHITE) - 4.54).abs() < 0.01);
    }

    #[test]
    fn hex_includes_the_opacity() {
        assert_eq!(Color::rgb(0x1d_57_c0).to_hex(), "#1d57c0ff");
        assert_eq!(Color::WHITE.with_alpha(0x0e).to_hex(), "#ffffff0e");
    }

    #[test]
    fn converts_to_gpui_colors() {
        let color = Color::rgb(0xff_00_00).with_alpha(0x80);
        let rgba = Rgba::from(color);
        assert_eq!((rgba.r, rgba.g, rgba.b), (1.0, 0.0, 0.0));
        assert!((rgba.a - 0.502).abs() < 0.001);
        assert_eq!(Hsla::from(color), Hsla::from(rgba));
        assert_eq!(Fill::from(color), Fill::from(rgba));
    }
}
