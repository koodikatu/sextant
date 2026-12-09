//! The keyboard shortcuts view: every command with its shortcuts, searchable by name and by key,
//! opened as a tab.
//!
//! Typing in the search field narrows the list; Enter moves to the list. In the list, the arrows
//! select a command; Enter records a new shortcut that replaces its shortcuts, Shift+Enter one
//! that is added to them, Delete removes them all, and the main modifier with Backspace gives
//! back the defaults. While a shortcut is being recorded, every key goes to the recording: the
//! keystrokes pressed (up to [`MAX_STROKES`](super::editor::MAX_STROKES)) form the shortcut,
//! Enter saves it and Escape cancels. A clash with another command is shown as soon as it is
//! pressed, before anything is saved. Changes are saved in the keymap file at once
//! ([`super::change`]).

use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Action, App, AppContext as _, Context, ElementId, Entity, FocusHandle, Focusable, IntoElement,
    Keystroke, Render, Role, ScrollHandle, SharedString, Subscription, TestSupportExt as _, Window,
    actions, div, prelude::*,
};
use sextant_store::keymap::{BindingChange, KEYMAP_FILE};

use super::editor::{self, RecordMode, Recording, ShortcutRow};
use super::{KeymapProblem, KeymapState, OpenKeymapFile, parse_keys};
use crate::commands::{self, CommandSpec};
use crate::t;
use crate::theme::{ActiveTokens as _, scale};
use crate::workspace::TabItem;

/// The key context of the list of commands. Its bindings apply while the list has focus.
pub const KEY_CONTEXT: &str = "ShortcutList";

actions!(
    shortcuts,
    [
        /// Select the next command in the keyboard shortcuts view.
        SelectNextShortcut,
        /// Select the previous command in the keyboard shortcuts view; from the first, move to
        /// the search field.
        SelectPreviousShortcut,
        /// Record a new shortcut for the selected command, replacing its shortcuts.
        ChangeShortcut,
        /// Record a shortcut and add it to those of the selected command.
        AddShortcut,
        /// Remove every shortcut of the selected command.
        RemoveShortcuts,
        /// Give the selected command its default shortcuts back.
        ResetShortcuts,
        /// Move focus to the search field of the keyboard shortcuts view.
        FocusShortcutSearch,
    ]
);

/// Registers the view's commands. Called by [`super::init`].
pub(super) fn init(cx: &mut App) {
    let command = |spec: CommandSpec| spec.context(KEY_CONTEXT);
    commands::register(
        cx,
        [
            command(CommandSpec::new(SelectNextShortcut, |cx| {
                t!(cx, "command-select-next-shortcut")
            }))
            .default_keys(&["down"]),
            command(CommandSpec::new(SelectPreviousShortcut, |cx| {
                t!(cx, "command-select-previous-shortcut")
            }))
            .default_keys(&["up"]),
            command(CommandSpec::new(ChangeShortcut, |cx| {
                t!(cx, "command-change-shortcut")
            }))
            .default_keys(&["enter"]),
            command(CommandSpec::new(AddShortcut, |cx| {
                t!(cx, "command-add-shortcut")
            }))
            .default_keys(&["shift-enter"]),
            command(CommandSpec::new(RemoveShortcuts, |cx| {
                t!(cx, "command-remove-shortcuts")
            }))
            .default_keys(&["delete", "backspace"]),
            command(CommandSpec::new(ResetShortcuts, |cx| {
                t!(cx, "command-reset-shortcuts")
            }))
            .default_keys(&["secondary-backspace"]),
            command(CommandSpec::new(FocusShortcutSearch, |cx| {
                t!(cx, "command-focus-shortcut-search")
            }))
            .default_keys(&["secondary-f"]),
        ],
    );
}

/// The keyboard shortcuts view's state: the query, the selected command and the shortcut being
/// recorded.
pub struct ShortcutsView {
    search: Entity<InputState>,
    query: SharedString,
    list_focus: FocusHandle,
    scroll: ScrollHandle,
    /// The selected command. When it isn't shown, the first command shown is selected.
    selected: Option<&'static str>,
    recording: Option<Recording>,
    /// What saving the recorded shortcut would add to the keymap's problems.
    recording_problems: Vec<KeymapProblem>,
    _subscriptions: Vec<Subscription>,
}

impl ShortcutsView {
    /// A view of every command, with an empty search and the first command selected.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!(cx, "shortcuts-search-placeholder"))
                .clean_on_escape()
        });
        let list_focus = cx.focus_handle();
        // Every key goes to the recording, before any binding sees it: Enter and Escape finish
        // it, the rest form the shortcut.
        let this_window = window.window_handle();
        let view = cx.weak_entity();
        let recording_keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != this_window {
                return;
            }
            let consumed = view
                .update(cx, |this, cx| this.record_keystroke(&event.keystroke, cx))
                .unwrap_or(false);
            if consumed {
                cx.stop_propagation();
            }
        });
        let subscriptions = vec![
            recording_keys,
            cx.subscribe_in(
                &search,
                window,
                |this, search, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.query = search.read(cx).value();
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => this.focus_list(window, cx),
                    _ => {}
                },
            ),
            // Leaving the list, by click or shortcut, cancels a recording.
            cx.on_blur(&list_focus, window, |this, window, cx| {
                // A button of the row takes focus when pressed, then gives it back to start
                // recording: only a list that stays without focus ends it.
                if !this.list_focus.is_focused(window) {
                    this.cancel_recording(cx)
                }
            }),
            cx.observe_global_in::<KeymapState>(window, |this, _, cx| this.keymap_changed(cx)),
        ];
        Self {
            search,
            query: SharedString::default(),
            list_focus,
            scroll: ScrollHandle::new(),
            selected: None,
            recording: None,
            recording_problems: Vec::new(),
            _subscriptions: subscriptions,
        }
    }

    /// The search field.
    pub fn search(&self) -> &Entity<InputState> {
        &self.search
    }

    /// The search field's text.
    pub fn query(&self) -> &SharedString {
        &self.query
    }

    /// The list's focus handle: the list has focus while a command is being worked on.
    pub fn list_focus(&self) -> &FocusHandle {
        &self.list_focus
    }

    /// The commands shown for the query, ordered by name.
    pub fn visible(&self, cx: &App) -> Vec<ShortcutRow> {
        let os = cx.platform_info().os;
        editor::rows(cx)
            .into_iter()
            .filter(|row| row.matches(&self.query, os))
            .collect()
    }

    /// The selected command's action name, if any command is shown.
    pub fn selected(&self, cx: &App) -> Option<&'static str> {
        let visible = self.visible(cx);
        selected_index(self.selected, &visible).map(|index| visible[index].name())
    }

    /// The shortcut being recorded, if any.
    pub fn recording(&self) -> Option<&Recording> {
        self.recording.as_ref()
    }

    /// What saving the shortcut being recorded would add to the keymap's problems: clashes with
    /// other commands.
    pub fn recording_problems(&self) -> &[KeymapProblem] {
        &self.recording_problems
    }

    /// Selects the command whose action is named `name`. A recording for another command is
    /// cancelled.
    pub fn select(&mut self, name: &'static str, cx: &mut Context<Self>) {
        if self
            .recording
            .as_ref()
            .is_some_and(|recording| recording.action() != name)
        {
            self.cancel_recording(cx);
        }
        self.selected = Some(name);
        let visible = self.visible(cx);
        if let Some(index) = selected_index(self.selected, &visible) {
            self.scroll.scroll_to_item(index);
        }
        cx.notify();
    }

    /// Selects the next command shown, staying on the last.
    pub fn select_next(&mut self, cx: &mut Context<Self>) {
        let visible = self.visible(cx);
        if let Some(index) = selected_index(self.selected, &visible) {
            let next = (index + 1).min(visible.len() - 1);
            self.select(visible[next].name(), cx);
        }
    }

    /// Selects the previous command shown; from the first, moves focus to the search field.
    pub fn select_previous(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let visible = self.visible(cx);
        match selected_index(self.selected, &visible) {
            Some(index) if index > 0 => self.select(visible[index - 1].name(), cx),
            _ => self.focus_search(window, cx),
        }
    }

    /// Moves focus to the list, keeping the selection.
    pub fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list_focus.focus(window, cx);
        cx.notify();
    }

    /// Moves focus to the search field.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_recording(cx);
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
        cx.notify();
    }

    /// Starts recording a shortcut for the selected command. Focus moves to the list, which
    /// receives the keystrokes.
    pub fn start_recording(
        &mut self,
        mode: RecordMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(action) = self.selected(cx) else {
            return;
        };
        self.selected = Some(action);
        self.focus_list(window, cx);
        self.recording = Some(Recording::new(action, mode));
        self.recording_problems.clear();
        cx.notify();
    }

    /// Stops recording without saving anything.
    pub fn cancel_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording.take().is_some() {
            self.recording_problems.clear();
            cx.notify();
        }
    }

    /// Takes in a keystroke while recording: Escape cancels, Enter saves, anything else is
    /// added to the shortcut. Returns whether the keystroke was used, which is always the case
    /// while recording.
    fn record_keystroke(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(recording) = self.recording.as_mut() else {
            return false;
        };
        let plain = !keystroke.modifiers.modified();
        match keystroke.key.as_str() {
            "escape" if plain => self.cancel_recording(cx),
            "enter" if plain => self.finish_recording(cx),
            _ => {
                if recording.push(keystroke, cx.platform_info().os) {
                    self.recording_problems = self.proposed_problems(cx);
                    cx.notify();
                }
            }
        }
        true
    }

    /// Saves the recorded shortcut, if a key was pressed, and stops recording.
    pub fn finish_recording(&mut self, cx: &mut Context<Self>) {
        let Some(change) = self.recorded_change(cx) else {
            return;
        };
        if let Some(recording) = self.recording.take() {
            super::change(recording.action(), change, cx);
        }
        self.recording_problems.clear();
        cx.notify();
    }

    /// The change that saving the recording would make, once a key was pressed.
    fn recorded_change(&self, cx: &App) -> Option<BindingChange> {
        let recording = self.recording.as_ref()?;
        recording.keys()?;
        let command = commands::find(cx, recording.action())?;
        let row = ShortcutRow::new(command, cx);
        let keys = recording.proposed(row.keys());
        Some(row.change_to(keys, cx.platform_info().os))
    }

    /// The problems that saving the recording would add.
    fn proposed_problems(&self, cx: &App) -> Vec<KeymapProblem> {
        match (&self.recording, self.recorded_change(cx)) {
            (Some(recording), Some(change)) => editor::new_problems(
                commands::commands(cx),
                super::user_file(cx),
                recording.action(),
                &change,
                cx.platform_info().os,
            ),
            _ => Vec::new(),
        }
    }

    /// Removes every shortcut of the selected command.
    pub fn remove_selected(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row(cx) else {
            return;
        };
        if !row.keys().is_empty() {
            super::change(row.name(), row.removal(), cx);
        }
    }

    /// Gives the selected command its default shortcuts back.
    pub fn reset_selected(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row(cx) else {
            return;
        };
        if row.is_customized() {
            super::change(row.name(), BindingChange::Reset, cx);
        }
    }

    fn selected_row(&self, cx: &App) -> Option<ShortcutRow> {
        let visible = self.visible(cx);
        selected_index(self.selected, &visible).map(|index| visible[index].clone())
    }

    /// Shows a keymap that changed, and checks the recording against it again.
    fn keymap_changed(&mut self, cx: &mut Context<Self>) {
        if self.recording.is_some() {
            self.recording_problems = self.proposed_problems(cx);
        }
        cx.notify();
    }
}

/// The index in `visible` of the command named `selected`, or of the first command when it
/// isn't shown. `None` when nothing is shown.
fn selected_index(selected: Option<&str>, visible: &[ShortcutRow]) -> Option<usize> {
    if visible.is_empty() {
        return None;
    }
    let found = selected.and_then(|name| visible.iter().position(|row| row.name() == name));
    Some(found.unwrap_or(0))
}

/// The element id of a part of the row of the action `name`, such as
/// `shortcut-keys-workspace::CloseTab`.
fn part_id(part: &str, name: &str) -> ElementId {
    ElementId::Name(format!("shortcut-{part}-{name}").into())
}

impl Focusable for ShortcutsView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.read(cx).focus_handle(cx)
    }
}

impl TabItem for ShortcutsView {
    fn tab_title(&self, cx: &App) -> SharedString {
        t!(cx, "shortcuts-title")
    }
}

impl Render for ShortcutsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let visible = self.visible(cx);
        let selected = selected_index(self.selected, &visible);
        let problems: Vec<SharedString> = super::problems(cx)
            .iter()
            .map(|problem| problem.message(cx))
            .collect();

        let header = h_flex()
            .flex_none()
            .gap(scale::SPACE_SM)
            .justify_between()
            .child(
                div()
                    .text_color(tokens.text_primary)
                    .child(t!(cx, "shortcuts-title")),
            )
            .child(
                Button::new("shortcuts-open-file")
                    .label(t!(cx, "shortcuts-open-file", file = KEYMAP_FILE))
                    .small()
                    .ghost()
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenKeymapFile), cx)),
            );

        let rows: Vec<_> = visible
            .iter()
            .enumerate()
            .map(|(index, row)| {
                self.render_row(row, Some(index) == selected, cx)
                    .into_any_element()
            })
            .collect();
        let list = v_flex()
            .id("shortcuts-list")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.list_focus)
            .role(Role::List)
            .aria_label(t!(cx, "shortcuts-title"))
            .test_support()
            .on_action(cx.listener(|this, _: &SelectNextShortcut, _, cx| this.select_next(cx)))
            .on_action(cx.listener(|this, _: &SelectPreviousShortcut, window, cx| {
                this.select_previous(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ChangeShortcut, window, cx| {
                this.start_recording(RecordMode::Replace, window, cx)
            }))
            .on_action(cx.listener(|this, _: &AddShortcut, window, cx| {
                this.start_recording(RecordMode::Add, window, cx)
            }))
            .on_action(cx.listener(|this, _: &RemoveShortcuts, _, cx| this.remove_selected(cx)))
            .on_action(cx.listener(|this, _: &ResetShortcuts, _, cx| this.reset_selected(cx)))
            .on_action(cx.listener(|this, _: &FocusShortcutSearch, window, cx| {
                this.focus_search(window, cx)
            }))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .gap(scale::SPACE_XXS)
            .children(rows)
            .when(visible.is_empty(), |list| {
                let message = t!(cx, "shortcuts-no-match", query = self.query.to_string());
                list.child(
                    div()
                        .id("shortcuts-no-match")
                        .role(Role::Status)
                        .aria_label(message.clone())
                        .test_support()
                        .p(scale::SPACE_MD)
                        .text_color(tokens.text_muted)
                        .child(message),
                )
            });

        v_flex()
            .id("shortcuts-view")
            .size_full()
            .gap(scale::SPACE_MD)
            .p(scale::SPACE_LG)
            .child(header)
            .child(
                Input::new(&self.search)
                    .cleanable(true)
                    .aria_label(t!(cx, "shortcuts-search-label")),
            )
            .when(!problems.is_empty(), |view| {
                let message: SharedString = problems
                    .iter()
                    .map(SharedString::as_ref)
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into();
                view.child(
                    div()
                        .id("shortcuts-problems-banner")
                        .role(Role::Group)
                        .aria_label(message.clone())
                        .test_support()
                        .child(
                            Alert::warning("shortcuts-problems-alert", message).title(t!(
                                cx,
                                "keymap-problems-title",
                                file = KEYMAP_FILE
                            )),
                        ),
                )
            })
            .child(list)
            .child(self.render_hints(window, cx))
    }
}

impl ShortcutsView {
    fn render_row(
        &self,
        row: &ShortcutRow,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = *cx.tokens();
        let name = row.name();
        let recording = self
            .recording
            .as_ref()
            .filter(|recording| recording.action() == name);
        let conflicts: Vec<SharedString> = editor::conflicting_with(name, super::problems(cx))
            .into_iter()
            .map(|other| {
                let label = commands::find(cx, other)
                    .map(|command| command.label(cx))
                    .unwrap_or_else(|| other.into());
                t!(cx, "shortcuts-conflict", other = label.to_string())
            })
            .collect();

        let details = v_flex()
            .flex_1()
            .min_w_0()
            .gap(scale::SPACE_XXS)
            .child(
                div()
                    .text_color(tokens.text_primary)
                    .child(row.label().clone()),
            )
            .child(
                h_flex()
                    .gap(scale::SPACE_SM)
                    .text_sm()
                    .text_color(tokens.text_muted)
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(name),
                    )
                    .when(row.is_customized(), |line| {
                        line.child(
                            div()
                                .id(part_id("customized", name))
                                .aria_label(t!(cx, "shortcuts-customized"))
                                .test_support()
                                .text_color(tokens.accent)
                                .child(t!(cx, "shortcuts-customized")),
                        )
                    }),
            )
            .children(conflicts.into_iter().map(|message| {
                div()
                    .id(part_id("conflict", name))
                    .role(Role::Status)
                    .aria_label(message.clone())
                    .test_support()
                    .text_sm()
                    .text_color(tokens.status_warning)
                    .child(message)
            }));

        let shortcuts = match recording {
            Some(recording) => self.render_recording(recording, cx).into_any_element(),
            None => render_keys(name, row.keys(), cx).into_any_element(),
        };

        let actions = (selected && recording.is_none()).then(|| {
            let button = |id: &str, label: SharedString| {
                Button::new(part_id(id, name)).label(label).small().ghost()
            };
            h_flex()
                .flex_none()
                .gap(scale::SPACE_XXS)
                .child(
                    button("change", t!(cx, "shortcuts-change")).on_click(cx.listener(
                        |this, _, window, cx| this.start_recording(RecordMode::Replace, window, cx),
                    )),
                )
                .child(button("add", t!(cx, "shortcuts-add")).on_click(cx.listener(
                    |this, _, window, cx| this.start_recording(RecordMode::Add, window, cx),
                )))
                .child(
                    button("remove", t!(cx, "shortcuts-remove"))
                        .disabled(row.keys().is_empty())
                        .on_click(cx.listener(|this, _, _, cx| this.remove_selected(cx))),
                )
                .child(
                    button("reset", t!(cx, "shortcuts-reset"))
                        .disabled(!row.is_customized())
                        .on_click(cx.listener(|this, _, _, cx| this.reset_selected(cx))),
                )
        });

        h_flex()
            .id(part_id("row", name))
            .role(Role::ListItem)
            .aria_label(row.label().clone())
            .aria_selected(selected)
            .test_support()
            .gap(scale::SPACE_LG)
            .items_center()
            .px(scale::SPACE_MD)
            .py(scale::SPACE_SM)
            .rounded(scale::RADIUS_MD)
            .when(selected, |row| row.bg(tokens.state_selected))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select(name, cx);
                this.focus_list(window, cx);
            }))
            .child(details)
            .child(shortcuts)
            .children(actions)
    }

    /// The shortcut being recorded, what to press, and what saving it would clash with.
    fn render_recording(&self, recording: &Recording, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let os = cx.platform_info().os;
        let pressed = recording.keys().unwrap_or_default();
        let strokes = parse_keys(&pressed, os).unwrap_or_default();
        let spoken = spoken_keys(&strokes);
        let prompt = match recording.mode() {
            RecordMode::Replace => t!(cx, "shortcuts-recording"),
            RecordMode::Add => t!(cx, "shortcuts-recording-add"),
        };
        let mut warnings: Vec<SharedString> = self
            .recording_problems
            .iter()
            .map(|problem| problem.message(cx))
            .collect();
        if let Some(rejected) = recording.rejected() {
            warnings.push(t!(cx, "shortcuts-rejected-key", keys = rejected));
        }
        let label: SharedString = if spoken.is_empty() {
            prompt.clone()
        } else {
            format!("{prompt} {spoken}").into()
        };
        v_flex()
            .id("shortcut-recording")
            .role(Role::Group)
            .aria_label(label)
            .test_support()
            .flex_none()
            .max_w(scale::SIZE_PALETTE_WIDTH)
            .gap(scale::SPACE_XS)
            .p(scale::SPACE_SM)
            .rounded(scale::RADIUS_SM)
            .border(scale::SIZE_BORDER)
            .border_color(tokens.border_focus)
            .child(
                h_flex()
                    .gap(scale::SPACE_XS)
                    .min_h(scale::SIZE_CONTROL)
                    .children(strokes.into_iter().map(Kbd::new))
                    .when(pressed.is_empty(), |line| {
                        line.text_color(tokens.text_muted).child(prompt)
                    }),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(tokens.text_muted)
                    .child(t!(cx, "shortcuts-recording-hint")),
            )
            .when(!warnings.is_empty(), |recorder| {
                let message: SharedString = warnings
                    .iter()
                    .map(SharedString::as_ref)
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into();
                recorder.child(
                    div()
                        .id("shortcut-recording-problems")
                        .role(Role::Alert)
                        .aria_label(message.clone())
                        .test_support()
                        .text_sm()
                        .text_color(tokens.status_warning)
                        .children(warnings.into_iter().map(|line| div().child(line))),
                )
            })
    }

    /// The keys that work in the list, with what they do.
    fn render_hints(&self, window: &Window, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let hint = |action: &dyn Action, label: SharedString| {
            h_flex()
                .gap(scale::SPACE_XS)
                .children(Kbd::binding_for_action(action, Some(KEY_CONTEXT), window))
                .child(label)
        };
        h_flex()
            .id("shortcuts-hints")
            .flex_none()
            .flex_wrap()
            .gap(scale::SPACE_MD)
            .text_sm()
            .text_color(tokens.text_muted)
            .child(hint(&ChangeShortcut, t!(cx, "shortcuts-change")))
            .child(hint(&AddShortcut, t!(cx, "shortcuts-add")))
            .child(hint(&RemoveShortcuts, t!(cx, "shortcuts-remove")))
            .child(hint(&ResetShortcuts, t!(cx, "shortcuts-reset")))
    }
}

/// The shortcuts `keys` of the action `name`, each drawn as keys, or a note that it has none.
/// Its accessible name says them all.
fn render_keys(name: &'static str, keys: &[String], cx: &App) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let os = cx.platform_info().os;
    let parsed: Vec<(String, Option<Vec<Keystroke>>)> = keys
        .iter()
        .map(|keys| (keys.clone(), parse_keys(keys, os)))
        .collect();
    let label: SharedString = if keys.is_empty() {
        t!(cx, "shortcuts-none")
    } else {
        parsed
            .iter()
            .map(|(written, strokes)| match strokes {
                Some(strokes) => spoken_keys(strokes),
                None => written.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ")
            .into()
    };
    h_flex()
        .id(part_id("keys", name))
        .role(Role::Group)
        .aria_label(label.clone())
        .test_support()
        .flex_none()
        .flex_wrap()
        .gap(scale::SPACE_SM)
        .when(keys.is_empty(), |cell| {
            cell.text_color(tokens.text_faint).child(label)
        })
        .children(parsed.into_iter().map(|(written, strokes)| {
            match strokes {
                Some(strokes) => h_flex()
                    .gap(scale::SPACE_XXS)
                    .children(strokes.into_iter().map(Kbd::new))
                    .into_any_element(),
                // A combination that doesn't parse is shown as written; the keymap warning says why.
                None => div()
                    .text_color(tokens.status_warning)
                    .child(written)
                    .into_any_element(),
            }
        }))
}

/// `strokes` as text for assistive technology and tests, such as `Ctrl+K Ctrl+S`.
fn spoken_keys(strokes: &[Keystroke]) -> String {
    strokes
        .iter()
        .map(Kbd::format)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests;
