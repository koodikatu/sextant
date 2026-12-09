//! The command palette: every command that applies where focus is, searchable by fuzzy match,
//! with its current shortcut.
//!
//! [`open`] captures the focused element, lists the registered commands that element can run,
//! and shows them in a dialog. Typing ranks them with [`fuzzy_match`]; commands run recently
//! rank higher, and lead the list before anything is typed. Running one closes the palette,
//! gives focus back, and dispatches the action from the element that had focus, exactly as its
//! shortcut would.
//!
//! The recently run commands are kept across restarts in the state file
//! ([`sextant_store::state`]): [`load_recent`] reads it off the UI thread at startup, and every
//! command run from the palette saves the list in the background. Only the actions' names are
//! stored. A file that is missing or can't be understood gives an empty list; the problem is
//! logged, never shown.

mod fuzzy;

use std::cell::Cell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex};
use gpui_kit::{
    Action, App, AppContext as _, Context, ElementId, Entity, FocusHandle, Focusable as _,
    FontWeight, Global, HighlightStyle, IntoElement, Keystroke, Render, Role, SharedString,
    StyledText, Task, TestSupportExt as _, Window, div, prelude::*,
};
use sextant_store::state::{self, AppState, LoadedState, RECENT_COMMANDS_LIMIT, STATE_FILE};

pub use fuzzy::{FuzzyMatch, FuzzyMatcher, FuzzyQuery, fuzzy_match};

use crate::commands;
use crate::theme::{ActiveTokens as _, scale};
use crate::workspace::OpenCommandPalette;

/// How many recently run commands the palette remembers.
pub const RECENT_LIMIT: usize = RECENT_COMMANDS_LIMIT;
/// The ranking bonus of the most recently run command. Each older one gets
/// [`RECENT_BONUS_STEP`] less, so recent use breaks near ties but never beats a much better
/// match.
const RECENT_BONUS: i32 = 24;
/// How much less bonus each older command gets.
const RECENT_BONUS_STEP: i32 = 2;

/// The commands run from the palette, most recent first, and the state file that keeps them
/// across restarts.
#[derive(Default)]
struct RecentCommands {
    names: Vec<&'static str>,
    /// The state file, once [`load_recent`] is called.
    file: Option<PathBuf>,
    /// Whether changes are saved to the file: once it has been read, unless a newer build wrote
    /// it.
    can_save: bool,
    /// The last write started. The next one waits for it, so the last list run always wins.
    writing: Option<Task<()>>,
}

impl Global for RecentCommands {}

/// The names of the commands run from the palette, most recent first.
pub fn recent(cx: &App) -> &[&'static str] {
    cx.try_global::<RecentCommands>()
        .map_or(&[], |recent| &recent.names)
}

/// Records that the command named `name` just ran, and saves the list in the background.
fn remember(name: &'static str, cx: &mut App) {
    let recent = &mut cx.default_global::<RecentCommands>().names;
    recent.retain(|other| *other != name);
    recent.insert(0, name);
    recent.truncate(RECENT_LIMIT);
    save_recent(cx);
}

/// Where the state file lives on this machine: [`STATE_FILE`] in the state directory. `None`
/// when the home directory is unknown.
pub fn default_state_path() -> Option<PathBuf> {
    sextant_store::fs::default_state_dir().map(|dir| dir.join(STATE_FILE))
}

/// Starts keeping the recently run commands in the state file at `path`: reads it off the UI
/// thread, restores the commands it names that still exist, and saves the list there from now
/// on. Call once, after [`crate::init`].
///
/// Commands run before the file is read stay first. The returned task finishes once the file
/// has been read.
pub fn load_recent(path: PathBuf, cx: &mut App) -> Task<()> {
    cx.default_global::<RecentCommands>().file = Some(path.clone());
    cx.spawn(async move |cx| {
        let loaded = cx
            .background_spawn(async move {
                state::load(sextant_store::fs::read_optional(&path).map_err(|err| err.to_string()))
            })
            .await;
        cx.update(|cx| restore(loaded, cx));
    })
}

/// Takes in the state read from the file: its commands that still exist follow the ones run
/// since startup.
fn restore(loaded: LoadedState, cx: &mut App) {
    for problem in &loaded.problems {
        tracing::warn!(%problem, "recently run commands not restored");
    }
    let stored = loaded.state.recent_commands();
    let restored: Vec<&'static str> = stored
        .iter()
        .filter_map(|name| commands::find(cx, name).map(commands::CommandSpec::name))
        .collect();
    if restored.len() < stored.len() {
        tracing::debug!(
            forgotten = stored.len() - restored.len(),
            "recently run commands that no longer exist were forgotten"
        );
    }
    let recent = cx.default_global::<RecentCommands>();
    let ran_meanwhile = !recent.names.is_empty();
    for name in restored {
        if recent.names.len() == RECENT_LIMIT {
            break;
        }
        if !recent.names.contains(&name) {
            recent.names.push(name);
        }
    }
    recent.can_save = loaded.can_save();
    tracing::debug!(count = recent.names.len(), "recently run commands restored");
    if ran_meanwhile {
        save_recent(cx);
    }
}

/// Writes the recently run commands to the state file in the background, once the writes before
/// have finished. Does nothing before the file has been read, or when it must be kept.
fn save_recent(cx: &mut App) {
    let header = crate::t!(cx, "state-file-header", app = sextant_core::APP_NAME).to_string();
    let recent = cx.default_global::<RecentCommands>();
    let Some(path) = recent.file.clone().filter(|_| recent.can_save) else {
        return;
    };
    let remembered = AppState::with_recent_commands(recent.names.iter().copied());
    let previous = recent.writing.take();
    let task = cx.spawn(async move |cx| {
        if let Some(previous) = previous {
            previous.await;
        }
        let written = cx
            .background_spawn(async move {
                let text = state::to_toml(&remembered, &header);
                sextant_store::fs::write_atomic(&path, text.as_bytes())
            })
            .await;
        match written {
            Ok(()) => tracing::debug!("recently run commands saved"),
            Err(err) => tracing::warn!(%err, "cannot save the recently run commands"),
        }
    });
    cx.global_mut::<RecentCommands>().writing = Some(task);
}

/// A command as the palette ranks it: its name and its label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    name: &'static str,
    label: SharedString,
}

impl Candidate {
    /// A command named `name`, shown as `label`.
    pub fn new(name: &'static str, label: impl Into<SharedString>) -> Self {
        Self {
            name,
            label: label.into(),
        }
    }
}

/// One row of the palette: which candidate, and the byte ranges of its label to highlight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ranked {
    index: usize,
    highlights: Vec<Range<usize>>,
}

impl Ranked {
    /// The candidate's index in the list given to [`rank`].
    pub fn index(&self) -> usize {
        self.index
    }

    /// The matched parts of the label.
    pub fn highlights(&self) -> &[Range<usize>] {
        &self.highlights
    }
}

/// Orders the candidates that match `query`, best first.
///
/// With an empty query: the `recent` ones first, most recent first, then the rest by label.
/// Otherwise: by match score, plus a bonus for recent use, then by label.
pub fn rank(candidates: &[Candidate], query: &str, recent: &[&str]) -> Vec<Ranked> {
    let recency = |name: &str| recent.iter().position(|other| *other == name);
    let mut ranked: Vec<(i32, Ranked)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, candidate)| {
            let found = fuzzy_match(query, &candidate.label)?;
            let bonus = recency(candidate.name).map_or(0, |position| {
                let position = i32::try_from(position).unwrap_or(i32::MAX);
                RECENT_BONUS
                    .saturating_sub(position.saturating_mul(RECENT_BONUS_STEP))
                    .max(0)
            });
            // Before anything is typed, every recent command leads, even one too old to get a
            // bonus.
            let score = if query.trim().is_empty() {
                recency(candidate.name).map_or(0, |position| {
                    i32::try_from(RECENT_LIMIT.saturating_sub(position)).unwrap_or(0)
                })
            } else {
                found.score() + bonus
            };
            Some((
                score,
                Ranked {
                    index,
                    highlights: found.ranges().to_vec(),
                },
            ))
        })
        .collect();
    ranked.sort_by(|(score_a, a), (score_b, b)| {
        score_b.cmp(score_a).then_with(|| {
            let label_a = candidates[a.index].label.to_lowercase();
            let label_b = candidates[b.index].label.to_lowercase();
            label_a.cmp(&label_b)
        })
    });
    ranked.into_iter().map(|(_, ranked)| ranked).collect()
}

/// The palette's state while it is open: the commands available where focus was, the query
/// and the ranked rows.
pub struct CommandPalette {
    state: Entity<CommandState>,
    /// The element that had focus when the palette opened: commands run from here.
    target: FocusHandle,
    /// The commands available where focus was.
    candidates: Vec<Candidate>,
    /// The action of each candidate.
    actions: Vec<Rc<dyn Action>>,
    rows: Vec<Ranked>,
    query: SharedString,
}

impl CommandPalette {
    fn new(
        target: FocusHandle,
        commands: Vec<(Candidate, Rc<dyn Action>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (candidates, actions): (Vec<_>, Vec<_>) = commands.into_iter().unzip();
        let rows = rank(&candidates, "", recent(cx));
        Self {
            state: cx.new(|cx| CommandState::new(window, cx)),
            target,
            candidates,
            actions,
            rows,
            query: SharedString::default(),
        }
    }

    /// The query typed so far.
    pub fn query(&self) -> &SharedString {
        &self.query
    }

    /// The labels of the commands shown, in order.
    pub fn labels(&self) -> Vec<SharedString> {
        self.rows
            .iter()
            .map(|row| self.candidates[row.index].label.clone())
            .collect()
    }

    /// The names of the actions of the commands shown, in order.
    pub fn names(&self) -> Vec<&'static str> {
        self.rows
            .iter()
            .map(|row| self.candidates[row.index].name)
            .collect()
    }

    fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.query = SharedString::from(query.to_owned());
        self.rows = rank(&self.candidates, query, recent(cx));
        cx.notify();
    }

    /// Runs the command in row `row`: closes the palette, which gives focus back, and
    /// dispatches the action from the element that had focus.
    fn run(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.rows.get(row).map(Ranked::index) else {
            return;
        };
        let name = self.candidates[index].name;
        let action = self.actions[index].clone();
        remember(name, cx);
        tracing::debug!(command = name, "running command from the palette");
        window.close_dialog(cx);
        self.target.dispatch_action(action.as_ref(), window, cx);
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.rows.iter().map(|row| {
            let label = self.candidates[row.index].label.clone();
            let highlights = row.highlights.clone();
            let action = self.actions[row.index].clone();
            let target = self.target.clone();
            CommandItem::new()
                .label(label.clone())
                .child(move |window, cx| {
                    palette_row(&label, &highlights, action.as_ref(), &target, window, cx)
                })
        });
        let on_query = cx.entity().downgrade();
        let on_confirm = on_query.clone();
        div().id("command-palette").child(
            Command::new(&self.state)
                .large()
                .bordered(false)
                .filterable(false)
                .max_h(scale::SIZE_PALETTE_LIST)
                .placeholder(crate::t!(cx, "palette-placeholder"))
                .aria_label(crate::t!(cx, "palette-label"))
                .items(items)
                .empty(|_, _, cx| {
                    let message = crate::t!(cx, "palette-no-match");
                    div()
                        .id("palette-no-match")
                        .role(Role::Status)
                        .aria_label(message.clone())
                        .test_support()
                        .p(scale::SPACE_MD)
                        .text_color(cx.tokens().text_muted)
                        .child(message)
                })
                .on_query(move |query, _, cx| {
                    on_query
                        .update(cx, |palette, cx| palette.set_query(query, cx))
                        .ok();
                })
                .on_confirm(move |index, window, cx| {
                    on_confirm
                        .update(cx, |palette, cx| palette.run(index.row, window, cx))
                        .ok();
                }),
        )
    }
}

/// A row's content: the label with its matched characters emphasized, and the shortcut that
/// runs the action where focus was.
fn palette_row(
    label: &SharedString,
    highlights: &[Range<usize>],
    action: &dyn Action,
    target: &FocusHandle,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let emphasis = HighlightStyle {
        color: Some(tokens.accent.into()),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..HighlightStyle::default()
    };
    let text = StyledText::new(label.clone())
        .with_highlights(highlights.iter().map(|range| (range.clone(), emphasis)));
    let shortcut = window
        .highest_precedence_binding_for_action_in(action, target)
        .map(|binding| {
            let strokes: Vec<Keystroke> = binding
                .keystrokes()
                .iter()
                .map(|stroke| Keystroke {
                    modifiers: *stroke.modifiers(),
                    key: stroke.key().into(),
                    key_char: None,
                })
                .collect();
            let spoken = strokes
                .iter()
                .map(Kbd::format)
                .collect::<Vec<_>>()
                .join(" ");
            h_flex()
                .id(ElementId::Name(
                    format!("palette-shortcut-{}", action.name()).into(),
                ))
                .role(Role::Group)
                .aria_label(spoken)
                .test_support()
                .flex_none()
                .gap(scale::SPACE_XS)
                .children(strokes.into_iter().map(Kbd::new))
        });
    h_flex()
        .flex_1()
        .gap(scale::SPACE_SM)
        .justify_between()
        .child(div().flex_1().truncate().child(text))
        .children(shortcut)
}

/// Opens the command palette over `window`, listing the commands the focused element can run,
/// and returns it. Does nothing when nothing has focus.
pub fn open(window: &mut Window, cx: &mut App) -> Option<Entity<CommandPalette>> {
    let target = window.focused(cx)?;
    let available: Vec<(Candidate, Rc<dyn Action>)> = commands::commands(cx)
        .iter()
        .filter(|command| !command.action().partial_eq(&OpenCommandPalette))
        .filter(|command| window.is_action_available_in(command.action(), &target, cx))
        .map(|command| {
            let action: Rc<dyn Action> = Rc::from(command.action().boxed_clone());
            (Candidate::new(command.name(), command.label(cx)), action)
        })
        .collect();
    let palette = cx.new(|cx| CommandPalette::new(target, available, window, cx));
    let focus_query = Cell::new(true);
    let shown = palette.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_query.replace(false) {
            let query = shown.read(cx).state.focus_handle(cx);
            query.focus(window, cx);
        }
        dialog
            .w(scale::SIZE_PALETTE_WIDTH)
            .close_button(false)
            .child(shown.clone())
    });
    Some(palette)
}

#[cfg(test)]
mod tests;
