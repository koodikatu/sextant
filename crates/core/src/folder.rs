//! Folders that group saved connections in the sidebar.
//!
//! A [`FolderPath`] names a folder by its path from the top level: a list of names, one per
//! level. Only one level is allowed for now ([`MAX_FOLDER_DEPTH`]), but the path leaves room for
//! nested folders without changing how folders are stored.

use std::cmp::Ordering;
use std::fmt;

/// How deep folders may nest: one level, so a folder holds connections but no other folders.
pub const MAX_FOLDER_DEPTH: usize = 1;

/// Why a folder name or path can't be used.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FolderError {
    /// A name is empty, or only white space.
    #[error("a folder needs a name")]
    EmptyName,
    /// A name holds a control character, such as a line break or a tab.
    #[error("a folder name can't hold control characters")]
    ControlCharacter,
    /// The path is deeper than [`MAX_FOLDER_DEPTH`], or has no name at all.
    #[error("folders can't be nested")]
    Depth,
}

/// A folder, named by its path from the top level.
///
/// Every name is trimmed, not empty and free of control characters, and the path is between one
/// and [`MAX_FOLDER_DEPTH`] names long: a `FolderPath` that exists is always valid.
///
/// Folders sort by name, ignoring case first, so "alpha" comes before "Beta". Two folders are
/// the same only when their names are exactly equal; [`FolderPath::same_name`] compares them
/// ignoring case, to keep folders that differ only in case from being created by mistake.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FolderPath(Vec<String>);

impl FolderPath {
    /// A top-level folder named `name`, trimmed of surrounding white space.
    pub fn new(name: &str) -> Result<Self, FolderError> {
        Self::from_names([name])
    }

    /// The folder at the path `names`, one per level from the top. Each name is trimmed.
    pub fn from_names<S: AsRef<str>>(
        names: impl IntoIterator<Item = S>,
    ) -> Result<Self, FolderError> {
        let names = names
            .into_iter()
            .map(|name| check_name(name.as_ref()))
            .collect::<Result<Vec<_>, _>>()?;
        if names.is_empty() || names.len() > MAX_FOLDER_DEPTH {
            return Err(FolderError::Depth);
        }
        Ok(Self(names))
    }

    /// The names on the path, from the top level down.
    pub fn names(&self) -> &[String] {
        &self.0
    }

    /// The folder's own name: the last one on its path.
    pub fn name(&self) -> &str {
        self.0.last().map_or("", String::as_str)
    }

    /// Whether `other` has the same path, ignoring case.
    pub fn same_name(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self
                .0
                .iter()
                .zip(&other.0)
                .all(|(a, b)| a.to_lowercase() == b.to_lowercase())
    }
}

/// A name trimmed, or why it can't be one.
fn check_name(name: &str) -> Result<String, FolderError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(FolderError::EmptyName);
    }
    if name.chars().any(char::is_control) {
        return Err(FolderError::ControlCharacter);
    }
    Ok(name.to_owned())
}

impl Ord for FolderPath {
    fn cmp(&self, other: &Self) -> Ordering {
        let folded = |path: &Self| -> Vec<String> {
            path.0.iter().map(|name| name.to_lowercase()).collect()
        };
        folded(self)
            .cmp(&folded(other))
            .then_with(|| self.0.cmp(&other.0))
    }
}

impl PartialOrd for FolderPath {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for FolderPath {
    /// The path's names joined by " / ".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.join(" / "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_folder_name_is_trimmed_and_must_not_be_empty() {
        let folder = FolderPath::new("  Shop \t").unwrap();
        assert_eq!(folder.name(), "Shop");
        assert_eq!(folder.names(), ["Shop"]);
        assert_eq!(folder.to_string(), "Shop");
        assert_eq!(FolderPath::new(""), Err(FolderError::EmptyName));
        assert_eq!(FolderPath::new(" \t "), Err(FolderError::EmptyName));
    }

    #[test]
    fn a_folder_name_holds_any_printable_text() {
        for name in [
            "Clients / EU",
            "\"quoted\" & 'single'",
            "back\\slash",
            "Ünïcödé 数据库 🐘",
            "[[connection]]",
            "#not a comment",
        ] {
            assert_eq!(FolderPath::new(name).unwrap().name(), name);
        }
    }

    #[test]
    fn control_characters_and_nesting_are_refused() {
        assert_eq!(
            FolderPath::new("two\nlines"),
            Err(FolderError::ControlCharacter)
        );
        assert_eq!(
            FolderPath::new("a\u{7}b"),
            Err(FolderError::ControlCharacter)
        );
        assert_eq!(
            FolderPath::from_names(Vec::<String>::new()),
            Err(FolderError::Depth)
        );
        assert_eq!(
            FolderPath::from_names(["Clients", "EU"]),
            Err(FolderError::Depth)
        );
        assert_eq!(
            FolderPath::from_names(["Clients", ""]),
            Err(FolderError::EmptyName)
        );
    }

    #[test]
    fn errors_explain_the_problem() {
        assert_eq!(FolderError::EmptyName.to_string(), "a folder needs a name");
        assert_eq!(
            FolderError::ControlCharacter.to_string(),
            "a folder name can't hold control characters"
        );
        assert_eq!(FolderError::Depth.to_string(), "folders can't be nested");
    }

    #[test]
    fn folders_sort_by_name_ignoring_case_first() {
        let mut folders: Vec<FolderPath> = ["beta", "Alpha", "alpha", "Gamma", "ábc"]
            .into_iter()
            .map(|name| FolderPath::new(name).unwrap())
            .collect();
        folders.sort();
        let names: Vec<&str> = folders.iter().map(FolderPath::name).collect();
        assert_eq!(names, ["Alpha", "alpha", "beta", "Gamma", "ábc"]);
    }

    #[test]
    fn same_name_ignores_case_but_equality_does_not() {
        let shop = FolderPath::new("Shop").unwrap();
        let lower = FolderPath::new("shop").unwrap();
        assert!(shop.same_name(&lower));
        assert_ne!(shop, lower);
        assert!(!shop.same_name(&FolderPath::new("Shops").unwrap()));
    }

    proptest! {
        #[test]
        fn valid_names_round_trip_through_their_path(name in "\\PC{1,30}") {
            if let Ok(folder) = FolderPath::new(&name) {
                prop_assert_eq!(folder.name(), name.trim());
                prop_assert_eq!(FolderPath::from_names(folder.names()), Ok(folder.clone()));
                prop_assert_eq!(folder.cmp(&folder), Ordering::Equal);
            }
        }
    }
}
