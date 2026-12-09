//! Domain types shared by every Sextant crate.
//!
//! This crate performs no I/O and knows nothing about the UI or the database driver.

pub mod connection;
pub mod secret;

/// The product name, shown in window titles, menus and the About dialog.
///
/// This is the only place the name is defined: use this constant everywhere else.
pub const APP_NAME: &str = "Sextant";

/// The application version, taken from the workspace manifest.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_name_is_sextant() {
        assert_eq!(APP_NAME, "Sextant");
    }

    #[test]
    fn app_version_is_semver() {
        let parts: Vec<_> = APP_VERSION.split('.').collect();
        assert_eq!(
            parts.len(),
            3,
            "version {APP_VERSION} is not MAJOR.MINOR.PATCH"
        );
        assert!(parts.iter().all(|p| p.parse::<u64>().is_ok()));
    }
}
