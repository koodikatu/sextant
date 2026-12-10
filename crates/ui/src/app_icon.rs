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
//! - macOS takes the icon from the `.app` bundle, and gpui ignores the image there. A binary
//!   that runs without a bundle would show the generic executable icon in the Dock and the app
//!   switcher, so [`show_in_dock`] sets Sextant's icon there instead.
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

/// The app icon at the largest size the Dock shows (PNG), for [`show_in_dock`]: the artwork the
/// `.app` bundle's icon is made from.
pub const DOCK_PNG: &[u8] = include_bytes!("../../../assets/icons/sextant-1024.png");

/// The width and height of [`DOCK_PNG`], in pixels.
pub const DOCK_SIZE: u32 = 1024;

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

/// The macOS Dock, as far as it shows the running app's icon.
pub trait Dock {
    /// Why the icon could not be set.
    type Error: std::fmt::Display;

    /// Whether the app runs from an app bundle, which gives the Dock its icon.
    fn runs_in_app_bundle(&self) -> bool;

    /// Shows the image (PNG) as the running app's icon in the Dock and the app switcher.
    fn set_icon(&self, png: &[u8]) -> Result<(), Self::Error>;
}

/// Shows Sextant's icon in the Dock and the app switcher when the app runs without an app
/// bundle, as with `cargo run`, where macOS would show the generic executable icon. A bundled app
/// keeps its bundle's icon. Returns whether it set the icon; if it cannot, the problem is logged
/// and the Dock keeps the icon it has.
pub fn show_in_dock(dock: &impl Dock) -> bool {
    if dock.runs_in_app_bundle() {
        return false;
    }
    match dock.set_icon(DOCK_PNG) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "the app icon could not be shown in the Dock");
            false
        }
    }
}

/// The Dock of the running macOS app.
#[cfg(target_os = "macos")]
pub struct MacDock;

#[cfg(target_os = "macos")]
impl Dock for MacDock {
    type Error = gpui_macos::AppIconError;

    fn runs_in_app_bundle(&self) -> bool {
        gpui_macos::runs_in_app_bundle()
    }

    fn set_icon(&self, png: &[u8]) -> Result<(), Self::Error> {
        gpui_macos::set_app_icon(png)
    }
}

/// Shows Sextant's icon in the macOS Dock when it runs without an app bundle ([`show_in_dock`]).
/// Call it once at startup, on the main thread, from the app's launch callback.
#[cfg(target_os = "macos")]
pub fn show_in_macos_dock() {
    show_in_dock(&MacDock);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io;
    use std::sync::Mutex;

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

    #[test]
    fn the_dock_icon_is_the_full_size_artwork() {
        let icon = decode(DOCK_PNG).unwrap();
        assert_eq!(icon.dimensions(), (DOCK_SIZE, DOCK_SIZE));
        assert_eq!(icon.get_pixel(0, 0).0[3], 0);
        assert_eq!(icon.get_pixel(DOCK_SIZE / 2, DOCK_SIZE / 2).0[3], 255);
    }

    /// A Dock that records the icons it is given.
    struct FakeDock {
        in_app_bundle: bool,
        fails: bool,
        icons: RefCell<Vec<Vec<u8>>>,
    }

    impl FakeDock {
        fn new(in_app_bundle: bool, fails: bool) -> Self {
            Self {
                in_app_bundle,
                fails,
                icons: RefCell::default(),
            }
        }
    }

    impl Dock for FakeDock {
        type Error = &'static str;

        fn runs_in_app_bundle(&self) -> bool {
            self.in_app_bundle
        }

        fn set_icon(&self, png: &[u8]) -> Result<(), Self::Error> {
            if self.fails {
                return Err("no Dock here");
            }
            self.icons.borrow_mut().push(png.to_vec());
            Ok(())
        }
    }

    #[test]
    fn without_an_app_bundle_the_dock_shows_sextants_icon() {
        let dock = FakeDock::new(false, false);
        assert!(show_in_dock(&dock));
        assert_eq!(*dock.icons.borrow(), [DOCK_PNG.to_vec()]);
    }

    #[test]
    fn an_app_bundle_keeps_its_own_icon() {
        let dock = FakeDock::new(true, false);
        assert!(!show_in_dock(&dock));
        assert!(dock.icons.borrow().is_empty());
    }

    #[test]
    fn an_icon_the_dock_refuses_is_logged_and_the_default_icon_stays() {
        let logs = Logs::default();
        let _guard = logs.capture();
        let dock = FakeDock::new(false, true);
        assert!(!show_in_dock(&dock));
        assert!(dock.icons.borrow().is_empty());
        let text = logs.text();
        assert!(
            text.contains("the app icon could not be shown in the Dock"),
            "{text}"
        );
        assert!(text.contains("no Dock here"), "{text}");
    }

    /// Collects what is logged while [`Logs::capture`]'s guard is held.
    #[derive(Clone, Default)]
    struct Logs(Arc<Mutex<Vec<u8>>>);

    impl Logs {
        fn capture(&self) -> tracing::subscriber::DefaultGuard {
            let subscriber = tracing_subscriber::fmt()
                .with_writer(self.clone())
                .with_ansi(false)
                .finish();
            tracing::subscriber::set_default(subscriber)
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    impl io::Write for Logs {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Logs {
        type Writer = Self;

        fn make_writer(&'a self) -> Self {
            self.clone()
        }
    }

    /// The real Dock, in a test binary, which runs without an app bundle.
    #[cfg(target_os = "macos")]
    mod macos {
        use super::super::*;

        #[test]
        fn a_test_binary_runs_without_an_app_bundle() {
            assert!(!MacDock.runs_in_app_bundle());
        }

        #[test]
        fn data_that_is_not_an_image_is_refused_without_panicking() {
            // Refused either because it is not an image or, as tests usually run, because this is
            // not the main thread: either way the icon stays.
            assert!(MacDock.set_icon(b"not a PNG image").is_err());
        }
    }
}
