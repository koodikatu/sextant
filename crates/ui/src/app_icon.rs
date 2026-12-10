//! Sextant's app icon on its windows.
//!
//! The binary carries the app icon (`assets/icons/sextant-256.png`, the rounded-square artwork the
//! desktop entry and the `.dmg` use), so a window shows it even when Sextant is not installed,
//! as with `cargo run`. gpui takes it as [`WindowOptions::icon`](gpui_kit::WindowOptions::icon):
//!
//! - On X11 it becomes the window's `_NET_WM_ICON`.
//! - On Wayland it is set through the `xdg-toplevel-icon-v1` protocol, on compositors that offer
//!   it (gpui's Wayland backend is patched for this, see `third_party/README.md`). Other
//!   compositors find the icon through the window's `app_id` and the installed desktop entry.
//! - macOS takes the icon from the `.app` bundle, and gpui ignores the image there.
//!
//! [`init`] decodes the icon on a background thread at startup, so opening the first window
//! doesn't wait for it. If it cannot be decoded, the problem is logged and windows open without
//! it.

use std::sync::{Arc, OnceLock};

use gpui_kit::{App, AppContext as _};
use image::{ImageFormat, RgbaImage};

/// The app icon as embedded in the binary (PNG).
const PNG: &[u8] = include_bytes!("../../../assets/icons/sextant-256.png");

/// The width and height of the app icon, in pixels.
pub const SIZE: u32 = 256;

/// The decoded icon, or `None` once decoding failed. Decoded once per process.
static ICON: OnceLock<Option<Arc<RgbaImage>>> = OnceLock::new();

/// Starts decoding the icon on a background thread, so it is ready by the time the first window
/// opens.
pub(crate) fn init(cx: &App) {
    cx.background_spawn(async {
        icon();
    })
    .detach();
}

/// The app icon, decoded. Waits for [`init`]'s decoding if it is still running, and decodes the
/// icon here if it hasn't started. `None` if it cannot be decoded.
pub fn icon() -> Option<Arc<RgbaImage>> {
    ICON.get_or_init(|| decode(PNG)).clone()
}

/// Decodes a PNG icon. Logs the problem and returns `None` if `png` is not a valid PNG image.
fn decode(png: &[u8]) -> Option<Arc<RgbaImage>> {
    match image::load_from_memory_with_format(png, ImageFormat::Png) {
        Ok(image) => Some(Arc::new(image.into_rgba8())),
        Err(error) => {
            tracing::warn!(%error, "the app icon could not be decoded; windows open without it");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_icon_decodes_to_a_square_of_the_expected_size() {
        let icon = icon().unwrap();
        assert_eq!(icon.dimensions(), (SIZE, SIZE));
        // Transparent around the rounded square, opaque in its middle.
        assert_eq!(icon.get_pixel(0, 0).0[3], 0);
        assert_eq!(icon.get_pixel(SIZE / 2, SIZE / 2).0[3], 255);
    }

    #[test]
    fn an_icon_that_cannot_be_decoded_is_left_out() {
        assert!(decode(b"not a PNG image").is_none());
        // A PNG cut off after its header.
        assert!(decode(&PNG[..64]).is_none());
    }
}
