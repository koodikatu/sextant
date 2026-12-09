//! The export dialog: the format and its options, which rows, and the file, in one small form.

use std::cell::Cell;
use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Role, SharedString,
    Subscription, TestSupportExt as _, WeakEntity, Window, div, prelude::*,
};
use sextant_core::results::{CsvDelimiter, CsvOptions, JsonStyle};

use super::form::{ExportForm, ExportProblem, ExportRows, FormatKind, MAX_BATCH_ROWS};
use crate::results::ResultsPanel;
use crate::t;
use crate::theme::{ActiveTokens as _, scale};

/// The export dialog of one result.
pub struct ExportDialog {
    panel: WeakEntity<ResultsPanel>,
    form: ExportForm,
    path: Entity<InputState>,
    table: Entity<InputState>,
    batch_rows: Entity<InputState>,
    /// Whether the user tried to export, so problems are shown.
    submitted: bool,
    focus_handle: FocusHandle,
    _subscriptions: [Subscription; 3],
}

impl ExportDialog {
    fn new(
        panel: WeakEntity<ResultsPanel>,
        form: ExportForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = |value: &str, window: &mut Window, cx: &mut Context<Self>| {
            let value = value.to_owned();
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let path = input(form.path(), window, cx);
        let table = input(form.table(), window, cx);
        let batch_rows = input(form.batch_rows(), window, cx);
        let subscriptions = [
            cx.subscribe(&path, |this, input, event, cx| {
                this.on_input(event, cx, |form, value| form.set_path(value), &input)
            }),
            cx.subscribe(&table, |this, input, event, cx| {
                this.on_input(event, cx, |form, value| form.set_table(value), &input)
            }),
            cx.subscribe(&batch_rows, |this, input, event, cx| {
                this.on_input(event, cx, |form, value| form.set_batch_rows(value), &input)
            }),
        ];
        ExportDialog {
            panel,
            form,
            path,
            table,
            batch_rows,
            submitted: false,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    fn on_input(
        &mut self,
        event: &InputEvent,
        cx: &mut Context<Self>,
        set: impl FnOnce(&mut ExportForm, &str),
        input: &Entity<InputState>,
    ) {
        match event {
            InputEvent::Change => {
                let value = input.read(cx).value();
                set(&mut self.form, &value);
                cx.notify();
            }
            // Enter confirms the dialog, which exports.
            InputEvent::PressEnter { .. } | InputEvent::Focus | InputEvent::Blur => {}
        }
    }

    /// The choices.
    pub fn form(&self) -> &ExportForm {
        &self.form
    }

    /// Chooses the kind of file; the file name's extension follows.
    pub fn set_kind(&mut self, kind: FormatKind, window: &mut Window, cx: &mut Context<Self>) {
        self.form.set_kind(kind);
        self.show_path(window, cx);
    }

    /// Chooses how JSON is laid out; the file name's extension follows.
    pub fn set_json(&mut self, json: JsonStyle, window: &mut Window, cx: &mut Context<Self>) {
        self.form.set_json(json);
        self.show_path(window, cx);
    }

    /// Chooses how CSV is written.
    pub fn set_csv(&mut self, csv: CsvOptions, cx: &mut Context<Self>) {
        self.form.set_csv(csv);
        cx.notify();
    }

    /// Chooses which rows are exported.
    pub fn set_rows(&mut self, rows: ExportRows, cx: &mut Context<Self>) {
        self.form.set_rows(rows);
        cx.notify();
    }

    /// Sets the file.
    pub fn set_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.form.set_path(&path.to_string_lossy());
        self.show_path(window, cx);
    }

    fn show_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.form.path().to_owned();
        if self.path.read(cx).value() != path.as_str() {
            self.path
                .update(cx, |input, cx| input.set_value(path, window, cx));
        }
        cx.notify();
    }

    /// Asks for the file with the system's save dialog, starting in the folder of the file
    /// chosen now.
    pub fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = PathBuf::from(self.form.path());
        let directory = current
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .or_else(std::env::home_dir)
            .unwrap_or_default();
        let name = current
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let chosen = cx.prompt_for_new_path(&directory, name.as_deref());
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            this.update_in(cx, |this, window, cx| match chosen {
                Ok(Ok(Some(path))) => this.set_path(&path, window, cx),
                Ok(Err(error)) => window.push_notification(
                    Notification::new()
                        .with_type(NotificationType::Error)
                        .message(t!(
                            cx,
                            "results-export-browse-failed",
                            reason = error.to_string()
                        )),
                    cx,
                ),
                // Canceled.
                Ok(Ok(None)) | Err(_) => {}
            })
            .ok();
        })
        .detach();
    }

    /// Starts the export and closes the dialog, or shows what is wrong and moves the focus to
    /// the field to fix.
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.submitted = true;
        cx.notify();
        let request = match self.form.request() {
            Ok(request) => request,
            Err(problem) => {
                let field = match problem {
                    ExportProblem::NoFile => &self.path,
                    ExportProblem::NoTable => &self.table,
                    ExportProblem::BadBatchRows => &self.batch_rows,
                };
                let focus = field.focus_handle(cx);
                focus.focus(window, cx);
                return;
            }
        };
        let choices = self.form.choices(&request.path);
        let started = self.panel.update(cx, |panel, cx| {
            panel.remember_export_choices(choices);
            panel.start_export(request, window, cx)
        });
        // When the export could not start, a notification says why, and the dialog stays for
        // another choice. Without the panel there is nothing left to export.
        if !matches!(started, Ok(false)) {
            window.close_dialog(cx);
        }
    }

    fn problem_text(problem: ExportProblem, cx: &App) -> SharedString {
        match problem {
            ExportProblem::NoFile => t!(cx, "results-export-problem-file"),
            ExportProblem::NoTable => t!(cx, "results-export-problem-table"),
            ExportProblem::BadBatchRows => {
                t!(cx, "results-export-problem-batch", max = MAX_BATCH_ROWS)
            }
        }
    }

    fn render_kind(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = FormatKind::ALL
            .iter()
            .position(|kind| *kind == self.form.kind());
        let labels = [
            (
                "results-export-format-csv",
                t!(cx, "results-export-format-csv"),
            ),
            (
                "results-export-format-json",
                t!(cx, "results-export-format-json"),
            ),
            (
                "results-export-format-insert",
                t!(cx, "results-export-format-insert"),
            ),
        ];
        RadioGroup::horizontal("results-export-format")
            .children(labels.map(|(id, label)| Radio::new(id).label(label)))
            .selected_index(selected)
            .on_change(cx.listener(|this, index: &usize, window, cx| {
                if let Some(kind) = FormatKind::ALL.get(*index) {
                    this.set_kind(*kind, window, cx);
                }
            }))
    }

    fn render_options(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        match self.form.kind() {
            FormatKind::Csv => {
                let csv = self.form.csv();
                let selected = CsvDelimiter::ALL
                    .iter()
                    .position(|delimiter| *delimiter == csv.delimiter);
                let labels = [
                    (
                        "results-export-delimiter-comma",
                        t!(cx, "results-export-delimiter-comma"),
                    ),
                    (
                        "results-export-delimiter-semicolon",
                        t!(cx, "results-export-delimiter-semicolon"),
                    ),
                    (
                        "results-export-delimiter-tab",
                        t!(cx, "results-export-delimiter-tab"),
                    ),
                    (
                        "results-export-delimiter-pipe",
                        t!(cx, "results-export-delimiter-pipe"),
                    ),
                ];
                v_flex()
                    .gap(scale::SPACE_SM)
                    .child(labeled(
                        t!(cx, "results-export-delimiter"),
                        RadioGroup::horizontal("results-export-delimiter")
                            .children(labels.map(|(id, label)| Radio::new(id).label(label)))
                            .selected_index(selected)
                            .on_change(cx.listener(move |this, index: &usize, _, cx| {
                                if let Some(delimiter) = CsvDelimiter::ALL.get(*index) {
                                    let csv = CsvOptions {
                                        delimiter: *delimiter,
                                        ..this.form.csv()
                                    };
                                    this.set_csv(csv, cx);
                                }
                            })),
                        cx,
                    ))
                    .child(
                        Switch::new("results-export-header")
                            .label(t!(cx, "results-export-header"))
                            .checked(csv.header)
                            .on_change(cx.listener(|this, header: &bool, _, cx| {
                                let csv = CsvOptions {
                                    header: *header,
                                    ..this.form.csv()
                                };
                                this.set_csv(csv, cx);
                            })),
                    )
                    .into_any_element()
            }
            FormatKind::Json => {
                let selected = match self.form.json() {
                    JsonStyle::Array => 0,
                    JsonStyle::Lines => 1,
                };
                labeled(
                    t!(cx, "results-export-json-style"),
                    RadioGroup::horizontal("results-export-json-style")
                        .child(
                            Radio::new("results-export-json-array")
                                .label(t!(cx, "results-export-json-array")),
                        )
                        .child(
                            Radio::new("results-export-json-lines")
                                .label(t!(cx, "results-export-json-lines")),
                        )
                        .selected_index(Some(selected))
                        .on_change(cx.listener(|this, index: &usize, window, cx| {
                            let style = if *index == 0 {
                                JsonStyle::Array
                            } else {
                                JsonStyle::Lines
                            };
                            this.set_json(style, window, cx);
                        })),
                    cx,
                )
                .into_any_element()
            }
            FormatKind::Insert => h_flex()
                .gap(scale::SPACE_MD)
                .items_start()
                .child(
                    div().flex_1().child(labeled(
                        t!(cx, "results-export-table"),
                        Input::new(&self.table)
                            .id("results-export-table")
                            .aria_label(t!(cx, "results-export-table")),
                        cx,
                    )),
                )
                .child(
                    div().w(scale::SIZE_SETTING_NUMBER).child(labeled(
                        t!(cx, "results-export-batch"),
                        Input::new(&self.batch_rows)
                            .id("results-export-batch")
                            .aria_label(t!(cx, "results-export-batch")),
                        cx,
                    )),
                )
                .into_any_element(),
        }
    }

    fn render_rows(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.form.offers_rows() {
            return None;
        }
        let info = self.form.info();
        let tokens = *cx.tokens();
        let fetched = if info.filtered {
            t!(cx, "results-export-rows-shown", rows = info.shown)
        } else {
            t!(cx, "results-export-rows-fetched", rows = info.shown)
        };
        let selected = match self.form.rows() {
            ExportRows::Fetched => 0,
            ExportRows::All => 1,
        };
        let note = (!info.can_rerun).then(|| {
            let note = t!(cx, "results-export-rows-no-rerun");
            div()
                .id("results-export-no-rerun")
                .test_support()
                .role(Role::Note)
                .aria_label(note.clone())
                .text_sm()
                .text_color(tokens.text_muted)
                .child(note)
        });
        Some(
            v_flex()
                .gap(scale::SPACE_XS)
                .child(labeled(
                    t!(cx, "results-export-rows"),
                    RadioGroup::horizontal("results-export-rows")
                        .child(Radio::new("results-export-rows-fetched").label(fetched))
                        .child(
                            Radio::new("results-export-rows-all")
                                .label(t!(cx, "results-export-rows-all"))
                                .disabled(!info.can_rerun),
                        )
                        .selected_index(Some(selected))
                        .on_change(cx.listener(|this, index: &usize, _, cx| {
                            let rows = if *index == 0 {
                                ExportRows::Fetched
                            } else {
                                ExportRows::All
                            };
                            this.set_rows(rows, cx);
                        })),
                    cx,
                ))
                .children(note),
        )
    }
}

/// A control with its label above it.
fn labeled(label: SharedString, control: impl IntoElement, cx: &App) -> impl IntoElement {
    let tokens = cx.tokens();
    v_flex()
        .gap(scale::SPACE_XS)
        .child(div().text_color(tokens.text_muted).child(label))
        .child(control)
}

impl Focusable for ExportDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ExportDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = *cx.tokens();
        let problems: Vec<SharedString> = if self.submitted {
            self.form
                .problems()
                .into_iter()
                .map(|problem| Self::problem_text(problem, cx))
                .collect()
        } else {
            Vec::new()
        };
        let problem = (!problems.is_empty()).then(|| {
            let text: SharedString = problems
                .iter()
                .map(SharedString::as_ref)
                .collect::<Vec<_>>()
                .join("\n")
                .into();
            div()
                .id("results-export-problem")
                .test_support()
                .role(Role::Alert)
                .aria_label(text.clone())
                .p(scale::SPACE_SM)
                .rounded(scale::RADIUS_MD)
                .bg(tokens.status_danger_soft)
                .child(text)
        });
        v_flex()
            .id("results-export")
            .test_support()
            .track_focus(&self.focus_handle)
            .gap(scale::SPACE_MD)
            .child(labeled(
                t!(cx, "results-export-format"),
                self.render_kind(cx),
                cx,
            ))
            .child(self.render_options(cx))
            .children(self.render_rows(cx))
            .child(labeled(
                t!(cx, "results-export-file"),
                h_flex()
                    .gap(scale::SPACE_SM)
                    .child(
                        div().flex_1().child(
                            Input::new(&self.path)
                                .id("results-export-file")
                                .aria_label(t!(cx, "results-export-file")),
                        ),
                    )
                    .child(
                        Button::new("results-export-browse")
                            .label(t!(cx, "results-export-browse"))
                            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                    ),
                cx,
            ))
            .children(problem)
            .child(
                h_flex()
                    .gap(scale::SPACE_SM)
                    .justify_end()
                    .child(
                        Button::new("results-export-cancel")
                            .label(t!(cx, "results-export-cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("results-export-start")
                            .primary()
                            .label(t!(cx, "results-export-start"))
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

/// Opens the export dialog with `form` over `window`. Exporting starts the export in `panel`.
pub fn open_dialog(
    panel: WeakEntity<ResultsPanel>,
    form: ExportForm,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ExportDialog> {
    let dialog = cx.new(|cx| ExportDialog::new(panel, form, window, cx));
    let title = t!(cx, "results-export-title");
    let focus_first = Cell::new(true);
    let shown = dialog.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_first.replace(false) {
            let first = shown.read(cx).path.focus_handle(cx);
            first.focus(window, cx);
        }
        let submitting = shown.clone();
        dialog
            .w(scale::SIZE_DIALOG_FORM)
            .title(title.clone())
            .child(shown.clone())
            // Enter exports. Exporting closes the dialog; a problem keeps it open.
            .on_ok(move |_, window, cx| {
                submitting.update(cx, |dialog, cx| dialog.submit(window, cx));
                false
            })
    });
    dialog
}
