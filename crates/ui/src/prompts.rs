//! Sextant's own prompt: the questions views ask with [`ask`], such as whether to
//! save the changes of a tab being closed, drawn with the theme instead of gpui's fallback.
//!
//! [`use_themed_prompts`] registers it with gpui. Views ask with [`ask`], which answers like
//! [`Window::prompt`]: the index of the button chosen.
//!
//! A window shows one question at a time. A question asked while another is open waits its turn
//! instead of replacing it, so no question is dropped without an answer, and each one gives
//! focus back to the element that had it when the question showed, which is still there.
//! Closing the window and quitting ask nothing while a question is open ([`is_asking`]): the
//! open question is answered first. That holds wherever the question shows: in Sextant's prompt,
//! or in the platform's own dialog, which macOS keeps for its native alert.
//!
//! The answers sit in a row on the end edge, in the order desktop guidelines use: answers that
//! lose something first, then Cancel, then the default answer last. [`Question`] holds that
//! order and which answer Enter, Escape and Tab reach; [`PromptView`] only draws it.

use std::collections::{HashMap, HashSet, VecDeque};

use futures_channel::oneshot;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogDescription, DialogFooter, DialogHeader, DialogTitle};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, ElementId, EventEmitter, FocusHandle,
    Focusable, Global, PromptButton, PromptHandle, PromptLevel, PromptResponse,
    RenderablePromptHandle, Role, SharedString, TestSupportExt as _, Window, WindowId, actions,
    div, prelude::*,
};

use crate::commands::{self, CommandSpec};
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

#[cfg(test)]
mod tests;

/// The key context of an open prompt: its shortcuts apply only while it is shown.
pub const KEY_CONTEXT: &str = "Prompt";

actions!(
    prompt,
    [
        /// Move to the next answer of the question shown. After the last, the first.
        NextAnswer,
        /// Move to the previous answer of the question shown. Before the first, the last.
        PreviousAnswer,
        /// Answer the question shown with Cancel.
        CancelPrompt,
    ]
);

/// Registers the prompt's commands and their default shortcuts: Tab, Shift-Tab and Escape.
/// Enter answers with the focused button. Called by [`crate::init`].
pub fn init(cx: &mut App) {
    let prompt = |spec: CommandSpec| spec.context(KEY_CONTEXT);
    commands::register(
        cx,
        [
            prompt(CommandSpec::new(NextAnswer, |cx| {
                t!(cx, "command-prompt-next-answer")
            }))
            .default_keys(&["tab"]),
            prompt(CommandSpec::new(PreviousAnswer, |cx| {
                t!(cx, "command-prompt-previous-answer")
            }))
            .default_keys(&["shift-tab"]),
            prompt(CommandSpec::new(CancelPrompt, |cx| {
                t!(cx, "command-prompt-cancel")
            }))
            .default_keys(&["escape"]),
        ],
    );
}

/// Shows every question asked with [`Window::prompt`] in Sextant's own prompt, instead of the
/// platform's dialog or gpui's fallback. Call once at startup, after [`crate::init`].
pub fn use_themed_prompts(cx: &mut App) {
    cx.set_prompt_builder(build);
}

/// Asks `message`, explained by `detail`, in `window`'s prompt, and returns the index among
/// `answers` of the answer chosen, like [`Window::prompt`]. The answer is cancelled if the
/// question is never answered, for example because the window closed.
///
/// If the window is already asking a question ([`is_asking`]), this one waits its turn and shows
/// once the questions asked before it are answered.
pub fn ask(
    level: PromptLevel,
    message: &str,
    detail: Option<&str>,
    answers: &[PromptButton],
    window: &mut Window,
    cx: &mut App,
) -> oneshot::Receiver<usize> {
    if !is_asking(window, cx) {
        return show(level, message, detail, answers, window, cx);
    }
    let (reply, answer) = oneshot::channel();
    cx.default_global::<Waiting>()
        .0
        .entry(window.window_handle().window_id())
        .or_default()
        .push_back(WaitingQuestion {
            level,
            message: message.to_owned(),
            detail: detail.map(str::to_owned),
            answers: answers.to_vec(),
            reply,
        });
    answer
}

/// Whether `window` is asking a question: one shows, in its prompt or in the platform's own
/// dialog, or waits its turn.
pub fn is_asking(window: &Window, cx: &App) -> bool {
    let id = window.window_handle().window_id();
    shows_question(window, cx)
        || cx
            .try_global::<Waiting>()
            .and_then(|waiting| waiting.0.get(&id))
            .is_some_and(|questions| !questions.is_empty())
}

/// Whether `window` shows a question: in its prompt, or in the platform's own dialog.
fn shows_question(window: &Window, cx: &App) -> bool {
    window.has_active_prompt()
        || cx
            .try_global::<NativeQuestions>()
            .is_some_and(|native| native.0.contains(&window.window_handle().window_id()))
}

/// The first window that is asking a question ([`is_asking`]), if any.
pub fn window_asking(cx: &mut App) -> Option<AnyWindowHandle> {
    cx.windows().into_iter().find(|handle| {
        handle
            .update(cx, |_, window, cx| is_asking(window, cx))
            .unwrap_or(false)
    })
}

/// Shows a question in `window` at once: in its prompt, replacing the one it shows, if any, or
/// in the platform's own dialog when gpui leaves the question to the platform.
// The one place that shows a question: everything else asks through `ask`, which waits for the
// question already open.
#[allow(clippy::disallowed_methods)]
fn show(
    level: PromptLevel,
    message: &str,
    detail: Option<&str>,
    answers: &[PromptButton],
    window: &mut Window,
    cx: &mut App,
) -> oneshot::Receiver<usize> {
    let answer = window.prompt(level, message, detail, answers, cx);
    if window.has_active_prompt() {
        return answer;
    }
    // The platform's own dialog, such as macOS's alert: gpui doesn't keep track of it as it does
    // of its prompt, so this does until it is answered or dropped.
    let handle = window.window_handle();
    let id = handle.window_id();
    cx.default_global::<NativeQuestions>().0.insert(id);
    let (reply, forwarded) = oneshot::channel();
    cx.spawn(async move |cx| {
        let answered = answer.await;
        cx.update(|cx| {
            cx.default_global::<NativeQuestions>().0.remove(&id);
            if let Ok(index) = answered {
                reply.send(index).ok();
            }
            show_next(handle, cx);
        });
    })
    .detach();
    forwarded
}

/// The windows that show a question in the platform's own dialog.
#[derive(Default)]
struct NativeQuestions(HashSet<WindowId>);

impl Global for NativeQuestions {}

/// A question asked while its window was asking another.
struct WaitingQuestion {
    level: PromptLevel,
    message: String,
    detail: Option<String>,
    answers: Vec<PromptButton>,
    /// Where its answer goes.
    reply: oneshot::Sender<usize>,
}

/// The questions waiting their turn, by window, in the order they were asked.
#[derive(Default)]
struct Waiting(HashMap<WindowId, VecDeque<WaitingQuestion>>);

impl Global for Waiting {}

/// Shows the next question waiting in `handle`'s window, unless it shows one. Skips the
/// questions whose answer nobody waits for any more. Once the window has closed, drops the
/// questions that waited in it, which cancels their answers.
fn show_next(handle: AnyWindowHandle, cx: &mut App) {
    let id = handle.window_id();
    let open = handle.update(cx, |_, window, cx| {
        while !shows_question(window, cx) {
            let Some(next) = cx
                .default_global::<Waiting>()
                .0
                .get_mut(&id)
                .and_then(VecDeque::pop_front)
            else {
                break;
            };
            if next.reply.is_canceled() {
                continue;
            }
            let answer = show(
                next.level,
                &next.message,
                next.detail.as_deref(),
                &next.answers,
                window,
                cx,
            );
            let reply = next.reply;
            cx.spawn(async move |_| {
                if let Ok(index) = answer.await {
                    reply.send(index).ok();
                }
            })
            .detach();
        }
    });
    let waiting = &mut cx.default_global::<Waiting>().0;
    if open.is_err() || waiting.get(&id).is_some_and(VecDeque::is_empty) {
        waiting.remove(&id);
    }
}

/// Builds the prompt for one question. Its signature is the one gpui's prompt builder takes.
fn build(
    level: PromptLevel,
    message: &str,
    detail: Option<&str>,
    buttons: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let question = Question::new(level, message, detail, buttons);
    let view = cx.new(|cx| PromptView::new(question, cx));
    // Once the question is answered, or its window closes, the next question waiting shows.
    // Deferred: gpui is still closing this prompt and giving focus back.
    let window_handle = window.window_handle();
    cx.observe_release(&view, move |_, cx| {
        cx.defer(move |cx| show_next(window_handle, cx))
    })
    .detach();
    // Focuses the view's focus handle, the first answer's, and gives focus back to where it was
    // once the question is answered.
    handle.with_view(view, window, cx)
}

/// What an answer does, which sets how its button looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerKind {
    /// The answer the question suggests, focused when it opens: a primary button. The first
    /// [`PromptButton::Ok`].
    Default,
    /// An answer that loses something, such as "Don't save": a danger button. Every
    /// [`PromptButton::Other`]: each one Sextant asks discards changes.
    Destructive,
    /// Keeps everything as it is; Escape gives it: a secondary button. [`PromptButton::Cancel`].
    Cancel,
    /// A further [`PromptButton::Ok`] after the first: a secondary button.
    Alternative,
}

impl AnswerKind {
    /// Where the kind goes in the row of buttons, from the start edge to the end edge.
    fn rank(self) -> u8 {
        match self {
            Self::Destructive => 0,
            Self::Cancel => 1,
            Self::Alternative => 2,
            Self::Default => 3,
        }
    }
}

/// One answer of a [`Question`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    /// The button's label.
    pub label: SharedString,
    /// What it does.
    pub kind: AnswerKind,
    /// Its index among the buttons asked: what the prompt answers when it is chosen.
    pub index: usize,
}

/// A question asked with [`Window::prompt`], with its answers in the order they are shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    level: PromptLevel,
    message: SharedString,
    detail: Option<SharedString>,
    answers: Vec<Answer>,
}

impl Question {
    /// The question `message`, explained by `detail`, answered with one of `buttons`.
    pub fn new(
        level: PromptLevel,
        message: &str,
        detail: Option<&str>,
        buttons: &[PromptButton],
    ) -> Self {
        let default = buttons
            .iter()
            .position(|button| matches!(button, PromptButton::Ok(_)));
        let mut answers: Vec<Answer> = buttons
            .iter()
            .enumerate()
            .map(|(index, button)| {
                let kind = match button {
                    PromptButton::Ok(_) if Some(index) == default => AnswerKind::Default,
                    PromptButton::Ok(_) => AnswerKind::Alternative,
                    PromptButton::Cancel(_) => AnswerKind::Cancel,
                    PromptButton::Other(_) => AnswerKind::Destructive,
                };
                Answer {
                    label: button.label().clone(),
                    kind,
                    index,
                }
            })
            .collect();
        // Stable: answers of one kind keep the order they were asked in.
        answers.sort_by_key(|answer| answer.kind.rank());
        Self {
            level,
            message: SharedString::from(message.to_owned()),
            detail: detail.map(|detail| SharedString::from(detail.to_owned())),
            answers,
        }
    }

    /// How serious the question is.
    pub fn level(&self) -> PromptLevel {
        self.level
    }

    /// The question itself.
    pub fn message(&self) -> &SharedString {
        &self.message
    }

    /// What the question means, if it says more than the message.
    pub fn detail(&self) -> Option<&SharedString> {
        self.detail.as_ref()
    }

    /// The answers in the order they are shown, from the start edge to the end edge.
    pub fn answers(&self) -> &[Answer] {
        &self.answers
    }

    /// The position, among [`Self::answers`], of the answer focused when the question opens:
    /// the default answer, or else Cancel, so that Enter never loses anything the question
    /// didn't suggest losing; or else the first. `None` without answers.
    pub fn first_focused(&self) -> Option<usize> {
        let position = |kind| self.answers.iter().position(|answer| answer.kind == kind);
        position(AnswerKind::Default)
            .or_else(|| position(AnswerKind::Cancel))
            .or_else(|| (!self.answers.is_empty()).then_some(0))
    }

    /// The index of the answer Escape gives: the first Cancel. `None` if there is none, and
    /// then Escape does nothing.
    pub fn cancel(&self) -> Option<usize> {
        self.answers
            .iter()
            .find(|answer| answer.kind == AnswerKind::Cancel)
            .map(|answer| answer.index)
    }

    /// The position Tab (`forward`) or Shift-Tab moves to from the answer at `from`, wrapping
    /// around at either end. From no answer, Tab goes to the first and Shift-Tab to the last.
    pub fn step(&self, from: Option<usize>, forward: bool) -> Option<usize> {
        let count = self.answers.len();
        if count == 0 {
            return None;
        }
        Some(match (from, forward) {
            (Some(from), true) => (from + 1) % count,
            (Some(from), false) => (from + count - 1) % count,
            (None, true) => 0,
            (None, false) => count - 1,
        })
    }
}

/// The ID of the button of the answer at `position` in [`Question::answers`].
pub fn answer_id(position: usize) -> ElementId {
    ElementId::from(("prompt-answer", position))
}

/// The ID of the prompt's panel, which holds the question and its answers.
pub const PANEL_ID: &str = "prompt-panel";
/// The ID of the question's detail text.
pub const DETAIL_ID: &str = "prompt-detail";
/// The ID of the icon that shows how serious the question is.
pub const LEVEL_ID: &str = "prompt-level";

/// The prompt shown over a window while it asks a [`Question`].
///
/// It emits [`PromptResponse`] with the index of the answer chosen; gpui then removes it and
/// gives focus back to where it was.
pub struct PromptView {
    question: Question,
    /// The focus handle of each answer's button, in the order shown.
    answers: Vec<FocusHandle>,
    /// The prompt's own, focused only when it has no answer to focus.
    focus_handle: FocusHandle,
}

impl EventEmitter<PromptResponse> for PromptView {}

impl PromptView {
    /// The prompt asking `question`.
    pub fn new(question: Question, cx: &mut Context<Self>) -> Self {
        let answers = question
            .answers()
            .iter()
            .map(|_| cx.focus_handle())
            .collect();
        Self {
            question,
            answers,
            focus_handle: cx.focus_handle(),
        }
    }

    /// The question asked.
    pub fn question(&self) -> &Question {
        &self.question
    }

    /// The position, among the question's answers, of the one that has focus.
    pub fn focused_answer(&self, window: &Window) -> Option<usize> {
        self.answers
            .iter()
            .position(|answer| answer.is_focused(window))
    }

    /// Answers the question with the answer asked at `index`.
    fn answer(&mut self, index: usize, cx: &mut Context<Self>) {
        cx.emit(PromptResponse(index));
    }

    fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.question.step(self.focused_answer(window), forward);
        if let Some(focus) = next.and_then(|next| self.answers.get(next)) {
            window.focus(focus, cx);
            cx.notify();
        }
    }

    fn next_answer(&mut self, _: &NextAnswer, window: &mut Window, cx: &mut Context<Self>) {
        self.step(true, window, cx);
    }

    fn previous_answer(&mut self, _: &PreviousAnswer, window: &mut Window, cx: &mut Context<Self>) {
        self.step(false, window, cx);
    }

    fn cancel(&mut self, _: &CancelPrompt, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.question.cancel() {
            self.answer(index, cx);
        }
    }
}

impl Focusable for PromptView {
    /// The handle of the answer focused first, so that showing the prompt focuses it.
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.question
            .first_focused()
            .and_then(|position| self.answers.get(position))
            .unwrap_or(&self.focus_handle)
            .clone()
    }
}

impl Render for PromptView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let question = &self.question;
        let level = match question.level() {
            PromptLevel::Info => None,
            PromptLevel::Warning => Some((
                IconName::TriangleAlert,
                tokens.status_warning,
                t!(cx, "prompt-level-warning"),
            )),
            PromptLevel::Critical => Some((
                IconName::CircleAlert,
                tokens.status_danger,
                t!(cx, "prompt-level-critical"),
            )),
        };
        let buttons: Vec<Button> = question
            .answers()
            .iter()
            .zip(&self.answers)
            .enumerate()
            .map(|(position, (answer, focus))| {
                let index = answer.index;
                let button = Button::new(answer_id(position))
                    .label(answer.label.clone())
                    .track_focus(focus)
                    .on_click(cx.listener(move |this, _, _, cx| this.answer(index, cx)));
                match answer.kind {
                    AnswerKind::Default => button.primary(),
                    AnswerKind::Destructive => button.danger(),
                    AnswerKind::Cancel | AnswerKind::Alternative => button.secondary(),
                }
            })
            .collect();

        // The prompt is drawn on its own layer above the window, outside gpui-kit's root, so it
        // sets the text style the root would give it. The layer covers the whole window and
        // takes every click, so nothing behind the prompt can be used while it is open.
        div()
            .id("prompt")
            .test_support()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::next_answer))
            .on_action(cx.listener(Self::previous_answer))
            .on_action(cx.listener(Self::cancel))
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(scale::SPACE_LG)
            .font_family(cx.theme().font_family.clone())
            .text_size(scale::TEXT_UI)
            .text_color(tokens.text_primary)
            .child(
                v_flex()
                    .id(PANEL_ID)
                    .test_support()
                    .role(Role::AlertDialog)
                    .aria_label(question.message().clone())
                    .w(scale::SIZE_DIALOG_PROMPT)
                    .max_w_full()
                    .p(scale::SPACE_LG)
                    .gap(scale::SPACE_LG)
                    .bg(tokens.surface_popover)
                    .border(scale::SIZE_BORDER)
                    .border_color(tokens.border_subtle)
                    .rounded(scale::RADIUS_LG)
                    .shadow_lg()
                    .child(
                        h_flex()
                            .items_start()
                            .gap(scale::SPACE_MD)
                            .when_some(level, |row, (icon, color, label)| {
                                row.child(
                                    div()
                                        .id(LEVEL_ID)
                                        .test_support()
                                        .role(Role::Image)
                                        .aria_label(label)
                                        .flex_none()
                                        .child(Icon::new(icon).text_color(color)),
                                )
                            })
                            .child(
                                DialogHeader::new()
                                    .flex_1()
                                    .min_w_0()
                                    .child(DialogTitle::new().child(question.message().clone()))
                                    .when_some(question.detail().cloned(), |header, detail| {
                                        header.child(
                                            DialogDescription::new().child(
                                                div()
                                                    .id(DETAIL_ID)
                                                    .test_support()
                                                    .aria_label(detail.clone())
                                                    .child(detail),
                                            ),
                                        )
                                    }),
                            ),
                    )
                    .child(DialogFooter::new().children(buttons)),
            )
    }
}
