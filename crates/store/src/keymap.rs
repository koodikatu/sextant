//! The user's keymap file: key bindings that replace the default shortcuts of actions.
//!
//! The file lives in the configuration directory as [`KEYMAP_FILE`]. Its `[bindings]` table maps
//! an action's name to the key combinations that run it:
//!
//! ```toml
//! [bindings]
//! "workspace::ToggleSidebar" = "secondary-b"
//! "workspace::NextTab" = ["ctrl-tab", "ctrl-pagedown"]
//! "workspace::CloseTab" = []
//! ```
//!
//! This module only reads the file's structure. It doesn't know which actions exist or which key
//! combinations are valid: the UI checks that when it applies the bindings. A problem with one
//! entry is reported and that entry skipped; only a file that isn't valid TOML is rejected as a
//! whole.

use std::ops::Range;

use toml::{Table, Value};

/// The name of the keymap file inside the configuration directory.
pub const KEYMAP_FILE: &str = "keymap.toml";

/// The name of the table that holds the bindings.
pub const BINDINGS_TABLE: &str = "bindings";

/// The bindings the user set for one action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeymapEntry {
    action: String,
    keys: Vec<String>,
}

impl KeymapEntry {
    /// An entry that binds `action` to `keys`.
    pub fn new(action: impl Into<String>, keys: Vec<String>) -> Self {
        Self {
            action: action.into(),
            keys,
        }
    }

    /// The action's name, as the user wrote it, such as `workspace::ToggleSidebar`.
    pub fn action(&self) -> &str {
        &self.action
    }

    /// The key combinations, as the user wrote them. Each is one or more keystrokes separated
    /// by spaces, such as `secondary-k secondary-s`. Empty when the user removed every shortcut
    /// of the action.
    pub fn keys(&self) -> &[String] {
        &self.keys
    }
}

/// A part of the keymap file that was skipped. The rest of the file still applies.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeymapFileProblem {
    /// A top-level key other than `[bindings]`.
    UnknownKey(String),
    /// `bindings` is not a table.
    BindingsNotATable,
    /// The value for an action is neither a string nor an array of strings.
    InvalidValue {
        /// The action's name.
        action: String,
    },
}

/// The keymap file isn't valid TOML. None of it applies.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct KeymapSyntaxError {
    message: String,
    line: Option<usize>,
}

impl KeymapSyntaxError {
    /// What is wrong, as the TOML parser describes it.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The line where the error is, counted from 1, when the parser knows it.
    pub fn line(&self) -> Option<usize> {
        self.line
    }
}

/// The bindings in a keymap file, in the order of the action names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeymapFile {
    entries: Vec<KeymapEntry>,
    problems: Vec<KeymapFileProblem>,
}

impl KeymapFile {
    /// Reads the bindings from the text of a keymap file.
    ///
    /// Entries with a problem are skipped and listed in [`Self::problems`]. Fails only when the
    /// text isn't valid TOML.
    pub fn parse(text: &str) -> Result<Self, KeymapSyntaxError> {
        let table: Table = text.parse().map_err(|err: toml::de::Error| {
            let message = err.message().trim().to_owned();
            KeymapSyntaxError {
                message,
                line: err.span().map(|span| line_of(text, span)),
            }
        })?;
        let mut file = Self::default();
        for (key, value) in table {
            if key != BINDINGS_TABLE {
                file.problems.push(KeymapFileProblem::UnknownKey(key));
                continue;
            }
            let Value::Table(bindings) = value else {
                file.problems.push(KeymapFileProblem::BindingsNotATable);
                continue;
            };
            for (action, value) in bindings {
                match keys_of(value) {
                    Some(keys) => file.entries.push(KeymapEntry { action, keys }),
                    None => file
                        .problems
                        .push(KeymapFileProblem::InvalidValue { action }),
                }
            }
        }
        // TOML tables may keep the file's order or sort their keys, depending on the features
        // other crates enable; sort, so the result never depends on that.
        file.entries.sort_by(|a, b| a.action.cmp(&b.action));
        file.problems.sort();
        Ok(file)
    }

    /// The valid entries, at most one per action.
    pub fn entries(&self) -> &[KeymapEntry] {
        &self.entries
    }

    /// The parts of the file that were skipped.
    pub fn problems(&self) -> &[KeymapFileProblem] {
        &self.problems
    }
}

/// The key combinations in an action's value: one string, or an array of strings.
fn keys_of(value: Value) -> Option<Vec<String>> {
    match value {
        Value::String(keys) => Some(vec![keys]),
        Value::Array(values) => values
            .into_iter()
            .map(|value| match value {
                Value::String(keys) => Some(keys),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// The line, counted from 1, where `span` starts in `text`.
fn line_of(text: &str, span: Range<usize>) -> usize {
    let start = span.start.min(text.len());
    text.as_bytes()[..start]
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
        + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn entry(action: &str, keys: &[&str]) -> KeymapEntry {
        KeymapEntry::new(action, keys.iter().map(|k| (*k).to_owned()).collect())
    }

    #[test]
    fn reads_single_and_multiple_bindings() {
        let file = KeymapFile::parse(
            r#"
            [bindings]
            "workspace::ToggleSidebar" = "secondary-b"
            "workspace::NextTab" = ["ctrl-tab", "ctrl-pagedown"]
            "workspace::CloseTab" = []
            "#,
        )
        .unwrap();
        assert_eq!(
            file.entries(),
            [
                entry("workspace::CloseTab", &[]),
                entry("workspace::NextTab", &["ctrl-tab", "ctrl-pagedown"]),
                entry("workspace::ToggleSidebar", &["secondary-b"]),
            ]
        );
        assert_eq!(file.problems(), []);
    }

    #[test]
    fn an_empty_file_has_no_bindings() {
        assert_eq!(KeymapFile::parse("").unwrap(), KeymapFile::default());
        assert_eq!(
            KeymapFile::parse("# only a comment\n[bindings]\n").unwrap(),
            KeymapFile::default()
        );
    }

    #[test]
    fn invalid_entries_are_skipped_and_reported() {
        let file = KeymapFile::parse(
            r#"
            theme = "dark"
            [bindings]
            "a::Number" = 5
            "a::Mixed" = ["ctrl-a", 1]
            "a::Good" = "ctrl-g"
            "#,
        )
        .unwrap();
        assert_eq!(file.entries(), [entry("a::Good", &["ctrl-g"])]);
        assert_eq!(
            file.problems(),
            [
                KeymapFileProblem::UnknownKey("theme".into()),
                KeymapFileProblem::InvalidValue {
                    action: "a::Mixed".into()
                },
                KeymapFileProblem::InvalidValue {
                    action: "a::Number".into()
                },
            ]
        );
    }

    #[test]
    fn bindings_must_be_a_table() {
        let file = KeymapFile::parse("bindings = \"ctrl-b\"").unwrap();
        assert_eq!(file.entries(), []);
        assert_eq!(file.problems(), [KeymapFileProblem::BindingsNotATable]);
    }

    #[test]
    fn a_syntax_error_names_its_line() {
        let err =
            KeymapFile::parse("[bindings]\n\"a::B\" = \"ctrl-b\"\n\"a::C\" = \n").unwrap_err();
        assert_eq!(err.line(), Some(3));
        assert!(!err.message().is_empty());
        assert_eq!(err.to_string(), err.message());

        // A key defined twice is a TOML error too.
        let err =
            KeymapFile::parse("[bindings]\n\"a::B\" = \"x\"\n\"a::B\" = \"y\"\n").unwrap_err();
        assert_eq!(err.line(), Some(3));
    }

    #[test]
    fn line_numbers_count_from_one() {
        assert_eq!(line_of("abc", 0..1), 1);
        assert_eq!(line_of("a\nb\nc", 4..5), 3);
        assert_eq!(line_of("a\n", 99..100), 2);
    }

    proptest! {
        /// Whatever bindings are written, reading the file gives them back.
        #[test]
        fn written_bindings_read_back(
            bindings in proptest::collection::btree_map(
                "[a-z]{1,8}::[A-Za-z]{1,12}",
                proptest::collection::vec("[a-z0-9 -]{0,16}", 0..4),
                0..8,
            )
        ) {
            let mut text = String::from("[bindings]\n");
            for (action, keys) in &bindings {
                let keys: Vec<String> = keys.iter().map(|k| format!("{k:?}")).collect();
                text.push_str(&format!("{action:?} = [{}]\n", keys.join(", ")));
            }
            let file = KeymapFile::parse(&text).unwrap();
            let read: Vec<(String, Vec<String>)> = file
                .entries()
                .iter()
                .map(|e| (e.action().to_owned(), e.keys().to_vec()))
                .collect();
            let written: Vec<(String, Vec<String>)> = bindings.into_iter().collect();
            prop_assert_eq!(read, written);
            prop_assert!(file.problems().is_empty());
        }

        /// No input makes the parser panic.
        #[test]
        fn parsing_never_panics(text in ".{0,200}") {
            let _ = KeymapFile::parse(&text);
        }
    }
}
