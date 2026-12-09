//! The model of the keyboard shortcuts view, kept apart from drawing so it can be tested on its
//! own: the rows, how search finds them, how a recorded keystroke is written, and which problems
//! a change would create.

use gpui_kit::{App, Keystroke, OperatingSystem, SharedString};
use sextant_store::keymap::{BindingChange, KeymapFile};

use super::{KeymapProblem, parse_keys, resolve};
use crate::commands::{self, CommandSpec};

/// The most keystrokes a recorded shortcut can have, such as `ctrl-k ctrl-s ctrl-t`.
pub const MAX_STROKES: usize = 3;

/// One command as the view lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutRow {
    name: &'static str,
    label: SharedString,
    keys: Vec<String>,
    defaults: &'static [&'static str],
    customized: bool,
}

impl ShortcutRow {
    /// The row of `command`, with the shortcuts in effect.
    pub fn new(command: &CommandSpec, cx: &App) -> Self {
        Self {
            name: command.name(),
            label: command.label(cx),
            keys: super::keys_of(command, cx),
            defaults: command.defaults(),
            customized: super::user_keys(cx, command.name()).is_some(),
        }
    }

    /// The action's name, such as `workspace::ToggleSidebar`.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The command's name in the interface.
    pub fn label(&self) -> &SharedString {
        &self.label
    }

    /// The shortcuts in effect, as written in the keymap file.
    pub fn keys(&self) -> &[String] {
        &self.keys
    }

    /// The command's default shortcuts.
    pub fn defaults(&self) -> &'static [&'static str] {
        self.defaults
    }

    /// Whether the keymap file sets this command's shortcuts, instead of its defaults.
    pub fn is_customized(&self) -> bool {
        self.customized
    }

    /// Whether `query` finds this row: every word of it starts a word of the command's name in
    /// the interface or of its action's name, or it is a key combination that one of the
    /// shortcuts starts with ([`keys_match`]). An empty query finds every row.
    pub fn matches(&self, query: &str, os: OperatingSystem) -> bool {
        crate::settings::matches(query, &[&self.label, self.name])
            || keys_match(query, &self.keys, os)
    }

    /// The change that removes every shortcut: an empty list, or back to the defaults when
    /// they are empty already.
    pub fn removal(&self) -> BindingChange {
        if self.defaults.is_empty() {
            BindingChange::Reset
        } else {
            BindingChange::Set(Vec::new())
        }
    }

    /// The change that gives the command `keys`: back to the defaults when `keys` are the
    /// defaults, so a later change of the defaults applies.
    pub fn change_to(&self, keys: Vec<String>, os: OperatingSystem) -> BindingChange {
        let parsed = |keys: &mut dyn Iterator<Item = &str>| -> Option<Vec<Vec<Keystroke>>> {
            keys.map(|keys| parse_keys(keys, os)).collect()
        };
        let wanted = parsed(&mut keys.iter().map(String::as_str));
        let defaults = parsed(&mut self.defaults.iter().copied());
        if wanted.is_some() && wanted == defaults {
            BindingChange::Reset
        } else {
            BindingChange::Set(keys)
        }
    }
}

/// Every registered command as a row, ordered by its name in the interface.
pub fn rows(cx: &App) -> Vec<ShortcutRow> {
    let mut rows: Vec<ShortcutRow> = commands::commands(cx)
        .iter()
        .map(|command| ShortcutRow::new(command, cx))
        .collect();
    rows.sort_by_cached_key(|row| (row.label.to_lowercase(), row.name));
    rows
}

/// Whether `query`, read as a key combination, is the start of one of `keys`. Modifiers and keys
/// may be joined with `-` or `+` and named as on any platform (`ctrl`, `control`, `alt`,
/// `option`, `cmd`, `command`, `super`, `secondary`), in any case: `Ctrl+K` finds both `ctrl-k`
/// and `ctrl-k ctrl-s`. A query that isn't a key combination finds nothing.
pub fn keys_match(query: &str, keys: &[String], os: OperatingSystem) -> bool {
    let Some(wanted) = query_keystrokes(query, os) else {
        return false;
    };
    keys.iter()
        .filter_map(|keys| parse_keys(keys, os))
        .any(|strokes| strokes.starts_with(&wanted))
}

/// The keystrokes `query` names, or `None` when it isn't a key combination.
fn query_keystrokes(query: &str, os: OperatingSystem) -> Option<Vec<Keystroke>> {
    let strokes: Vec<String> = query
        .split_whitespace()
        .map(|stroke| {
            let stroke = stroke.to_lowercase();
            // `+` joins like `-`, but stays a key at the end, as in `ctrl-+`.
            let (body, plus) = match stroke.strip_suffix("++").or(stroke.strip_suffix("-+")) {
                Some(body) => (body.to_owned(), true),
                None => (stroke, false),
            };
            let mut parts: Vec<&str> = body
                .split(['-', '+'])
                .map(|part| match part {
                    "control" => "ctrl",
                    "option" | "opt" => "alt",
                    "command" => "cmd",
                    other => other,
                })
                .collect();
            if plus {
                parts.push("+");
            }
            parts.join("-")
        })
        .collect();
    parse_keys(&strokes.join(" "), os)
}

/// `keystroke` written the way the keymap file takes it, with the platform's main modifier as
/// `secondary`, so the file works on macOS and elsewhere: `secondary-shift-b`.
pub fn keystroke_keys(keystroke: &Keystroke, os: OperatingSystem) -> String {
    let modifiers = keystroke.modifiers;
    let mac = os == OperatingSystem::Mac;
    let secondary = if mac {
        modifiers.platform
    } else {
        modifiers.control
    };
    let mut parts: Vec<&str> = Vec::new();
    if secondary {
        parts.push("secondary");
    }
    if mac && modifiers.control {
        parts.push("ctrl");
    }
    if modifiers.alt {
        parts.push("alt");
    }
    if modifiers.shift {
        parts.push("shift");
    }
    if !mac && modifiers.platform {
        parts.push("super");
    }
    if modifiers.function {
        parts.push("fn");
    }
    parts.push(&keystroke.key);
    parts.join("-")
}

/// The problems that making `change` to `action` would add to the keymap: conflicts with other
/// commands, or keys that don't work. Uses the same checks as the keymap file ([`resolve`]).
pub fn new_problems(
    commands: &[CommandSpec],
    user: Option<&KeymapFile>,
    action: &str,
    change: &BindingChange,
    os: OperatingSystem,
) -> Vec<KeymapProblem> {
    let before = resolve(commands, user, os);
    let proposed = user
        .cloned()
        .unwrap_or_default()
        .with_change(action, change);
    let after = resolve(commands, Some(&proposed), os);
    after
        .problems()
        .iter()
        .filter(|problem| !before.problems().contains(problem))
        .cloned()
        .collect()
}

/// The commands whose shortcuts clash with those of the action named `action`, according to
/// `problems`.
pub fn conflicting_with(action: &str, problems: &[KeymapProblem]) -> Vec<&'static str> {
    let mut others: Vec<&'static str> = problems
        .iter()
        .filter_map(|problem| match problem {
            KeymapProblem::Conflict { first, second, .. } if *first == action => Some(*second),
            KeymapProblem::Conflict { first, second, .. } if *second == action => Some(*first),
            _ => None,
        })
        .collect();
    others.dedup();
    others
}

/// How a recorded shortcut is used once it is saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordMode {
    /// It replaces every shortcut of the command.
    Replace,
    /// It is added to the command's shortcuts.
    Add,
}

/// A shortcut being recorded for a command: the keystrokes pressed so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    action: &'static str,
    mode: RecordMode,
    strokes: Vec<String>,
    /// A keystroke that was pressed but can't be part of a shortcut, as written.
    rejected: Option<String>,
}

impl Recording {
    /// Starts recording a shortcut for the action named `action`.
    pub fn new(action: &'static str, mode: RecordMode) -> Self {
        Self {
            action,
            mode,
            strokes: Vec::new(),
            rejected: None,
        }
    }

    /// The action the shortcut is for.
    pub fn action(&self) -> &'static str {
        self.action
    }

    /// Whether the shortcut replaces the command's shortcuts or is added to them.
    pub fn mode(&self) -> RecordMode {
        self.mode
    }

    /// The keystrokes recorded so far, as written in the keymap file.
    pub fn strokes(&self) -> &[String] {
        &self.strokes
    }

    /// The last keystroke that was pressed and can't be used, if any.
    pub fn rejected(&self) -> Option<&str> {
        self.rejected.as_deref()
    }

    /// The shortcut recorded so far, such as `secondary-k secondary-s`; `None` before the first
    /// keystroke.
    pub fn keys(&self) -> Option<String> {
        (!self.strokes.is_empty()).then(|| self.strokes.join(" "))
    }

    /// Adds `keystroke` to the shortcut. A key that can't be bound is rejected and keystrokes
    /// beyond [`MAX_STROKES`] are ignored; pressing a modifier alone does nothing. Returns
    /// whether the recording changed.
    pub fn push(&mut self, keystroke: &Keystroke, os: OperatingSystem) -> bool {
        if keystroke.is_modifier_key() || keystroke.key.is_empty() {
            return false;
        }
        if self.strokes.len() >= MAX_STROKES {
            return false;
        }
        let stroke = keystroke_keys(keystroke, os);
        if parse_keys(&stroke, os).is_none() {
            self.rejected = Some(stroke);
            return true;
        }
        self.rejected = None;
        self.strokes.push(stroke);
        true
    }

    /// The command's shortcuts once the recorded one is saved, given those in effect now.
    pub fn proposed(&self, current: &[String]) -> Vec<String> {
        let Some(keys) = self.keys() else {
            return current.to_vec();
        };
        match self.mode {
            RecordMode::Replace => vec![keys],
            RecordMode::Add => {
                let mut all = current.to_vec();
                if !all.contains(&keys) {
                    all.push(keys);
                }
                all
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Modifiers, TestAppContext, actions};
    use proptest::prelude::*;

    actions!(editor_test, [Alpha, Beta, Gamma]);

    fn label(_: &App) -> SharedString {
        "label".into()
    }

    fn specs() -> Vec<CommandSpec> {
        vec![
            CommandSpec::new(Alpha, label)
                .context("Workspace")
                .default_keys(&["ctrl-a", "ctrl-k ctrl-a"]),
            CommandSpec::new(Beta, label)
                .context("Workspace")
                .default_keys(&["ctrl-b"]),
            CommandSpec::new(Gamma, label),
        ]
    }

    fn keys(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|k| (*k).to_owned()).collect()
    }

    fn stroke(source: &str) -> Keystroke {
        Keystroke::parse_with_os(source, OperatingSystem::Linux).unwrap()
    }

    const LINUX: OperatingSystem = OperatingSystem::Linux;
    const MAC: OperatingSystem = OperatingSystem::Mac;

    #[test]
    fn key_queries_find_shortcuts_by_their_start() {
        let bound = keys(&["secondary-k secondary-s", "ctrl-shift-p", "f6"]);
        for query in [
            "ctrl-k",
            "Ctrl+K",
            "control+k ctrl+s",
            "secondary-k",
            "ctrl-shift-p",
            "Shift+Ctrl+P",
            "F6",
        ] {
            assert!(keys_match(query, &bound, LINUX), "{query}");
        }
        for query in [
            "ctrl-s",
            "ctrl-p",
            "ctrl-k ctrl-t",
            "shift",
            "sidebar",
            "",
            "f7",
        ] {
            assert!(!keys_match(query, &bound, LINUX), "{query}");
        }
        // On macOS, `secondary` is Command.
        assert!(keys_match("cmd-k", &bound, MAC));
        assert!(keys_match("command+k", &bound, MAC));
        assert!(!keys_match("ctrl-k", &bound, MAC));
        assert!(keys_match("option-x", &keys(&["alt-x"]), MAC));
        assert!(keys_match("ctrl-+", &keys(&["ctrl-+"]), LINUX));
        assert!(keys_match("ctrl++", &keys(&["ctrl-+"]), LINUX));
    }

    #[test]
    fn recorded_keystrokes_use_secondary_for_the_main_modifier() {
        assert_eq!(
            keystroke_keys(&stroke("ctrl-shift-b"), LINUX),
            "secondary-shift-b"
        );
        assert_eq!(keystroke_keys(&stroke("alt-f4"), LINUX), "alt-f4");
        assert_eq!(
            keystroke_keys(&stroke("super-ctrl-x"), LINUX),
            "secondary-super-x"
        );
        let mac = |source| Keystroke::parse_with_os(source, MAC).unwrap();
        assert_eq!(keystroke_keys(&mac("cmd-b"), MAC), "secondary-b");
        assert_eq!(
            keystroke_keys(&mac("cmd-ctrl-alt-shift-fn-b"), MAC),
            "secondary-ctrl-alt-shift-fn-b"
        );
        assert_eq!(keystroke_keys(&stroke("ctrl--"), LINUX), "secondary--");
    }

    #[test]
    fn recording_collects_keystrokes_and_rejects_unknown_keys() {
        let mut recording = Recording::new("a::B", RecordMode::Replace);
        assert_eq!(recording.action(), "a::B");
        assert_eq!(recording.mode(), RecordMode::Replace);
        assert_eq!(recording.keys(), None);
        assert_eq!(recording.proposed(&keys(&["x"])), keys(&["x"]));

        // A modifier alone isn't a keystroke yet.
        let shift = Keystroke {
            modifiers: Modifiers::shift(),
            key: "shift".into(),
            key_char: None,
        };
        assert!(!recording.push(&shift, LINUX));

        assert!(recording.push(&stroke("ctrl-k"), LINUX));
        assert!(recording.push(&stroke("capslock"), LINUX));
        assert_eq!(recording.rejected(), Some("capslock"));
        assert!(recording.push(&stroke("ctrl-s"), LINUX));
        assert_eq!(recording.rejected(), None);
        assert_eq!(recording.strokes(), ["secondary-k", "secondary-s"]);
        assert_eq!(recording.keys().as_deref(), Some("secondary-k secondary-s"));
        assert!(recording.push(&stroke("t"), LINUX));
        assert!(
            !recording.push(&stroke("u"), LINUX),
            "at most {MAX_STROKES}"
        );
        assert_eq!(recording.strokes().len(), MAX_STROKES);
        assert_eq!(
            recording.proposed(&keys(&["x"])),
            keys(&["secondary-k secondary-s t"])
        );

        let mut adding = Recording::new("a::B", RecordMode::Add);
        adding.push(&stroke("f2"), LINUX);
        assert_eq!(adding.proposed(&keys(&["x"])), keys(&["x", "f2"]));
        assert_eq!(adding.proposed(&keys(&["f2"])), keys(&["f2"]));
    }

    #[test]
    fn a_new_conflict_is_found_before_it_is_saved() {
        let commands = specs();
        let change = BindingChange::Set(keys(&["ctrl-a"]));
        let problems = new_problems(&commands, None, "editor_test::Beta", &change, LINUX);
        assert_eq!(
            problems,
            [KeymapProblem::Conflict {
                keys: "ctrl-a".into(),
                first: "editor_test::Alpha",
                second: "editor_test::Beta",
            }]
        );
        assert_eq!(
            conflicting_with("editor_test::Beta", &problems),
            ["editor_test::Alpha"]
        );
        assert_eq!(
            conflicting_with("editor_test::Alpha", &problems),
            ["editor_test::Beta"]
        );
        assert!(conflicting_with("editor_test::Gamma", &problems).is_empty());

        // A global command clashes with commands in any context; `secondary` is resolved first.
        let change = BindingChange::Set(keys(&["secondary-b"]));
        let problems = new_problems(&commands, None, "editor_test::Gamma", &change, LINUX);
        assert_eq!(
            conflicting_with("editor_test::Gamma", &problems),
            ["editor_test::Beta"]
        );

        // A free shortcut, or a conflict that already exists, adds nothing.
        let change = BindingChange::Set(keys(&["ctrl-z"]));
        assert!(new_problems(&commands, None, "editor_test::Beta", &change, LINUX).is_empty());
        let user = KeymapFile::parse("[bindings]\n\"editor_test::Beta\" = \"ctrl-a\"\n").unwrap();
        let change = BindingChange::Set(keys(&["ctrl-a", "ctrl-z"]));
        assert!(
            new_problems(&commands, Some(&user), "editor_test::Beta", &change, LINUX).is_empty()
        );

        // Resetting to the defaults removes the conflict, and adds nothing.
        assert!(
            new_problems(
                &commands,
                Some(&user),
                "editor_test::Beta",
                &BindingChange::Reset,
                LINUX
            )
            .is_empty()
        );
    }

    #[test]
    fn invalid_keys_are_a_new_problem() {
        let change = BindingChange::Set(keys(&["ctrl-banana"]));
        let problems = new_problems(&specs(), None, "editor_test::Gamma", &change, LINUX);
        assert_eq!(
            problems,
            [KeymapProblem::InvalidKeys {
                action: "editor_test::Gamma".into(),
                keys: "ctrl-banana".into(),
            }]
        );
    }

    #[gpui_kit::test]
    fn rows_show_the_shortcuts_in_effect_ordered_by_name(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            let all = rows(cx);
            assert_eq!(all.len(), commands::commands(cx).len());
            let labels: Vec<String> = all.iter().map(|row| row.label().to_lowercase()).collect();
            let mut sorted = labels.clone();
            sorted.sort();
            assert_eq!(labels, sorted);

            let sidebar = all
                .iter()
                .find(|row| row.name() == "workspace::ToggleSidebar")
                .unwrap();
            assert_eq!(sidebar.keys(), ["secondary-b"]);
            assert_eq!(sidebar.defaults(), ["secondary-b"]);
            assert!(!sidebar.is_customized());
            assert!(sidebar.matches("sidebar", LINUX));
            assert!(sidebar.matches("show hide", LINUX));
            assert!(sidebar.matches("togglesid", LINUX));
            assert!(sidebar.matches("ctrl+b", LINUX));
            assert!(!sidebar.matches("results", LINUX));

            super::super::change(
                "workspace::ToggleSidebar",
                BindingChange::Set(keys(&["f9"])),
                cx,
            );
            let all = rows(cx);
            let sidebar = all
                .iter()
                .find(|row| row.name() == "workspace::ToggleSidebar")
                .unwrap();
            assert_eq!(sidebar.keys(), ["f9"]);
            assert!(sidebar.is_customized());
            assert!(sidebar.matches("f9", LINUX));
            assert!(!sidebar.matches("ctrl-b", LINUX));
        });
    }

    #[gpui_kit::test]
    fn changes_back_to_the_defaults_are_resets(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            let command = commands::find(cx, "workspace::NextTab").unwrap();
            let row = ShortcutRow::new(command, cx);
            assert_eq!(
                row.change_to(keys(&["ctrl-tab", "ctrl-pagedown"]), LINUX),
                BindingChange::Reset
            );
            assert_eq!(
                row.change_to(keys(&["ctrl-tab"]), LINUX),
                BindingChange::Set(keys(&["ctrl-tab"]))
            );
            assert_eq!(row.removal(), BindingChange::Set(Vec::new()));

            let command = commands::find(cx, "workspace::NewConnection").unwrap();
            let row = ShortcutRow::new(command, cx);
            assert_eq!(row.removal(), BindingChange::Reset);
            assert_eq!(row.change_to(Vec::new(), LINUX), BindingChange::Reset);
        });
    }

    proptest! {
        /// Every recorded keystroke reads back as the same keystroke, on every platform.
        #[test]
        fn recorded_keystrokes_round_trip(
            control in any::<bool>(),
            alt in any::<bool>(),
            shift in any::<bool>(),
            platform in any::<bool>(),
            key in prop_oneof![
                "[a-z0-9]".prop_map(String::from),
                Just("f5".to_owned()),
                Just("enter".to_owned()),
                Just("-".to_owned()),
                Just("pagedown".to_owned()),
            ],
            mac in any::<bool>(),
        ) {
            let os = if mac { MAC } else { LINUX };
            let keystroke = Keystroke {
                modifiers: Modifiers { control, alt, shift, platform, function: false },
                key,
                key_char: None,
            };
            let written = keystroke_keys(&keystroke, os);
            let read = parse_keys(&written, os);
            prop_assert_eq!(read, Some(vec![keystroke]));
        }
    }
}
