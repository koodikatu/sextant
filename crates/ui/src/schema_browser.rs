//! The schema browser: a connection's schemas and their objects as a lazy tree, with the
//! details of the selected object beside it, and "go to object" across every open connection.
//!
//! - [`SchemaTree`] is the tree's model: expansion, filtering and selection.
//! - [`SchemaBrowser`] is the view in a connection's tab: the tree, and a details panel. What
//!   they show comes from the connection's shared [`SchemaModel`](crate::schema_model), which
//!   loads on the connection's metadata session; the details load on their own.
//! - [`go_to`] opens "go to object": a fuzzy search over every object loaded in the open
//!   connections, which loads the objects of every schema while it is open.
//!
//! The tree loads one level at a time: the schemas when the connection opens, the objects of a
//! folder when it is expanded, a page of objects at a time. Above the schemas, the server's
//! databases load when their folder is expanded; opening one opens the same saved connection
//! on that database, in a tab of its own. Collapsing a folder that is still
//! loading cancels its load with a real cancel request. Typing filters the tree to the loaded
//! objects whose name contains what was typed.

mod details;
pub mod go_to;
mod tree;
mod view;

use gpui_kit::{App, actions};

pub use details::{Details, DetailsState};
pub use tree::{NodeId, Row, RowKey, SchemaTree, Toggled};

pub use crate::schema_model::{
    Catalog, Container, KINDS, Load, LoadRequest, LoadState, Loaded, SchemaSource,
};
pub use view::{BrowserEvent, DATA_PREVIEW_LIMIT, DETAILS_DELAY, SchemaBrowser, data_preview_sql};

use crate::commands::{self, CommandSpec};
use crate::t;

/// The key context of the whole browser: the tree and the details panel.
pub const BROWSER_CONTEXT: &str = "SchemaBrowser";
/// The key context of the tree.
pub const TREE_CONTEXT: &str = "SchemaTree";
/// The key context of the details panel.
pub const DETAILS_CONTEXT: &str = "SchemaDetails";

actions!(
    schema_browser,
    [
        /// Select the next item in the schema tree.
        SelectNext,
        /// Select the previous item in the schema tree.
        SelectPrevious,
        /// Select the first item in the schema tree.
        SelectFirst,
        /// Select the last item in the schema tree.
        SelectLast,
        /// Move the selection a page down in the schema tree.
        SelectPageDown,
        /// Move the selection a page up in the schema tree.
        SelectPageUp,
        /// Expand the selected item, or move into it.
        Expand,
        /// Collapse the selected item, or move to its parent.
        Collapse,
        /// Open the selected object's data or database, expand or collapse the selected folder,
        /// or load more.
        Activate,
        /// Show the first rows of the selected table or view in the results panel.
        OpenData,
        /// Copy the selected object's name, quoted for SQL where needed.
        CopyName,
        /// Copy the selected object's name with its schema, quoted for SQL where needed.
        CopyQualifiedName,
        /// Copy the selected object's generated DDL.
        CopyDdl,
        /// Load the selected item again from the database.
        Refresh,
        /// Clear the filter typed in the schema tree.
        ClearFilter,
        /// Delete the last character of the filter.
        DeleteFilterCharacter,
        /// Move focus from the schema tree to the details panel.
        FocusDetails,
        /// Move focus from the details panel back to the schema tree.
        FocusTree,
        /// Scroll the details panel down.
        ScrollDetailsDown,
        /// Scroll the details panel up.
        ScrollDetailsUp,
        /// Find any loaded object of the open connections by name, and show it.
        GoToObject,
        /// Show the databases of the active connection's server in its schema browser.
        ShowDatabases,
    ]
);

/// Registers the schema browser's commands and their default shortcuts. Called by
/// [`crate::init`].
///
/// Plain copy is the app-wide `input::Copy` command (`secondary-c`): in the browser it copies
/// the selected object's name, so [`CopyName`] has no shortcut of its own by default.
pub(crate) fn init(cx: &mut App) {
    let tree = |spec: CommandSpec| spec.context(TREE_CONTEXT);
    let browser = |spec: CommandSpec| spec.context(BROWSER_CONTEXT);
    let details = |spec: CommandSpec| spec.context(DETAILS_CONTEXT);
    commands::register(
        cx,
        [
            tree(CommandSpec::new(SelectNext, |cx| {
                t!(cx, "command-schema-select-next")
            }))
            .default_keys(&["down"]),
            tree(CommandSpec::new(SelectPrevious, |cx| {
                t!(cx, "command-schema-select-previous")
            }))
            .default_keys(&["up"]),
            tree(CommandSpec::new(SelectFirst, |cx| {
                t!(cx, "command-schema-select-first")
            }))
            .default_keys(&["home"]),
            tree(CommandSpec::new(SelectLast, |cx| {
                t!(cx, "command-schema-select-last")
            }))
            .default_keys(&["end"]),
            tree(CommandSpec::new(SelectPageDown, |cx| {
                t!(cx, "command-schema-select-page-down")
            }))
            .default_keys(&["pagedown"]),
            tree(CommandSpec::new(SelectPageUp, |cx| {
                t!(cx, "command-schema-select-page-up")
            }))
            .default_keys(&["pageup"]),
            tree(CommandSpec::new(Expand, |cx| {
                t!(cx, "command-schema-expand")
            }))
            .default_keys(&["right"]),
            tree(CommandSpec::new(Collapse, |cx| {
                t!(cx, "command-schema-collapse")
            }))
            .default_keys(&["left"]),
            tree(CommandSpec::new(Activate, |cx| {
                t!(cx, "command-schema-activate")
            }))
            .default_keys(&["enter"]),
            tree(CommandSpec::new(ClearFilter, |cx| {
                t!(cx, "command-schema-clear-filter")
            }))
            .default_keys(&["escape"]),
            tree(CommandSpec::new(DeleteFilterCharacter, |cx| {
                t!(cx, "command-schema-delete-filter-character")
            }))
            .default_keys(&["backspace"]),
            tree(CommandSpec::new(FocusDetails, |cx| {
                t!(cx, "command-schema-focus-details")
            }))
            .default_keys(&["tab"]),
            browser(CommandSpec::new(OpenData, |cx| {
                t!(cx, "command-schema-open-data")
            }))
            .default_keys(&["secondary-enter"]),
            browser(CommandSpec::new(CopyName, |cx| {
                t!(cx, "command-schema-copy-name")
            })),
            browser(CommandSpec::new(CopyQualifiedName, |cx| {
                t!(cx, "command-schema-copy-qualified-name")
            }))
            .default_keys(&["secondary-shift-c"]),
            browser(CommandSpec::new(CopyDdl, |cx| {
                t!(cx, "command-schema-copy-ddl")
            }))
            .default_keys(&["secondary-alt-c"]),
            browser(CommandSpec::new(Refresh, |cx| {
                t!(cx, "command-schema-refresh")
            }))
            .default_keys(&["f5"]),
            details(CommandSpec::new(FocusTree, |cx| {
                t!(cx, "command-schema-focus-tree")
            }))
            .default_keys(&["shift-tab", "escape"]),
            details(CommandSpec::new(ScrollDetailsDown, |cx| {
                t!(cx, "command-schema-scroll-details-down")
            }))
            .default_keys(&["down", "pagedown"]),
            details(CommandSpec::new(ScrollDetailsUp, |cx| {
                t!(cx, "command-schema-scroll-details-up")
            }))
            .default_keys(&["up", "pageup"]),
            CommandSpec::new(GoToObject, |cx| t!(cx, "command-go-to-object"))
                .context(crate::workspace::KEY_CONTEXT)
                .default_keys(&["secondary-p"]),
            CommandSpec::new(ShowDatabases, |cx| t!(cx, "command-show-databases"))
                .context(crate::workspace::KEY_CONTEXT)
                .default_keys(&["secondary-shift-d"]),
        ],
    );
}

#[cfg(test)]
mod tests;
