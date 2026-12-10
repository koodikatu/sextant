//! Domain types shared by every Sextant crate.
//!
//! This crate performs no I/O and knows nothing about the UI or the database driver.

pub mod connection;
pub mod edit;
pub mod folder;
pub mod query;
pub mod results;
pub mod schema;
pub mod secret;
pub mod theme;
pub mod transaction;
pub mod value;

/// The product name, shown in window titles, menus and the About dialog.
///
/// This is the only place the name is defined: use this constant everywhere else.
pub const APP_NAME: &str = "Sextant";

/// The application identifier: the macOS bundle identifier, the Linux desktop entry and AppStream
/// component ID, and the Wayland app ID and X11 window class.
///
/// Reverse-DNS, based on the project's GitHub organization (ADR 0007). The packaging files under
/// `packaging/` repeat it in their file names and contents; a test in `crates/app` keeps them in
/// sync.
pub const APP_ID: &str = "io.github.koodikatu.Sextant";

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
    fn app_id_is_reverse_dns_ending_in_app_name() {
        let parts: Vec<_> = APP_ID.split('.').collect();
        assert!(parts.len() >= 3, "{APP_ID} is not reverse-DNS");
        assert_eq!(parts.last(), Some(&APP_NAME));
        assert!(
            parts
                .iter()
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')),
            "{APP_ID} has characters AppStream does not allow"
        );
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
