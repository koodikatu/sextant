//! Schema-aware autocompletion in the SQL editor.
//!
//! Completion suggests from the [`SchemaIndex`] of the connection's shared schema model
//! ([`crate::schema_model`]), the same model the schema browser shows. Once an editor
//! completes on a connection, the model loads what completion needs on the connection's
//! metadata session, never the user's: first the search path, the schemas, and the tables,
//! views and functions of the schemas on the search path; then, when a suggestion needs them,
//! the columns of a table and the objects of another schema. What it loaded stays when the
//! connection closes, so completion keeps working offline. A refresh in the browser,
//! [`RefreshCompletions`](super::RefreshCompletions), or DDL the editor runs loads it again.
//!
//! [`SqlCompletions`] is the editor's completion provider (gpui-kit's popup shows the
//! suggestions, ADR 0015). Each keystroke analyzes the text and ranks the suggestions on a
//! background thread, from the loaded model, so typing never waits. When the suggestions need
//! something the model hasn't loaded, they come once it has.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::input::{CompletionProvider, Rope, RopeExt as _};
use gpui_kit::{App, AppContext as _, AsyncApp, SharedString, Task, Window};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    TextEdit,
};
use sextant_core::connection::ProfileId;
use sextant_pg::complete::{self, Completions, SchemaIndex, SuggestionKind};

use crate::schema_model::schema_model;

/// The most suggestions the popup lists.
pub const LIMIT: usize = 100;

/// How many times one request waits for the model to load something before it shows what it
/// has: the objects of a schema, then the columns of its tables.
const MAX_WAITS: usize = 3;

/// The editor's completion provider: suggestions from the schema model of the editor's
/// connection.
pub struct SqlCompletions {
    connection: Rc<RefCell<Option<ProfileId>>>,
}

impl SqlCompletions {
    /// A provider for the editor whose connection `connection` holds.
    pub fn new(connection: Rc<RefCell<Option<ProfileId>>>) -> Self {
        Self { connection }
    }
}

/// The names the popup gives each kind of suggestion, in the user's language.
#[derive(Clone)]
struct KindNames(HashMap<SuggestionKind, SharedString>);

impl KindNames {
    fn new(cx: &App) -> Self {
        use SuggestionKind::*;
        let kinds = [
            Keyword,
            Schema,
            Table,
            ForeignTable,
            View,
            MaterializedView,
            Cte,
            Alias,
            Column,
            Function,
            Aggregate,
            WindowFunction,
            Procedure,
        ];
        Self(
            kinds
                .into_iter()
                .map(|kind| (kind, kind_name(kind, cx)))
                .collect(),
        )
    }

    fn get(&self, kind: SuggestionKind) -> &str {
        self.0.get(&kind).map_or("", SharedString::as_ref)
    }
}

/// The name of a kind of suggestion.
pub fn kind_name(kind: SuggestionKind, cx: &App) -> SharedString {
    match kind {
        SuggestionKind::Keyword => crate::t!(cx, "completion-kind-keyword"),
        SuggestionKind::Schema => crate::t!(cx, "completion-kind-schema"),
        SuggestionKind::Table => crate::t!(cx, "completion-kind-table"),
        SuggestionKind::ForeignTable => crate::t!(cx, "completion-kind-foreign-table"),
        SuggestionKind::View => crate::t!(cx, "completion-kind-view"),
        SuggestionKind::MaterializedView => crate::t!(cx, "completion-kind-materialized-view"),
        SuggestionKind::Cte => crate::t!(cx, "completion-kind-cte"),
        SuggestionKind::Alias => crate::t!(cx, "completion-kind-alias"),
        SuggestionKind::Column => crate::t!(cx, "completion-kind-column"),
        SuggestionKind::Function => crate::t!(cx, "completion-kind-function"),
        SuggestionKind::Aggregate => crate::t!(cx, "completion-kind-aggregate"),
        SuggestionKind::WindowFunction => crate::t!(cx, "completion-kind-window-function"),
        SuggestionKind::Procedure => crate::t!(cx, "completion-kind-procedure"),
    }
}

/// The popup's items for `completions`, computed on `text`.
fn items(completions: &Completions, text: &Rope, names: &KindNames) -> Vec<CompletionItem> {
    let range = lsp_types::Range {
        start: text.offset_to_position(completions.replace.start),
        end: text.offset_to_position(completions.replace.end),
    };
    completions
        .suggestions
        .iter()
        .map(|suggestion| {
            let detail = [
                Some(names.get(suggestion.kind)),
                suggestion.detail.as_deref(),
                suggestion.source.as_deref(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            let matched: Vec<[usize; 2]> = suggestion
                .matched
                .iter()
                .map(|range| [range.start, range.end])
                .collect();
            CompletionItem {
                label: suggestion.label.clone(),
                kind: Some(item_kind(suggestion.kind)),
                detail: Some(detail),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                    range,
                    new_text: suggestion.insert.clone(),
                })),
                data: serde_json::to_value(matched).ok(),
                ..CompletionItem::default()
            }
        })
        .collect()
}

fn item_kind(kind: SuggestionKind) -> CompletionItemKind {
    match kind {
        SuggestionKind::Keyword => CompletionItemKind::KEYWORD,
        SuggestionKind::Schema => CompletionItemKind::MODULE,
        SuggestionKind::Table
        | SuggestionKind::ForeignTable
        | SuggestionKind::View
        | SuggestionKind::MaterializedView
        | SuggestionKind::Cte => CompletionItemKind::STRUCT,
        SuggestionKind::Alias => CompletionItemKind::VARIABLE,
        SuggestionKind::Column => CompletionItemKind::FIELD,
        SuggestionKind::Function
        | SuggestionKind::Aggregate
        | SuggestionKind::WindowFunction
        | SuggestionKind::Procedure => CompletionItemKind::FUNCTION,
    }
}

/// The bytes of an item's label that match what was typed, as [`items`] stores them.
pub fn matched_ranges(_query: &str, item: &CompletionItem) -> Vec<Range<usize>> {
    item.data
        .as_ref()
        .and_then(|data| serde_json::from_value::<Vec<[usize; 2]>>(data.clone()).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|[start, end]| start..end)
        .collect()
}

impl CompletionProvider for SqlCompletions {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _trigger: CompletionContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<CompletionResponse>> {
        let profile = self.connection.borrow().clone();
        let model = profile.map(|profile| schema_model(&profile, cx));
        let rope = text.clone();
        let names = KindNames::new(cx);
        cx.spawn(async move |cx: &mut AsyncApp| {
            let source = Arc::new(rope.to_string());
            let mut completions = None;
            for _ in 0..MAX_WAITS {
                let index = match &model {
                    Some(model) => model.read_with(cx, |model, _| model.index()),
                    None => Arc::new(SchemaIndex::default()),
                };
                let text = source.clone();
                let found = cx
                    .background_spawn(
                        async move { complete::complete(&index, &text, offset, LIMIT) },
                    )
                    .await;
                let Some(found) = found else {
                    return Ok(CompletionResponse::Array(Vec::new()));
                };
                // Wait for what the suggestions need and the model can load, then complete
                // again.
                let wait = match &model {
                    Some(model) => model.update(cx, |model, cx| {
                        model.request(&found.missing_schemas, &found.missing_columns, cx)
                    }),
                    None => None,
                };
                completions = Some(found);
                match wait {
                    Some(loaded) => {
                        if loaded.await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            let items = completions
                .map(|found| items(&found, &rope, &names))
                .unwrap_or_default();
            Ok(CompletionResponse::Array(items))
        })
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        new_text
            .chars()
            .last()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '"' | '$'))
    }
}

#[cfg(test)]
mod tests;
