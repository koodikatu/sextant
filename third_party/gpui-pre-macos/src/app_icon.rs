//! The app's icon in the Dock and the app switcher.
//!
//! macOS takes the icon of a running app from its bundle (`CFBundleIconFile`). A binary that runs
//! without one shows the generic executable icon, unless the app sets an icon image itself
//! (`NSApplication.applicationIconImage`).

use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::{NSBundle, NSData};
use std::fmt;

/// Why [`set_app_icon`] could not set the icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppIconError {
    /// It was not called on the main thread.
    NotMainThread,
    /// The data is not an image AppKit can read.
    InvalidImage,
}

impl fmt::Display for AppIconError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotMainThread => "the app icon can only be set on the main thread",
            Self::InvalidImage => "the app icon is not an image AppKit can read",
        })
    }
}

impl std::error::Error for AppIconError {}

/// Whether the app runs from an app bundle, which gives it its icon. A binary run directly, as
/// with `cargo run`, has no bundle identifier.
pub fn runs_in_app_bundle() -> bool {
    NSBundle::mainBundle().bundleIdentifier().is_some()
}

/// Sets the icon the Dock and the app switcher show for the running app, from image data in a
/// format AppKit reads, such as PNG. While the app runs, it replaces the bundle's icon. Call it on
/// the main thread, once the app has finished launching.
///
/// On error the icon stays as it was.
pub fn set_app_icon(image: &[u8]) -> Result<(), AppIconError> {
    let mtm = MainThreadMarker::new().ok_or(AppIconError::NotMainThread)?;
    let data = NSData::with_bytes(image);
    let image = NSImage::initWithData(NSImage::alloc(), &data)
        .filter(|image| image.isValid())
        .ok_or(AppIconError::InvalidImage)?;
    // SAFETY: `applicationIconImage` takes any image (and `nil`, which restores the bundle's
    // icon); `image` is a valid, retained `NSImage`, and this runs on the main thread.
    unsafe {
        NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image));
    }
    Ok(())
}
