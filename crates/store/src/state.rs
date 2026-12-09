//! What the app remembers between runs that isn't a setting: the commands recently run from the
//! command palette.
//!
//! The file lives in the state directory ([`crate::fs::state_dir`]) as [`STATE_FILE`]. The app
//! owns it and rewrites it as it goes; it isn't meant to be edited by hand:
//!
//! ```toml
//! version = 1
//!
//! [palette]
//! recent = ["workspace::ToggleSidebar", "sextant::OpenSettings"]
//! ```
//!
//! Only the names of actions are stored: never query text, connection data or anything else.
//!
//! Nothing in this file is worth stopping or warning the user for. A file that is missing, can't
//! be read or isn't understood gives an empty state, and the problem is returned for the log.
//! The next write replaces it, except when it was written by a newer build: then it is kept as it
//! is, so running an older build doesn't throw away what a newer one remembered.

use std::fmt::{self, Write as _};

use toml::{Table, Value};

pub use crate::settings::FileRead;

/// The name of the state file inside the state directory.
pub const STATE_FILE: &str = "state.toml";

/// The version of the file format this build writes. A file with a newer version is read as an
/// empty state and never overwritten.
pub const FORMAT_VERSION: u32 = 1;

/// How many recently run commands are remembered.
pub const RECENT_COMMANDS_LIMIT: usize = 20;

/// The table that holds what the command palette remembers.
const PALETTE_TABLE: &str = "palette";
/// The key of the recently run commands in [`PALETTE_TABLE`].
const RECENT_KEY: &str = "recent";

/// What the app remembers between runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppState {
    recent_commands: Vec<String>,
}

impl AppState {
    /// A state whose recently run commands are `names`, most recent first.
    ///
    /// Empty names and repeated ones are dropped, keeping the most recent, and only the first
    /// [`RECENT_COMMANDS_LIMIT`] are kept.
    pub fn with_recent_commands<S: Into<String>>(names: impl IntoIterator<Item = S>) -> Self {
        let mut recent_commands: Vec<String> = Vec::new();
        for name in names {
            if recent_commands.len() == RECENT_COMMANDS_LIMIT {
                break;
            }
            let name = name.into();
            if !name.trim().is_empty() && !recent_commands.contains(&name) {
                recent_commands.push(name);
            }
        }
        Self { recent_commands }
    }

    /// The names of the actions recently run from the command palette, most recent first, such
    /// as `workspace::ToggleSidebar`. They may name actions that no longer exist: the caller
    /// drops those.
    pub fn recent_commands(&self) -> &[String] {
        &self.recent_commands
    }
}

/// Something wrong with the state file. It is logged, never shown: the state it concerns is
/// simply forgotten.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum StateProblem {
    /// The file exists but couldn't be read.
    Unreadable {
        /// The error, as the operating system describes it.
        detail: String,
    },
    /// The file isn't valid TOML.
    Syntax {
        /// The error, as the TOML parser describes it, without the file's text.
        detail: String,
    },
    /// The file has no `version`, or it isn't a whole number.
    MissingVersion,
    /// The file's `version` is one no version of the app has written.
    UnknownVersion {
        /// The file's version.
        found: i64,
    },
    /// The file was written by a newer version of the app. It is not overwritten.
    NewerVersion {
        /// The file's version.
        found: i64,
    },
    /// `palette.recent`, or the `palette` table, isn't what this build writes. The recently run
    /// commands are forgotten.
    InvalidRecentCommands,
}

impl StateProblem {
    /// Whether the file must be kept as it is: only when a newer build wrote it.
    pub fn prevents_saving(&self) -> bool {
        matches!(self, Self::NewerVersion { .. })
    }
}

impl fmt::Display for StateProblem {
    /// The problem for the log, in English.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable { detail } => write!(f, "the state file can't be read: {detail}"),
            Self::Syntax { detail } => write!(f, "the state file isn't valid TOML: {detail}"),
            Self::MissingVersion => f.write_str("the state file has no version"),
            Self::UnknownVersion { found } => {
                write!(f, "the state file has an unknown version {found}")
            }
            Self::NewerVersion { found } => write!(
                f,
                "the state file was written by a newer version (format {found}); it is kept as it is"
            ),
            Self::InvalidRecentCommands => {
                f.write_str("the state file's recent commands are not a list of names")
            }
        }
    }
}

/// The state read from the state file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadedState {
    /// The state: empty where the file has a problem.
    pub state: AppState,
    /// What was wrong. Empty when the file was missing or fully understood.
    pub problems: Vec<StateProblem>,
}

impl LoadedState {
    /// Whether the file may be replaced by the app's own writes.
    pub fn can_save(&self) -> bool {
        !self.problems.iter().any(StateProblem::prevents_saving)
    }
}

/// Reads the state from a read of the state file: its text, `None` when there is no file, or the
/// error. Never fails: problems are reported in the result.
pub fn load(read: FileRead) -> LoadedState {
    match read {
        Ok(None) => LoadedState::default(),
        Ok(Some(text)) => parse(&text),
        Err(detail) => LoadedState {
            state: AppState::default(),
            problems: vec![StateProblem::Unreadable { detail }],
        },
    }
}

/// Reads the state from the text of a state file.
pub fn parse(text: &str) -> LoadedState {
    let mut loaded = LoadedState::default();
    let mut table: Table = match text.parse() {
        Ok(table) => table,
        Err(err) => {
            let err: toml::de::Error = err;
            loaded.problems.push(StateProblem::Syntax {
                detail: err.message().trim().to_owned(),
            });
            return loaded;
        }
    };
    let version = match table.remove("version") {
        Some(Value::Integer(version)) => version,
        _ => {
            loaded.problems.push(StateProblem::MissingVersion);
            return loaded;
        }
    };
    if version > i64::from(FORMAT_VERSION) {
        loaded
            .problems
            .push(StateProblem::NewerVersion { found: version });
        return loaded;
    }
    if version < 1 {
        loaded
            .problems
            .push(StateProblem::UnknownVersion { found: version });
        return loaded;
    }
    match recent_commands(table.get(PALETTE_TABLE)) {
        Some(names) => loaded.state = AppState::with_recent_commands(names),
        None => loaded.problems.push(StateProblem::InvalidRecentCommands),
    }
    loaded
}

/// The names in the `palette` table: none when it is missing, `None` when it is malformed.
fn recent_commands(palette: Option<&Value>) -> Option<Vec<&str>> {
    let Some(palette) = palette else {
        return Some(Vec::new());
    };
    let Value::Table(palette) = palette else {
        return None;
    };
    match palette.get(RECENT_KEY) {
        None => Some(Vec::new()),
        Some(Value::Array(names)) => names.iter().map(Value::as_str).collect(),
        Some(_) => None,
    }
}

/// The text of the state file holding `state`, starting with `header` as a comment.
pub fn to_toml(state: &AppState, header: &str) -> String {
    let mut text = String::new();
    for line in header.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            text.push_str("#\n");
        } else {
            let _infallible = writeln!(text, "# {line}");
        }
    }
    if !text.is_empty() {
        text.push('\n');
    }
    let _infallible = writeln!(text, "version = {FORMAT_VERSION}");
    text.push_str("\n[palette]\n");
    let names: Vec<String> = state
        .recent_commands
        .iter()
        .map(|name| Value::from(name.as_str()).to_string())
        .collect();
    if names.is_empty() {
        text.push_str("recent = []\n");
    } else {
        text.push_str("recent = [\n");
        for name in names {
            let _infallible = writeln!(text, "    {name},");
        }
        text.push_str("]\n");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn names(loaded: &LoadedState) -> Vec<&str> {
        loaded
            .state
            .recent_commands()
            .iter()
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn a_state_round_trips_through_its_file() {
        let state = AppState::with_recent_commands(["workspace::ToggleSidebar", "sextant::Quit"]);
        let text = to_toml(&state, "Sextant's state.\n\nDon't edit.");
        assert_eq!(
            text,
            "# Sextant's state.\n#\n# Don't edit.\n\nversion = 1\n\n[palette]\nrecent = [\n    \
             \"workspace::ToggleSidebar\",\n    \"sextant::Quit\",\n]\n"
        );
        let loaded = parse(&text);
        assert_eq!(loaded.problems, []);
        assert_eq!(loaded.state, state);
        assert!(loaded.can_save());
    }

    #[test]
    fn an_empty_state_writes_an_empty_list() {
        let text = to_toml(&AppState::default(), "");
        assert_eq!(text, "version = 1\n\n[palette]\nrecent = []\n");
        assert_eq!(parse(&text), LoadedState::default());
    }

    #[test]
    fn a_missing_file_is_an_empty_state_without_problems() {
        let loaded = load(Ok(None));
        assert_eq!(loaded, LoadedState::default());
        assert!(loaded.can_save());
        // A file without a palette table, or without its list, remembers nothing either.
        assert_eq!(parse("version = 1\n"), LoadedState::default());
        assert_eq!(parse("version = 1\n[palette]\n"), LoadedState::default());
    }

    #[test]
    fn an_unreadable_file_is_an_empty_state_and_may_be_replaced() {
        let loaded = load(Err("permission denied".into()));
        assert_eq!(loaded.state, AppState::default());
        assert_eq!(
            loaded.problems,
            [StateProblem::Unreadable {
                detail: "permission denied".into()
            }]
        );
        assert!(loaded.can_save());
        assert_eq!(
            loaded.problems[0].to_string(),
            "the state file can't be read: permission denied"
        );
    }

    #[test]
    fn a_corrupted_file_is_an_empty_state_and_may_be_replaced() {
        for text in [
            "version = 1\n[palette\nrecent = [\"a::B\"]",
            "\u{0}\u{1}garbage",
            "version = 1\nversion = 2\n",
        ] {
            let loaded = load(Ok(Some(text.to_owned())));
            assert_eq!(loaded.state, AppState::default(), "{text:?}");
            assert!(
                matches!(loaded.problems[..], [StateProblem::Syntax { .. }]),
                "{text:?}: {:?}",
                loaded.problems
            );
            assert!(loaded.can_save());
        }
    }

    #[test]
    fn a_syntax_error_is_logged_without_the_file_text() {
        let loaded = parse("[palette]\nrecent = [\"secret-looking-text\"\n");
        let message = loaded.problems[0].to_string();
        assert!(message.starts_with("the state file isn't valid TOML: "));
        assert!(!message.contains("secret-looking-text"), "{message}");
    }

    #[test]
    fn a_file_without_a_known_version_is_an_empty_state() {
        let cases = [
            (
                "[palette]\nrecent = [\"a::B\"]\n",
                StateProblem::MissingVersion,
            ),
            (
                "version = \"1\"\n[palette]\nrecent = [\"a::B\"]\n",
                StateProblem::MissingVersion,
            ),
            (
                "version = 0\n[palette]\nrecent = [\"a::B\"]\n",
                StateProblem::UnknownVersion { found: 0 },
            ),
        ];
        for (text, problem) in cases {
            let loaded = parse(text);
            assert_eq!(loaded.state, AppState::default(), "{text:?}");
            assert_eq!(loaded.problems, std::slice::from_ref(&problem), "{text:?}");
            assert!(loaded.can_save(), "{text:?}");
            assert!(!problem.to_string().is_empty());
        }
    }

    #[test]
    fn a_file_from_a_newer_build_is_kept() {
        let loaded = parse("version = 2\n[palette]\nrecent = [\"a::B\"]\n");
        assert_eq!(loaded.state, AppState::default());
        assert_eq!(loaded.problems, [StateProblem::NewerVersion { found: 2 }]);
        assert!(!loaded.can_save());
        assert!(loaded.problems[0].to_string().contains("kept"));
    }

    #[test]
    fn malformed_recent_commands_are_forgotten() {
        for text in [
            "version = 1\npalette = \"a::B\"\n",
            "version = 1\n[palette]\nrecent = \"a::B\"\n",
            "version = 1\n[palette]\nrecent = [\"a::B\", 3]\n",
        ] {
            let loaded = parse(text);
            assert_eq!(loaded.state, AppState::default(), "{text:?}");
            assert_eq!(
                loaded.problems,
                [StateProblem::InvalidRecentCommands],
                "{text:?}"
            );
            assert!(loaded.can_save());
            assert!(!loaded.problems[0].to_string().is_empty());
        }
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let loaded = parse(
            "version = 1\nwindow = { width = 3 }\n[palette]\nrecent = [\"a::B\"]\nother = 1\n",
        );
        assert_eq!(loaded.problems, []);
        assert_eq!(names(&loaded), ["a::B"]);
    }

    #[test]
    fn recent_commands_are_deduplicated_and_limited() {
        let many: Vec<String> = (0..30).map(|index| format!("a::Command{index}")).collect();
        let state = AppState::with_recent_commands(
            ["a::First", "", "  ", "a::First", "a::Second"]
                .into_iter()
                .map(String::from)
                .chain(many),
        );
        assert_eq!(state.recent_commands().len(), RECENT_COMMANDS_LIMIT);
        assert_eq!(
            state.recent_commands()[..3],
            ["a::First", "a::Second", "a::Command0"]
        );

        // The same holds for a file edited by hand.
        let loaded =
            parse("version = 1\n[palette]\nrecent = [\"a::B\", \"a::C\", \"a::B\", \"\"]\n");
        assert_eq!(names(&loaded), ["a::B", "a::C"]);
    }

    proptest! {
        /// Whatever names are remembered, the file gives them back in the same order.
        #[test]
        fn written_state_reads_back(
            names in proptest::collection::vec("\\PC{1,40}", 0..30)
        ) {
            let state = AppState::with_recent_commands(names);
            let loaded = parse(&to_toml(&state, "header\nsecond line"));
            prop_assert_eq!(loaded.problems, vec![]);
            prop_assert_eq!(loaded.state, state);
        }

        /// No input makes reading panic, and the result never holds more than the limit.
        #[test]
        fn parsing_never_panics(text in "\\PC{0,200}") {
            let loaded = parse(&text);
            prop_assert!(loaded.state.recent_commands().len() <= RECENT_COMMANDS_LIMIT);
        }
    }
}
