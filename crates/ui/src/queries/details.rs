//! How the query views show an entry or a saved query: its status, time, connection and text.

use std::ops::Range;
use std::time::SystemTime;

use gpui_kit::component::command::{Command, CommandState};
use gpui_kit::component::{ActiveTheme as _, IndexPath, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, IntoElement, RenderOnce, Role, SharedString, StyledText,
    TestSupportExt as _, Window, div, prelude::*,
};
use jiff::tz::TimeZone;
use sextant_core::connection::ProfileId;
use sextant_store::queries::{HistoryEntry, Status};

use crate::connections::manager;
use crate::list_gutter;
use crate::sql_editor::run::duration_text;
use crate::t;
use crate::theme::{ActiveTokens as _, Color, Tokens, scale};

/// The most characters of a query a list row shows.
pub const PREVIEW_CHARS: usize = 240;

/// Renders a query view's `list`, whose state is `state`. When `rows_changed`, it then moves the
/// list's highlight to `selected`, the row the view's actions use, and clears `rows_changed`.
///
/// The list takes its new rows when it is rendered, and keeps its highlight on the row number it
/// had, which can hold another query by then: so it is rendered first, then highlighted.
pub fn render_list(
    list: Command,
    state: &Entity<CommandState>,
    selected: Option<usize>,
    rows_changed: &mut bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let list = RenderOnce::render(list, window, cx).into_any_element();
    if std::mem::take(rows_changed) {
        let row = selected.map(IndexPath::new);
        state.update(cx, |state, cx| state.set_selected_index(row, window, cx));
    }
    list
}

/// How a status is named in the interface.
pub fn status_label(status: Status, cx: &App) -> SharedString {
    match status {
        Status::Succeeded => t!(cx, "history-status-succeeded"),
        Status::Failed => t!(cx, "history-status-failed"),
        Status::Canceled => t!(cx, "history-status-canceled"),
    }
}

/// The color of a status's mark.
pub fn status_color(status: Status, tokens: &Tokens) -> Color {
    match status {
        Status::Succeeded => tokens.status_success,
        Status::Failed => tokens.status_danger,
        Status::Canceled => tokens.status_warning,
    }
}

/// A point in time as the views show it: the local date and time to the second.
pub fn time_text(time: SystemTime) -> SharedString {
    match jiff::Timestamp::try_from(time) {
        Ok(timestamp) => timestamp
            .to_zoned_datetime(TimeZone::system())
            .strftime("%Y-%m-%d %H:%M:%S")
            .to_string()
            .into(),
        Err(_) => SharedString::default(),
    }
}

/// The name of the saved connection `id`, "saved name · database" when it ran on another
/// database of the saved connection's server (also in an earlier run of the app), or a note that
/// the connection was deleted.
pub fn connection_name(id: &ProfileId, cx: &App) -> SharedString {
    manager(cx)
        .read(cx)
        .connection_name(id, cx)
        .map(SharedString::from)
        .unwrap_or_else(|| t!(cx, "queries-deleted-connection"))
}

/// What a history entry's row says besides its text: connection, time, duration, and rows or
/// status.
pub fn entry_note(entry: &HistoryEntry, cx: &App) -> SharedString {
    let outcome = match (entry.status, entry.rows) {
        (Status::Succeeded, Some(rows)) => t!(cx, "history-rows", rows = rows),
        (status, _) => status_label(status, cx),
    };
    t!(
        cx,
        "history-entry-note",
        connection = connection_name(&entry.connection, cx).to_string(),
        time = time_text(entry.executed_at).to_string(),
        duration = duration_text(entry.duration, cx).to_string(),
        outcome = outcome.to_string()
    )
}

/// A list row: a status mark (for history entries), the label with its matched parts
/// emphasized, and a note under it.
pub fn list_row(
    mark: Option<Color>,
    label: SharedString,
    highlights: &[Range<usize>],
    note: SharedString,
    cx: &App,
) -> impl IntoElement + use<> {
    let tokens = *cx.tokens();
    let emphasis = gpui_kit::HighlightStyle {
        color: Some(tokens.accent.into()),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..gpui_kit::HighlightStyle::default()
    };
    let text = StyledText::new(label)
        .with_highlights(highlights.iter().map(|range| (range.clone(), emphasis)));
    list_gutter::row_content(
        h_flex()
            .flex_1()
            .min_w_0()
            .gap(scale::SPACE_SM)
            .children(mark.map(|color| {
                div()
                    .flex_none()
                    .size(scale::SIZE_DOT)
                    .rounded_full()
                    .bg(color)
            }))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(text),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(tokens.text_muted)
                            .child(note),
                    ),
            ),
    )
}

/// A query's full text, in the editor's font, wrapped and selectable by eye.
pub fn sql_block(id: &'static str, sql: &str, cx: &App) -> impl IntoElement + use<> {
    let tokens = *cx.tokens();
    let sql = SharedString::from(sql.to_owned());
    div()
        .id(id)
        .test_support()
        .role(Role::Document)
        .aria_label(sql.clone())
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p(scale::SPACE_SM)
        .rounded(scale::RADIUS_MD)
        .border(scale::SIZE_BORDER)
        .border_color(tokens.border_subtle)
        .bg(tokens.surface_canvas)
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(scale::TEXT_MONO)
        .whitespace_normal()
        .child(sql)
}

/// A labeled fact about the selected query, such as its duration.
pub fn fact(
    id: &'static str,
    label: SharedString,
    value: SharedString,
    tokens: &Tokens,
) -> impl IntoElement + use<> {
    h_flex()
        .id(id)
        .test_support()
        .aria_label(value.clone())
        .gap(scale::SPACE_SM)
        .child(
            div()
                .flex_none()
                .w(scale::SIZE_DETAILS_NAME)
                .text_color(tokens.text_muted)
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value))
}
