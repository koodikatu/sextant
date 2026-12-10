//! Tests of the prompt: the order and roles of its answers, and, in a real main window driven
//! headlessly, the answer each button and key gives, focus order and focus restore.

use futures_channel::oneshot;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext};
use proptest::prelude::*;

use super::*;
use crate::Workspace;
use crate::sql_editor::SqlEditor;
use crate::theme::Appearance;

const MESSAGE: &str = "Save the changes to Untitled-1?";
const DETAIL: &str = "Your changes will be lost if you don't save them.";

/// The answers of the question asked when a tab with unsaved changes closes.
fn save_buttons() -> Vec<PromptButton> {
    vec![
        PromptButton::ok("Save"),
        PromptButton::new("Don't save"),
        PromptButton::cancel("Cancel"),
    ]
}

fn labels(question: &Question) -> Vec<&str> {
    question
        .answers()
        .iter()
        .map(|answer| answer.label.as_ref())
        .collect()
}

#[test]
fn answers_show_destructive_first_then_cancel_then_the_default() {
    let question = Question::new(PromptLevel::Warning, MESSAGE, Some(DETAIL), &save_buttons());
    assert_eq!(labels(&question), ["Don't save", "Cancel", "Save"]);
    let kinds: Vec<(AnswerKind, usize)> = question
        .answers()
        .iter()
        .map(|answer| (answer.kind, answer.index))
        .collect();
    assert_eq!(
        kinds,
        [
            (AnswerKind::Destructive, 1),
            (AnswerKind::Cancel, 2),
            (AnswerKind::Default, 0),
        ]
    );
    assert_eq!(question.message().as_ref(), MESSAGE);
    assert_eq!(
        question.detail().map(|detail| detail.as_ref()),
        Some(DETAIL)
    );
    assert_eq!(question.level(), PromptLevel::Warning);

    // Review, Discard or Cancel: a further Ok is an alternative, before the default.
    let question = Question::new(
        PromptLevel::Info,
        MESSAGE,
        None,
        &[
            PromptButton::ok("Review"),
            PromptButton::new("Discard"),
            PromptButton::ok("Later"),
            PromptButton::cancel("Cancel"),
        ],
    );
    assert_eq!(labels(&question), ["Discard", "Cancel", "Later", "Review"]);
    assert_eq!(question.answers()[2].kind, AnswerKind::Alternative);
    assert_eq!(question.detail(), None);
}

#[test]
fn focus_starts_on_the_default_else_on_cancel_else_on_the_first() {
    let focused = |buttons: &[PromptButton]| {
        let question = Question::new(PromptLevel::Warning, MESSAGE, None, buttons);
        question
            .first_focused()
            .map(|position| question.answers()[position].label.to_string())
    };
    assert_eq!(focused(&save_buttons()).as_deref(), Some("Save"));
    // Losing the changes is never what Enter does unless the question suggests it.
    assert_eq!(
        focused(&[
            PromptButton::new("Close without saving"),
            PromptButton::cancel("Cancel"),
        ])
        .as_deref(),
        Some("Cancel")
    );
    assert_eq!(
        focused(&[PromptButton::new("A"), PromptButton::new("B")]).as_deref(),
        Some("A")
    );
    assert_eq!(focused(&[]), None);
}

#[test]
fn escape_answers_the_first_cancel_if_there_is_one() {
    let question = Question::new(PromptLevel::Warning, MESSAGE, None, &save_buttons());
    assert_eq!(question.cancel(), Some(2));
    let question = Question::new(
        PromptLevel::Warning,
        MESSAGE,
        None,
        &[PromptButton::ok("OK"), PromptButton::new("Discard")],
    );
    assert_eq!(question.cancel(), None);
}

#[test]
fn tab_steps_through_the_answers_and_wraps_around() {
    let question = Question::new(PromptLevel::Warning, MESSAGE, None, &save_buttons());
    assert_eq!(question.step(Some(2), true), Some(0));
    assert_eq!(question.step(Some(0), true), Some(1));
    assert_eq!(question.step(Some(0), false), Some(2));
    assert_eq!(question.step(Some(1), false), Some(0));
    assert_eq!(question.step(None, true), Some(0));
    assert_eq!(question.step(None, false), Some(2));
    let empty = Question::new(PromptLevel::Info, MESSAGE, None, &[]);
    assert_eq!(empty.step(None, true), None);
    assert_eq!(empty.step(Some(0), false), None);
}

fn button() -> impl Strategy<Value = PromptButton> {
    prop_oneof![
        "[a-z]{1,6}".prop_map(PromptButton::ok),
        "[a-z]{1,6}".prop_map(PromptButton::cancel),
        "[a-z]{1,6}".prop_map(PromptButton::new),
    ]
}

proptest! {
    /// Every button asked is shown exactly once, with its own label, and answers with its own
    /// index; there is one default answer exactly when an Ok was asked, and it is shown last and
    /// focused first.
    #[test]
    fn every_button_is_shown_once_and_answers_with_its_index(
        buttons in prop::collection::vec(button(), 0..6)
    ) {
        let question = Question::new(PromptLevel::Warning, MESSAGE, None, &buttons);
        let mut indexes: Vec<usize> =
            question.answers().iter().map(|answer| answer.index).collect();
        indexes.sort_unstable();
        prop_assert_eq!(indexes, (0..buttons.len()).collect::<Vec<_>>());
        for answer in question.answers() {
            prop_assert_eq!(&answer.label, buttons[answer.index].label());
        }
        let defaults = question
            .answers()
            .iter()
            .filter(|answer| answer.kind == AnswerKind::Default)
            .count();
        let has_ok = buttons.iter().any(|button| matches!(button, PromptButton::Ok(_)));
        prop_assert_eq!(defaults, usize::from(has_ok));
        if has_ok {
            prop_assert_eq!(question.first_focused(), Some(buttons.len() - 1));
        }
        let ranks: Vec<u8> = question.answers().iter().map(|answer| answer.kind.rank()).collect();
        prop_assert!(ranks.is_sorted());
    }
}

/// A main window that asks its questions with Sextant's prompt.
struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
}

impl Harness {
    async fn open(cx: &mut TestAppContext) -> Self {
        cx.update(|cx| {
            crate::init(cx);
            use_themed_prompts(cx);
        });
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        let harness = Self { window, workspace };
        harness.render(cx);
        harness
    }

    fn render(&self, cx: &mut TestAppContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
                .ok();
        }
    }

    /// Presses and releases each of `keys` in turn, as a keyboard does: buttons answer to Enter
    /// once it is released.
    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        for key in keys.split(' ') {
            cx.update_window(self.window, |_, window, cx| window.press(key, cx))
                .unwrap();
            self.render(cx);
        }
    }

    fn click(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) {
        let id = id.into();
        cx.update_window(self.window, |_, window, cx| window.click(id, cx))
            .unwrap();
        self.render(cx);
    }

    /// Asks `buttons` with the window's prompt, as views do.
    fn ask(
        &self,
        cx: &mut TestAppContext,
        level: PromptLevel,
        detail: Option<&str>,
        buttons: &[PromptButton],
    ) -> oneshot::Receiver<usize> {
        let answer = cx
            .update_window(self.window, |_, window, cx| {
                window.prompt(level, MESSAGE, detail, buttons, cx)
            })
            .unwrap();
        self.render(cx);
        answer
    }

    fn prompt_shown(&self, cx: &mut TestAppContext) -> bool {
        cx.update_window(self.window, |_, window, _| window.has_active_prompt())
            .unwrap()
    }

    /// The labels of the answers shown, in order, and which one has focus.
    fn answers(&self, cx: &mut TestAppContext) -> (Vec<String>, Option<usize>) {
        cx.update_window(self.window, |_, window, _| {
            let shown: Vec<_> = (0..)
                .map_while(|position| window.try_find(answer_id(position)))
                .collect();
            let labels = shown
                .iter()
                .map(|answer| answer.label().unwrap_or_default().to_owned())
                .collect();
            let focused = shown
                .iter()
                .position(|answer| answer.focused() == Some(true));
            (labels, focused)
        })
        .unwrap()
    }

    fn focused_label(&self, cx: &mut TestAppContext) -> Option<String> {
        let (labels, focused) = self.answers(cx);
        focused.map(|position| labels[position].clone())
    }

    fn new_editor(&self, cx: &mut TestAppContext) -> Entity<SqlEditor> {
        self.press(cx, "secondary-n");
        self.workspace
            .read_with(cx, |workspace, _| workspace.tabs_of::<SqlEditor>().last())
            .expect("an editor opened")
    }

    fn has_focus(&self, cx: &mut TestAppContext, editor: &Entity<SqlEditor>) -> bool {
        cx.update_window(self.window, |_, window, cx| {
            editor.read(cx).focus_handle(cx).is_focused(window)
        })
        .unwrap()
    }

    fn titles(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.workspace.read_with(cx, |workspace, cx| {
            workspace
                .tab_titles(cx)
                .into_iter()
                .map(|title| title.to_string())
                .collect()
        })
    }
}

/// The answer given, once the prompt has closed.
#[track_caller]
fn answered(mut answer: oneshot::Receiver<usize>) -> usize {
    answer
        .try_recv()
        .expect("the prompt is still there")
        .expect("the question was answered")
}

#[gpui_kit::test]
async fn the_question_shows_in_sextants_prompt_with_its_answers(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let _answer = ws.ask(cx, PromptLevel::Warning, Some(DETAIL), &save_buttons());

    assert!(ws.prompt_shown(cx));
    assert!(!cx.has_pending_prompt(), "not the platform's dialog");
    let (labels, focused) = ws.answers(cx);
    assert_eq!(labels, ["Don't save", "Cancel", "Save"]);
    assert_eq!(focused, Some(2), "the default answer has focus");
    cx.update_window(ws.window, |_, window, _| {
        let panel = window.find(PANEL_ID);
        assert_eq!(panel.role(), Some(Role::AlertDialog));
        assert_eq!(panel.label(), Some(MESSAGE));
        assert_eq!(window.find(DETAIL_ID).label(), Some(DETAIL));
    })
    .unwrap();
}

#[gpui_kit::test]
async fn each_button_answers_with_its_own_index(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    // Shown as Don't save, Cancel, Save; asked as Save, Don't save, Cancel.
    for (position, index) in [(0, 1), (1, 2), (2, 0)] {
        let answer = ws.ask(cx, PromptLevel::Warning, Some(DETAIL), &save_buttons());
        ws.click(cx, answer_id(position));
        assert_eq!(answered(answer), index, "button {position}");
        assert!(!ws.prompt_shown(cx));
    }
}

#[gpui_kit::test]
async fn enter_gives_the_default_answer_and_escape_cancels(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;

    let answer = ws.ask(cx, PromptLevel::Warning, Some(DETAIL), &save_buttons());
    ws.press(cx, "enter");
    assert_eq!(answered(answer), 0, "Save");
    assert!(!ws.prompt_shown(cx));

    let answer = ws.ask(cx, PromptLevel::Warning, Some(DETAIL), &save_buttons());
    ws.press(cx, "escape");
    assert_eq!(answered(answer), 2, "Cancel");
    assert!(!ws.prompt_shown(cx));
}

#[gpui_kit::test]
async fn without_a_default_answer_enter_cancels(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let buttons = [
        PromptButton::new("Close without saving"),
        PromptButton::cancel("Cancel"),
    ];
    let answer = ws.ask(cx, PromptLevel::Warning, None, &buttons);
    assert_eq!(ws.focused_label(cx).as_deref(), Some("Cancel"));
    ws.press(cx, "enter");
    assert_eq!(answered(answer), 1);
}

#[gpui_kit::test]
async fn without_cancel_escape_leaves_the_question_open(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let mut answer = ws.ask(
        cx,
        PromptLevel::Info,
        None,
        &[PromptButton::ok("OK"), PromptButton::new("Discard")],
    );
    ws.press(cx, "escape");
    assert!(ws.prompt_shown(cx));
    assert_eq!(answer.try_recv(), Ok(None));
    ws.press(cx, "enter");
    assert_eq!(answered(answer), 0);
}

#[gpui_kit::test]
async fn tab_and_shift_tab_move_between_the_answers_in_order(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let answer = ws.ask(cx, PromptLevel::Warning, Some(DETAIL), &save_buttons());
    assert_eq!(ws.focused_label(cx).as_deref(), Some("Save"));

    let mut forward = Vec::new();
    for _ in 0..3 {
        ws.press(cx, "tab");
        forward.extend(ws.focused_label(cx));
    }
    assert_eq!(forward, ["Don't save", "Cancel", "Save"]);

    let mut backward = Vec::new();
    for _ in 0..3 {
        ws.press(cx, "shift-tab");
        backward.extend(ws.focused_label(cx));
    }
    assert_eq!(backward, ["Cancel", "Don't save", "Save"]);

    // Enter answers with the focused button, not the default one.
    ws.press(cx, "tab");
    assert_eq!(ws.focused_label(cx).as_deref(), Some("Don't save"));
    ws.press(cx, "enter");
    assert_eq!(answered(answer), 1);
}

#[gpui_kit::test]
async fn focus_goes_back_where_it_was_once_answered(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let editor = ws.new_editor(cx);
    assert!(ws.has_focus(cx, &editor));

    let answer = ws.ask(cx, PromptLevel::Warning, Some(DETAIL), &save_buttons());
    assert!(!ws.has_focus(cx, &editor), "the prompt has focus");
    ws.press(cx, "escape");
    assert_eq!(answered(answer), 2);
    assert!(ws.has_focus(cx, &editor));

    let answer = ws.ask(cx, PromptLevel::Warning, Some(DETAIL), &save_buttons());
    ws.press(cx, "tab");
    ws.click(cx, answer_id(1));
    assert_eq!(answered(answer), 2);
    assert!(ws.has_focus(cx, &editor));
}

#[gpui_kit::test]
async fn keys_and_clicks_do_not_reach_the_window_behind(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let mut answer = ws.ask(cx, PromptLevel::Warning, Some(DETAIL), &save_buttons());

    // The empty window's button that opens the command palette, under the prompt.
    ws.click(cx, "workspace-empty-command-palette");
    // The shortcut of a new editor.
    ws.press(cx, "secondary-n");
    ws.workspace.read_with(cx, |workspace, _| {
        assert!(workspace.command_palette().is_none());
        assert_eq!(workspace.tabs_of::<SqlEditor>().count(), 0);
    });
    assert!(ws.prompt_shown(cx));
    assert_eq!(answer.try_recv(), Ok(None));
}

#[gpui_kit::test]
async fn the_level_shows_as_an_icon_with_its_name(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    for (level, name) in [
        (PromptLevel::Warning, Some("Warning")),
        (PromptLevel::Critical, Some("Error")),
        (PromptLevel::Info, None),
    ] {
        let answer = ws.ask(cx, level, None, &save_buttons());
        let shown = cx
            .update_window(ws.window, |_, window, _| {
                window
                    .try_find(LEVEL_ID)
                    .map(|icon| (icon.role(), icon.label().map(str::to_owned)))
            })
            .unwrap();
        assert_eq!(
            shown,
            name.map(|name| (Some(Role::Image), Some(name.to_owned()))),
            "{level:?}"
        );
        ws.press(cx, "escape");
        assert_eq!(answered(answer), 2);
    }
}

#[gpui_kit::test]
async fn a_long_detail_wraps_inside_the_panel(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let bounds = |cx: &mut TestAppContext| {
        cx.update_window(ws.window, |_, window, _| {
            (
                window.find(PANEL_ID).bounds(),
                window.find(DETAIL_ID).bounds(),
            )
        })
        .unwrap()
    };

    let answer = ws.ask(cx, PromptLevel::Warning, Some("Lost."), &save_buttons());
    let (_, short) = bounds(cx);
    ws.press(cx, "escape");
    answered(answer);

    let long = DETAIL.repeat(4);
    let answer = ws.ask(cx, PromptLevel::Warning, Some(&long), &save_buttons());
    let (panel, detail) = bounds(cx);
    assert!(
        detail.left() >= panel.left() && detail.right() <= panel.right(),
        "{detail:?} inside {panel:?}"
    );
    assert!(
        detail.bottom() <= panel.bottom(),
        "{detail:?} inside {panel:?}"
    );
    assert!(
        detail.size.height >= short.size.height * 3.,
        "wrapped onto several lines: {detail:?}, one line is {short:?}"
    );
    ws.press(cx, "escape");
    answered(answer);
}

#[gpui_kit::test]
async fn the_prompt_shows_in_both_themes(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    for appearance in [Appearance::Dark, Appearance::Light] {
        match appearance {
            Appearance::Dark => cx.dispatch_action(ws.window, crate::theme::UseDarkTheme),
            Appearance::Light => cx.dispatch_action(ws.window, crate::theme::UseLightTheme),
        }
        ws.render(cx);
        assert_eq!(cx.update(|cx| cx.tokens().appearance), appearance);
        let answer = ws.ask(cx, PromptLevel::Warning, Some(DETAIL), &save_buttons());
        assert!(ws.prompt_shown(cx), "{appearance:?}");
        assert_eq!(ws.answers(cx).0, ["Don't save", "Cancel", "Save"]);
        ws.press(cx, "enter");
        assert_eq!(answered(answer), 0);
    }
}

#[gpui_kit::test]
async fn closing_an_unsaved_editor_is_answered_with_the_keyboard(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let editor = ws.new_editor(cx);
    cx.simulate_input(ws.window, "SELECT 1;");
    ws.render(cx);

    // Escape cancels: the editor stays open, with focus.
    ws.press(cx, "secondary-w");
    assert!(ws.prompt_shown(cx));
    ws.press(cx, "escape");
    assert!(!ws.prompt_shown(cx));
    assert_eq!(ws.titles(cx), ["Untitled-1"]);
    assert!(ws.has_focus(cx, &editor));

    // Enter saves: the save dialog asks where.
    ws.press(cx, "secondary-w");
    ws.press(cx, "enter");
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| None);
    ws.render(cx);
    assert_eq!(ws.titles(cx), ["Untitled-1"]);

    // Shift-Tab twice reaches Don't save, and Enter closes the editor, losing the changes.
    ws.press(cx, "secondary-w");
    ws.press(cx, "shift-tab");
    ws.press(cx, "shift-tab");
    assert_eq!(ws.focused_label(cx).as_deref(), Some("Don't save"));
    ws.press(cx, "enter");
    assert!(ws.titles(cx).is_empty());
    assert!(!ws.prompt_shown(cx));
}
