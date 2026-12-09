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
//! [`edit`] changes one action's entry in the file's text and leaves the rest as the user wrote
//! it, so the app and a text editor can both change the file.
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

    /// The entry of the action named `action`, if the file has one.
    pub fn get(&self, action: &str) -> Option<&KeymapEntry> {
        self.entries.iter().find(|entry| entry.action == action)
    }

    /// This keymap with `change` made to the bindings of `action`, as [`edit`] makes it to the
    /// file's text. The problems stay as they are.
    pub fn with_change(&self, action: &str, change: &BindingChange) -> Self {
        let mut file = self.clone();
        file.entries.retain(|entry| entry.action != action);
        if let BindingChange::Set(keys) = change {
            file.entries.push(KeymapEntry::new(action, keys.clone()));
            file.entries.sort_by(|a, b| a.action.cmp(&b.action));
        }
        file
    }
}

/// A change to the bindings of one action in the keymap file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingChange {
    /// Bind the action to exactly these key combinations, replacing its defaults. An empty list
    /// leaves it without a shortcut.
    Set(Vec<String>),
    /// Remove the action's entry, so it has its default shortcuts again.
    Reset,
}

/// Why the keymap file can't be changed. The file is left as it is.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum KeymapEditError {
    /// The file isn't valid TOML.
    #[error(transparent)]
    Syntax(#[from] KeymapSyntaxError),
    /// The file has a `bindings` key that isn't a table.
    #[error("\"{BINDINGS_TABLE}\" is not a table")]
    BindingsNotATable,
}

/// The text of the keymap file `text` with `change` made to the bindings of `action`.
///
/// Only that action's entry changes. Everything else in the file stays as it was written:
/// other entries, comments, blank lines, and even keys and values the app doesn't understand.
/// A changed entry keeps the comments around it, and a removed entry's line goes while the
/// comments above it stay. A new entry goes at the end of `[bindings]`, which is added at the
/// end of the file if it is missing. One key combination is written as a string, several as an
/// array.
///
/// Fails, changing nothing, when `text` isn't valid TOML or `bindings` isn't a table: the user
/// fixes the file first, so nothing they wrote is lost.
pub fn edit(text: &str, action: &str, change: &BindingChange) -> Result<String, KeymapEditError> {
    // The same parser as `KeymapFile::parse`, so errors read the same.
    let file = KeymapFile::parse(text)?;
    if file
        .problems
        .contains(&KeymapFileProblem::BindingsNotATable)
    {
        return Err(KeymapEditError::BindingsNotATable);
    }
    let expected = file.with_change(action, change);
    // Editing the entry's own text leaves every byte around it alone. When that isn't possible
    // (a new entry, an entry inside an inline table), the document model writes the change.
    if let Some(edited) = edit_in_place(text, action, change)
        && KeymapFile::parse(&edited).is_ok_and(|file| file.entries == expected.entries)
    {
        return Ok(edited);
    }
    edit_document(text, action, change)
}

/// `change` made to the existing entry of `action` in a `[bindings]` table by replacing its text:
/// the value for [`BindingChange::Set`], the entry's lines for [`BindingChange::Reset`]. `None`
/// when the file has no such entry, or its position is unknown.
fn edit_in_place(text: &str, action: &str, change: &BindingChange) -> Option<String> {
    let document = toml_edit::Document::parse(text).ok()?;
    let bindings = document.get(BINDINGS_TABLE)?.as_table()?;
    let (key, item) = bindings.get_key_value(action)?;
    let value = item.span()?;
    let mut edited = String::with_capacity(text.len());
    match change {
        BindingChange::Set(keys) => {
            let mut new_value = keys_value(keys);
            new_value.decor_mut().clear();
            edited.push_str(text.get(..value.start)?);
            edited.push_str(&new_value.to_string());
            edited.push_str(text.get(value.end..)?);
        }
        BindingChange::Reset => {
            let key = key.span()?;
            let line_start = text.get(..key.start)?.rfind('\n').map_or(0, |at| at + 1);
            let rest = text.get(value.end..)?;
            let line_end = rest.find('\n').map_or(text.len(), |at| value.end + at + 1);
            edited.push_str(text.get(..line_start)?);
            edited.push_str(text.get(line_end..)?);
        }
    }
    Some(edited)
}

/// `change` made through the document model, which keeps comments but may move them when an
/// entry is removed.
fn edit_document(
    text: &str,
    action: &str,
    change: &BindingChange,
) -> Result<String, KeymapEditError> {
    let mut document: toml_edit::DocumentMut =
        text.parse()
            .map_err(|err: toml_edit::TomlError| KeymapSyntaxError {
                message: err.message().trim().to_owned(),
                line: err.span().map(|span| line_of(text, span)),
            })?;
    let root = document.as_table_mut();
    if !root.contains_key(BINDINGS_TABLE) {
        if matches!(change, BindingChange::Reset) {
            return Ok(text.to_owned());
        }
        root.insert(
            BINDINGS_TABLE,
            toml_edit::Item::Table(toml_edit::Table::new()),
        );
    }
    let bindings = root
        .get_mut(BINDINGS_TABLE)
        .and_then(toml_edit::Item::as_table_like_mut)
        .ok_or(KeymapEditError::BindingsNotATable)?;
    match change {
        BindingChange::Reset => {
            bindings.remove(action);
        }
        BindingChange::Set(keys) => {
            let mut value = keys_value(keys);
            match bindings
                .get_mut(action)
                .and_then(toml_edit::Item::as_value_mut)
            {
                Some(old) => {
                    // Keep the spacing and any comment after the old value.
                    *value.decor_mut() = old.decor().clone();
                    *old = value;
                }
                None => {
                    bindings.insert(action, toml_edit::Item::Value(value));
                }
            }
        }
    }
    Ok(document.to_string())
}

/// `keys` as the value of an entry: a string for one combination, an array otherwise.
fn keys_value(keys: &[String]) -> toml_edit::Value {
    match keys {
        [single] => toml_edit::Value::from(single.as_str()),
        _ => toml_edit::Value::Array(keys.iter().map(String::as_str).collect()),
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

    fn set(keys: &[&str]) -> BindingChange {
        BindingChange::Set(keys.iter().map(|k| (*k).to_owned()).collect())
    }

    #[test]
    fn entries_are_found_by_action_and_changed_in_memory() {
        let file = KeymapFile::parse("[bindings]\n\"a::B\" = \"ctrl-b\"\n").unwrap();
        assert_eq!(file.get("a::B"), Some(&entry("a::B", &["ctrl-b"])));
        assert_eq!(file.get("a::C"), None);

        let changed = file.with_change("a::A", &set(&["ctrl-a", "ctrl-k a"]));
        assert_eq!(
            changed.entries(),
            [
                entry("a::A", &["ctrl-a", "ctrl-k a"]),
                entry("a::B", &["ctrl-b"])
            ]
        );
        let changed = changed.with_change("a::B", &set(&[]));
        assert_eq!(changed.get("a::B"), Some(&entry("a::B", &[])));
        let changed = changed.with_change("a::A", &BindingChange::Reset);
        assert_eq!(changed.entries(), [entry("a::B", &[])]);
    }

    #[test]
    fn editing_an_empty_file_adds_the_bindings_table() {
        assert_eq!(
            edit("", "a::B", &set(&["ctrl-b"])).unwrap(),
            "[bindings]\n\"a::B\" = \"ctrl-b\"\n"
        );
        assert_eq!(
            edit("", "a::B", &set(&["ctrl-b", "ctrl-k b"])).unwrap(),
            "[bindings]\n\"a::B\" = [\"ctrl-b\", \"ctrl-k b\"]\n"
        );
        assert_eq!(
            edit("", "a::B", &set(&[])).unwrap(),
            "[bindings]\n\"a::B\" = []\n"
        );
        // Resetting an action the file doesn't name changes nothing.
        assert_eq!(edit("", "a::B", &BindingChange::Reset).unwrap(), "");
        let text = "# just a comment\n";
        assert_eq!(edit(text, "a::B", &BindingChange::Reset).unwrap(), text);
    }

    /// A file written by hand, with comments everywhere and entries the app doesn't understand.
    const HAND_WRITTEN: &str = r#"# My shortcuts.
theme = "dark" # not a keymap setting

[bindings]
# Sidebar on B.
"a::Sidebar" = "ctrl-b" # muscle memory
"a::Tabs" = [
  "ctrl-tab", # next
  "ctrl-pagedown",
]
"a::Broken" = 5

# The end.
"#;

    #[test]
    fn changing_an_entry_keeps_everything_around_it() {
        let edited = edit(HAND_WRITTEN, "a::Sidebar", &set(&["ctrl-shift-b"])).unwrap();
        assert_eq!(
            edited,
            HAND_WRITTEN.replace(
                "\"a::Sidebar\" = \"ctrl-b\"",
                "\"a::Sidebar\" = \"ctrl-shift-b\""
            )
        );

        let edited = edit(HAND_WRITTEN, "a::Tabs", &set(&["alt-right"])).unwrap();
        let tabs = "[\n  \"ctrl-tab\", # next\n  \"ctrl-pagedown\",\n]";
        assert_eq!(edited, HAND_WRITTEN.replace(tabs, "\"alt-right\""));

        // An invalid value is replaced by a valid one.
        let edited = edit(HAND_WRITTEN, "a::Broken", &set(&["f5", "f6"])).unwrap();
        assert_eq!(
            edited,
            HAND_WRITTEN.replace("\"a::Broken\" = 5", "\"a::Broken\" = [\"f5\", \"f6\"]")
        );
        assert_eq!(KeymapFile::parse(&edited).unwrap().problems().len(), 1);
    }

    #[test]
    fn resetting_an_entry_removes_its_lines_and_keeps_the_comments_above() {
        let edited = edit(HAND_WRITTEN, "a::Sidebar", &BindingChange::Reset).unwrap();
        assert_eq!(
            edited,
            HAND_WRITTEN.replace("\"a::Sidebar\" = \"ctrl-b\" # muscle memory\n", "")
        );
        assert!(edited.contains("# Sidebar on B.\n\"a::Tabs\""), "{edited}");

        let edited = edit(HAND_WRITTEN, "a::Tabs", &BindingChange::Reset).unwrap();
        let tabs = "\"a::Tabs\" = [\n  \"ctrl-tab\", # next\n  \"ctrl-pagedown\",\n]\n";
        assert_eq!(edited, HAND_WRITTEN.replace(tabs, ""));

        // The last line of a file without a final newline.
        let edited = edit(
            "[bindings]\n\"a::B\" = \"x\"",
            "a::B",
            &BindingChange::Reset,
        );
        assert_eq!(edited.unwrap(), "[bindings]\n");
    }

    #[test]
    fn new_entries_go_at_the_end_of_the_bindings() {
        let edited = edit(HAND_WRITTEN, "a::New", &set(&["ctrl-n"])).unwrap();
        let file = KeymapFile::parse(&edited).unwrap();
        assert_eq!(file.get("a::New"), Some(&entry("a::New", &["ctrl-n"])));
        assert_eq!(
            file.get("a::Sidebar"),
            Some(&entry("a::Sidebar", &["ctrl-b"]))
        );
        // Every line the user wrote is still there, in order.
        let kept: Vec<&str> = edited
            .lines()
            .filter(|line| !line.contains("a::New"))
            .collect();
        assert_eq!(kept, HAND_WRITTEN.lines().collect::<Vec<_>>());

        // Bindings in a table further up still get the new entry, not the table below.
        let text = "[bindings]\n\"a::B\" = \"x\"\n\n[other]\nkey = 1\n";
        let edited = edit(text, "a::C", &set(&["y"])).unwrap();
        assert_eq!(
            edited,
            "[bindings]\n\"a::B\" = \"x\"\n\"a::C\" = \"y\"\n\n[other]\nkey = 1\n"
        );
    }

    #[test]
    fn a_template_with_commented_entries_keeps_them() {
        let text = "# Header.\n\n[bindings]\n# \"a::B\" = \"ctrl-b\"  # B\n# \"a::C\" = []  # C\n";
        let edited = edit(text, "a::C", &set(&["ctrl-c"])).unwrap();
        assert!(edited.starts_with("# Header.\n\n[bindings]\n"), "{edited}");
        for line in text.lines() {
            assert!(
                edited.lines().any(|edited| edited == line),
                "{line} in {edited}"
            );
        }
        let file = KeymapFile::parse(&edited).unwrap();
        assert_eq!(file.entries(), [entry("a::C", &["ctrl-c"])]);

        // Removing it again leaves the template as it was.
        assert_eq!(edit(&edited, "a::C", &BindingChange::Reset).unwrap(), text);
    }

    #[test]
    fn inline_and_dotted_bindings_can_be_edited() {
        let text = "bindings = { \"a::B\" = \"x\", \"a::C\" = \"y\" }\n";
        let edited = edit(text, "a::B", &BindingChange::Reset).unwrap();
        assert_eq!(
            KeymapFile::parse(&edited).unwrap().entries(),
            [entry("a::C", &["y"])]
        );
        let edited = edit(text, "a::D", &set(&["z"])).unwrap();
        assert_eq!(KeymapFile::parse(&edited).unwrap().entries().len(), 3);

        let text = "bindings.\"a::B\" = \"x\"\n";
        let edited = edit(text, "a::B", &set(&["w"])).unwrap();
        assert_eq!(
            KeymapFile::parse(&edited).unwrap().entries(),
            [entry("a::B", &["w"])]
        );
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_edited() {
        let err = edit("[bindings\n", "a::B", &set(&["x"])).unwrap_err();
        assert!(matches!(&err, KeymapEditError::Syntax(syntax) if syntax.line() == Some(1)));
        assert!(!err.to_string().is_empty());

        let err = edit("bindings = 1\n", "a::B", &set(&["x"])).unwrap_err();
        assert_eq!(err, KeymapEditError::BindingsNotATable);
        assert_eq!(err.to_string(), "\"bindings\" is not a table");
    }

    /// One change to an action of a generated keymap.
    fn any_change() -> impl Strategy<Value = BindingChange> {
        prop_oneof![
            Just(BindingChange::Reset),
            proptest::collection::vec("[a-z0-9 -]{1,12}", 0..3).prop_map(BindingChange::Set),
        ]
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

        /// Any change to a commented keymap changes exactly that action, and keeps every
        /// comment.
        #[test]
        fn edits_change_one_action_and_keep_comments(
            bindings in proptest::collection::btree_map(
                "[a-z]{1,4}::[A-Z][a-z]{0,4}",
                proptest::collection::vec("[a-z0-9 -]{0,10}", 0..3),
                0..6,
            ),
            pick in any::<proptest::sample::Index>(),
            new_action in "[a-z]{1,4}::[A-Z][a-z]{0,4}",
            use_existing in any::<bool>(),
            change in any_change(),
        ) {
            let mut text = String::from("# head\n[bindings]\n");
            for (action, keys) in &bindings {
                let keys: Vec<String> = keys.iter().map(|k| format!("{k:?}")).collect();
                text.push_str(&format!("# about {action}\n{action:?} = [{}] # after\n", keys.join(", ")));
            }
            text.push_str("# tail\n");
            let names: Vec<&String> = bindings.keys().collect();
            let action = if use_existing && !names.is_empty() {
                pick.get(&names).as_str().to_owned()
            } else {
                new_action
            };

            let edited = edit(&text, &action, &change).unwrap();
            let before = KeymapFile::parse(&text).unwrap();
            let after = KeymapFile::parse(&edited).unwrap();
            let expected = before.with_change(&action, &change);
            prop_assert_eq!(after.entries(), expected.entries());
            prop_assert!(after.problems().is_empty());
            for line in text.lines().filter(|line| line.starts_with('#')) {
                prop_assert!(edited.lines().any(|edited| edited == line), "lost {}", line);
            }
        }

        /// No input makes the parser panic.
        #[test]
        fn parsing_never_panics(text in ".{0,200}") {
            let _ = KeymapFile::parse(&text);
        }
    }
}
