//! What the app remembers between runs that isn't a setting: the commands recently run from the
//! command palette, whether the product tour was finished or dismissed, and which connection
//! folders are collapsed in the sidebar.
//!
//! The file lives in the state directory ([`crate::fs::state_dir`]) as [`STATE_FILE`]. The app
//! owns it and rewrites it as it goes; it isn't meant to be edited by hand:
//!
//! ```toml
//! version = 3
//!
//! [palette]
//! recent = ["workspace::ToggleSidebar", "sextant::OpenSettings"]
//!
//! [tour]
//! status = "finished"
//!
//! [connections]
//! collapsed = [["Clients"]]
//! ```
//!
//! Only the names of actions, how the tour ended and the paths of collapsed folders are stored:
//! never query text, connection settings or anything else.
//!
//! Version 1 had no `tour` table. A file of that version is upgraded as it is read: its recent
//! commands are kept, the tour counts as not seen yet, and the next write saves the current
//! version. Version 2 had no `connections` table: every folder of such a file is expanded.
//!
//! Nothing in this file is worth stopping or warning the user for. A file that is missing, can't
//! be read or isn't understood gives an empty state, and the problem is returned for the log.
//! The next write replaces it, except when it was written by a newer build: then it is kept as it
//! is, so running an older build doesn't throw away what a newer one remembered.

use std::collections::BTreeSet;
use std::fmt::{self, Write as _};

use sextant_core::folder::FolderPath;
use toml::{Table, Value};

pub use crate::settings::FileRead;

/// The name of the state file inside the state directory.
pub const STATE_FILE: &str = "state.toml";

/// The version of the file format this build writes. A file with a newer version is read as an
/// empty state and never overwritten.
pub const FORMAT_VERSION: u32 = 3;

/// How many recently run commands are remembered.
pub const RECENT_COMMANDS_LIMIT: usize = 20;

/// The table that holds what the command palette remembers.
const PALETTE_TABLE: &str = "palette";
/// The key of the recently run commands in [`PALETTE_TABLE`].
const RECENT_KEY: &str = "recent";
/// The table that holds what is remembered about the product tour.
const TOUR_TABLE: &str = "tour";
/// The key of how the tour ended in [`TOUR_TABLE`].
const TOUR_STATUS_KEY: &str = "status";
/// The table that holds what the connection list remembers.
const CONNECTIONS_TABLE: &str = "connections";
/// The key of the collapsed folders in [`CONNECTIONS_TABLE`].
const COLLAPSED_KEY: &str = "collapsed";

/// Whether the product tour was seen, and how it ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TourStatus {
    /// The tour was never finished or dismissed: the app still offers it.
    #[default]
    NotSeen,
    /// The user went through every step.
    Finished,
    /// The user ended the tour before its last step.
    Dismissed,
}

impl TourStatus {
    /// Whether the tour was finished or dismissed, so the app no longer offers it.
    pub fn is_seen(self) -> bool {
        self != Self::NotSeen
    }

    /// The value in the file, or `None` when nothing is written.
    fn as_str(self) -> Option<&'static str> {
        match self {
            Self::NotSeen => None,
            Self::Finished => Some("finished"),
            Self::Dismissed => Some("dismissed"),
        }
    }

    /// The status a value in the file stands for.
    fn parse(value: &str) -> Option<Self> {
        match value {
            "finished" => Some(Self::Finished),
            "dismissed" => Some(Self::Dismissed),
            _ => None,
        }
    }
}

/// What the app remembers between runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppState {
    recent_commands: Vec<String>,
    tour: TourStatus,
    collapsed_folders: BTreeSet<FolderPath>,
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
        Self {
            recent_commands,
            tour: TourStatus::NotSeen,
            collapsed_folders: BTreeSet::new(),
        }
    }

    /// This state, with the product tour remembered as `tour`.
    #[must_use]
    pub fn with_tour(mut self, tour: TourStatus) -> Self {
        self.tour = tour;
        self
    }

    /// This state, with `folders` remembered as the collapsed connection folders.
    #[must_use]
    pub fn with_collapsed_folders(mut self, folders: impl IntoIterator<Item = FolderPath>) -> Self {
        self.collapsed_folders = folders.into_iter().collect();
        self
    }

    /// The connection folders collapsed in the sidebar. They may name folders that no longer
    /// exist: the caller ignores those.
    pub fn collapsed_folders(&self) -> &BTreeSet<FolderPath> {
        &self.collapsed_folders
    }

    /// The names of the actions recently run from the command palette, most recent first, such
    /// as `workspace::ToggleSidebar`. They may name actions that no longer exist: the caller
    /// drops those.
    pub fn recent_commands(&self) -> &[String] {
        &self.recent_commands
    }

    /// Whether the product tour was finished or dismissed.
    pub fn tour(&self) -> TourStatus {
        self.tour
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
    /// `tour.status`, or the `tour` table, isn't what this build writes. The tour counts as not
    /// seen, so it is offered again.
    InvalidTour,
    /// `connections.collapsed`, or the `connections` table, isn't what this build writes. Every
    /// folder is shown expanded.
    InvalidCollapsedFolders,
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
            Self::InvalidTour => f.write_str("the state file's tour status is not one it writes"),
            Self::InvalidCollapsedFolders => {
                f.write_str("the state file's collapsed folders are not a list of folder paths")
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
    /// The version of the file when it was written by an older build and upgraded as it was
    /// read; the next write saves it in the current format.
    pub upgraded_from: Option<i64>,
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
            problems: vec![StateProblem::Unreadable { detail }],
            ..LoadedState::default()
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
    if version == 1 {
        upgrade_from_v1(&mut loaded);
        return loaded;
    }
    match tour_status(table.get(TOUR_TABLE)) {
        Some(tour) => loaded.state.tour = tour,
        None => loaded.problems.push(StateProblem::InvalidTour),
    }
    if version == 2 {
        // Version 2 had no collapsed folders: every folder is expanded. A table added by hand is
        // ignored, as version 2 ignored it.
        loaded.upgraded_from = Some(2);
        return loaded;
    }
    match collapsed_folders(table.get(CONNECTIONS_TABLE)) {
        Some(folders) => loaded.state.collapsed_folders = folders,
        None => loaded.problems.push(StateProblem::InvalidCollapsedFolders),
    }
    loaded
}

/// The folder paths in the `connections` table: none when it is missing, `None` when it or any
/// path in it is malformed.
fn collapsed_folders(connections: Option<&Value>) -> Option<BTreeSet<FolderPath>> {
    let Some(connections) = connections else {
        return Some(BTreeSet::new());
    };
    let Value::Table(connections) = connections else {
        return None;
    };
    match connections.get(COLLAPSED_KEY) {
        None => Some(BTreeSet::new()),
        Some(Value::Array(paths)) => paths
            .iter()
            .map(|path| {
                let names = path
                    .as_array()?
                    .iter()
                    .map(Value::as_str)
                    .collect::<Option<Vec<_>>>()?;
                FolderPath::from_names(names).ok()
            })
            .collect(),
        Some(_) => None,
    }
}

/// Upgrades what was read from a version 1 file: it had no tour, which counts as not seen, so
/// a user who updates is offered the tour once too. Anything else in the file is ignored, as
/// version 1 ignored it.
fn upgrade_from_v1(loaded: &mut LoadedState) {
    loaded.state.tour = TourStatus::NotSeen;
    loaded.upgraded_from = Some(1);
}

/// How the tour ended, from the `tour` table: not seen when it is missing, `None` when it is
/// malformed.
fn tour_status(tour: Option<&Value>) -> Option<TourStatus> {
    let Some(tour) = tour else {
        return Some(TourStatus::NotSeen);
    };
    let Value::Table(tour) = tour else {
        return None;
    };
    match tour.get(TOUR_STATUS_KEY) {
        None => Some(TourStatus::NotSeen),
        Some(Value::String(status)) => TourStatus::parse(status),
        Some(_) => None,
    }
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
    if let Some(status) = state.tour.as_str() {
        let _infallible = writeln!(
            text,
            "\n[{TOUR_TABLE}]\n{TOUR_STATUS_KEY} = {}",
            Value::from(status)
        );
    }
    if !state.collapsed_folders.is_empty() {
        let _infallible = writeln!(text, "\n[{CONNECTIONS_TABLE}]\n{COLLAPSED_KEY} = [");
        for folder in &state.collapsed_folders {
            let path = Value::Array(
                folder
                    .names()
                    .iter()
                    .map(|name| Value::from(name.as_str()))
                    .collect(),
            );
            let _infallible = writeln!(text, "    {path},");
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
            "# Sextant's state.\n#\n# Don't edit.\n\nversion = 3\n\n[palette]\nrecent = [\n    \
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
        assert_eq!(text, "version = 3\n\n[palette]\nrecent = []\n");
        assert_eq!(parse(&text), LoadedState::default());
    }

    #[test]
    fn a_missing_file_is_an_empty_state_without_problems() {
        let loaded = load(Ok(None));
        assert_eq!(loaded, LoadedState::default());
        assert!(loaded.can_save());
        // A file without a palette table, or without its list, remembers nothing either.
        assert_eq!(parse("version = 3\n"), LoadedState::default());
        assert_eq!(parse("version = 3\n[palette]\n"), LoadedState::default());
        assert_eq!(parse("version = 3\n[tour]\n"), LoadedState::default());
        assert_eq!(
            parse("version = 3\n[connections]\n"),
            LoadedState::default()
        );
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
        let loaded =
            parse("version = 4\n[palette]\nrecent = [\"a::B\"]\n[tour]\nstatus = \"finished\"\n");
        assert_eq!(loaded.state, AppState::default());
        assert_eq!(loaded.problems, [StateProblem::NewerVersion { found: 4 }]);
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
            "version = 3\nwindow = { width = 3 }\n[palette]\nrecent = [\"a::B\"]\nother = 1\n\
             [tour]\nstatus = \"dismissed\"\nstep = 4\n[connections]\nwidth = 2\n",
        );
        assert_eq!(loaded.problems, []);
        assert_eq!(names(&loaded), ["a::B"]);
        assert_eq!(loaded.state.tour(), TourStatus::Dismissed);
    }

    #[test]
    fn how_the_tour_ended_round_trips_through_the_file() {
        for tour in [TourStatus::Finished, TourStatus::Dismissed] {
            let state = AppState::with_recent_commands(["a::B"]).with_tour(tour);
            let text = to_toml(&state, "");
            assert!(text.contains("\n\n[tour]\nstatus = \""), "{text}");
            let loaded = parse(&text);
            assert_eq!(loaded.problems, []);
            assert_eq!(loaded.upgraded_from, None);
            assert_eq!(loaded.state, state);
            assert!(loaded.state.tour().is_seen());
        }
        // A tour not seen yet writes nothing, and reads back as not seen.
        let text = to_toml(&AppState::default(), "");
        assert!(!text.contains("[tour]"), "{text}");
        assert_eq!(parse(&text).state.tour(), TourStatus::NotSeen);
        assert!(!TourStatus::NotSeen.is_seen());
    }

    #[test]
    fn a_version_1_file_is_upgraded_with_the_tour_not_seen() {
        let loaded = parse("version = 1\n[palette]\nrecent = [\"a::B\", \"a::C\"]\n");
        assert_eq!(loaded.problems, []);
        assert_eq!(loaded.upgraded_from, Some(1));
        assert_eq!(names(&loaded), ["a::B", "a::C"]);
        assert_eq!(loaded.state.tour(), TourStatus::NotSeen);
        assert!(loaded.can_save());

        // Version 1 had no tour: a table added by hand is ignored, as version 1 ignored it.
        let loaded = parse("version = 1\n[tour]\nstatus = \"finished\"\n");
        assert_eq!(loaded.problems, []);
        assert_eq!(loaded.state.tour(), TourStatus::NotSeen);

        // Its malformed recent commands are still reported, and it is still upgraded.
        let loaded = parse("version = 1\n[palette]\nrecent = 3\n");
        assert_eq!(loaded.problems, [StateProblem::InvalidRecentCommands]);
        assert_eq!(loaded.upgraded_from, Some(1));

        // The next write saves the current version, which reads back without an upgrade.
        let upgraded = to_toml(
            &parse("version = 1\n[palette]\nrecent = [\"a::B\"]\n").state,
            "",
        );
        assert!(upgraded.starts_with("version = 3\n"), "{upgraded}");
        let reread = parse(&upgraded);
        assert_eq!(reread.upgraded_from, None);
        assert_eq!(names(&reread), ["a::B"]);
    }

    #[test]
    fn a_malformed_tour_is_offered_again_and_the_rest_is_kept() {
        for text in [
            "version = 3\ntour = \"finished\"\n[palette]\nrecent = [\"a::B\"]\n",
            "version = 3\n[palette]\nrecent = [\"a::B\"]\n[tour]\nstatus = true\n",
            "version = 3\n[palette]\nrecent = [\"a::B\"]\n[tour]\nstatus = \"skipped\"\n",
        ] {
            let loaded = parse(text);
            assert_eq!(loaded.problems, [StateProblem::InvalidTour], "{text:?}");
            assert_eq!(loaded.state.tour(), TourStatus::NotSeen, "{text:?}");
            assert_eq!(names(&loaded), ["a::B"], "{text:?}");
            assert!(loaded.can_save());
            assert!(!loaded.problems[0].to_string().is_empty());
        }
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

    fn folder(name: &str) -> FolderPath {
        FolderPath::new(name).unwrap()
    }

    #[test]
    fn collapsed_folders_round_trip_through_the_file() {
        let state = AppState::with_recent_commands(["a::B"]).with_collapsed_folders([
            folder("Zeta"),
            folder("Quotes \"and\" 'more'"),
            folder("数据库"),
        ]);
        let text = to_toml(&state, "");
        assert_eq!(
            text,
            "version = 3\n\n[palette]\nrecent = [\n    \"a::B\",\n]\n\n[connections]\n\
             collapsed = [\n    [\"\"\"Quotes \"and\" 'more'\"\"\"],\n    [\"Zeta\"],\n    [\"数据库\"],\n]\n"
        );
        let loaded = parse(&text);
        assert_eq!(loaded.problems, []);
        assert_eq!(loaded.state, state);
        let names: Vec<&str> = loaded
            .state
            .collapsed_folders()
            .iter()
            .map(FolderPath::name)
            .collect();
        assert_eq!(names, ["Quotes \"and\" 'more'", "Zeta", "数据库"]);
    }

    #[test]
    fn a_version_2_file_is_upgraded_with_every_folder_expanded() {
        let loaded = parse(
            "version = 2\n[palette]\nrecent = [\"a::B\"]\n[tour]\nstatus = \"finished\"\n\
             [connections]\ncollapsed = [[\"Shop\"]]\n",
        );
        assert_eq!(loaded.problems, []);
        assert_eq!(loaded.upgraded_from, Some(2));
        assert_eq!(names(&loaded), ["a::B"]);
        assert_eq!(loaded.state.tour(), TourStatus::Finished);
        assert!(loaded.state.collapsed_folders().is_empty());
        assert!(loaded.can_save());
    }

    #[test]
    fn malformed_collapsed_folders_are_forgotten_and_the_rest_is_kept() {
        for text in [
            "version = 3\nconnections = 1\n",
            "version = 3\n[connections]\ncollapsed = \"Shop\"\n",
            "version = 3\n[connections]\ncollapsed = [\"Shop\"]\n",
            "version = 3\n[connections]\ncollapsed = [[1]]\n",
            "version = 3\n[connections]\ncollapsed = [[\"\"]]\n",
            "version = 3\n[connections]\ncollapsed = [[\"a\", \"b\"]]\n",
        ] {
            let text = format!("{text}[palette]\nrecent = [\"a::B\"]\n");
            let loaded = parse(&text);
            assert_eq!(
                loaded.problems,
                [StateProblem::InvalidCollapsedFolders],
                "{text:?}"
            );
            assert!(loaded.state.collapsed_folders().is_empty(), "{text:?}");
            assert_eq!(names(&loaded), ["a::B"], "{text:?}");
            assert!(loaded.can_save());
            assert!(!loaded.problems[0].to_string().is_empty());
        }
    }

    proptest! {
        /// Whatever names, tour status and folders are remembered, the file gives them back.
        #[test]
        fn written_state_reads_back(
            names in proptest::collection::vec("\\PC{1,40}", 0..30),
            tour in prop_oneof![
                Just(TourStatus::NotSeen),
                Just(TourStatus::Finished),
                Just(TourStatus::Dismissed),
            ],
            folders in proptest::collection::vec("\\PC{1,20}", 0..5),
        ) {
            let folders: Vec<FolderPath> =
                folders.iter().filter_map(|name| FolderPath::new(name).ok()).collect();
            let state = AppState::with_recent_commands(names)
                .with_tour(tour)
                .with_collapsed_folders(folders);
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
