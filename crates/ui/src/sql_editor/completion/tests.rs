//! UI tests for autocompletion: a real main window driven headlessly through the keyboard,
//! with a schema model whose index the test fills in instead of a server.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext};
use sextant_core::schema::{
    Column, Function, FunctionKind, ObjectId, Oid, Persistence, Schema, Table, TableKind,
    Volatility,
};
use sextant_pg::complete::SchemaObjects;

use super::*;
use crate::sql_editor::SqlEditor;
use crate::workspace::Workspace;

const PUBLIC: u32 = 2200;
const CATALOG: u32 = 11;
const ORDERS: u32 = 16_401;
const CUSTOMERS: u32 = 16_402;

fn schema(oid: u32, name: &str) -> Schema {
    Schema {
        id: ObjectId::new(oid, name),
        owner: "app".into(),
        is_system: oid == CATALOG,
        comment: None,
    }
}

fn table(oid: u32, name: &str) -> Table {
    Table {
        id: ObjectId::new(oid, name),
        schema: Oid(PUBLIC),
        kind: TableKind::Ordinary,
        persistence: Persistence::Permanent,
        is_partition: false,
        estimated_rows: None,
        owner: "app".into(),
        comment: None,
    }
}

fn column(position: i16, name: &str, data_type: &str) -> Column {
    Column {
        position,
        name: name.into(),
        data_type: data_type.into(),
        type_oid: Oid(23),
        nullable: true,
        default: None,
        identity: None,
        generated: None,
        collation: None,
        comment: None,
    }
}

/// `public.orders` and `public.customers` with their columns, and `count()`.
fn shop(tables: &[(u32, &str)]) -> SchemaIndex {
    let mut index = SchemaIndex::new(vec!["public".into()]);
    index.set_schemas(&[schema(CATALOG, "pg_catalog"), schema(PUBLIC, "public")]);
    let tables: Vec<Table> = tables.iter().map(|(oid, name)| table(*oid, name)).collect();
    index.set_objects(Oid(PUBLIC), SchemaObjects::new(&tables, &[], &[], &[]));
    let count = Function {
        id: ObjectId::new(2147, "count"),
        schema: Oid(CATALOG),
        kind: FunctionKind::Aggregate,
        arguments: "\"any\"".into(),
        result: Some("bigint".into()),
        language: "internal".into(),
        volatility: Volatility::Immutable,
        security_definer: false,
        owner: "postgres".into(),
        comment: None,
    };
    index.set_objects(Oid(CATALOG), SchemaObjects::new(&[], &[], &[], &[count]));
    index.set_columns(
        Oid(ORDERS),
        &[
            column(1, "id", "bigint"),
            column(2, "customer_id", "integer"),
            column(3, "Placed At", "timestamp with time zone"),
        ],
    );
    index.set_columns(
        Oid(CUSTOMERS),
        &[column(1, "id", "integer"), column(2, "email", "text")],
    );
    index
}

struct Harness {
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    editor: Entity<SqlEditor>,
}

impl Harness {
    /// A window with an editor on the connection "shop", whose model knows [`shop`].
    async fn open(cx: &mut TestAppContext) -> Self {
        cx.update(crate::init);
        let (window, workspace) = cx.update(crate::open_main_window).await.unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(window, "secondary-n");
        cx.run_until_parked();
        let editor = workspace.read_with(cx, |workspace, _| {
            workspace.tabs_of::<SqlEditor>().next().expect("an editor")
        });
        let harness = Self {
            window,
            workspace,
            editor,
        };
        harness.set_connection(cx, Some("shop"));
        harness.set_index(cx, shop(&[(ORDERS, "orders"), (CUSTOMERS, "customers")]));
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

    fn set_connection(&self, cx: &mut TestAppContext, id: Option<&str>) {
        self.editor.update(cx, |editor, cx| {
            editor.set_connection(id.map(ProfileId::new), cx);
        });
    }

    fn set_index(&self, cx: &mut TestAppContext, index: SchemaIndex) {
        cx.update(|cx| {
            let model = schema_model(&ProfileId::new("shop"), cx);
            model.update(cx, |model, cx| model.set_index(index, cx));
        });
    }

    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        cx.simulate_keystrokes(self.window, keys);
        self.render(cx);
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        cx.simulate_input(self.window, text);
        self.render(cx);
    }

    fn text(&self, cx: &mut TestAppContext) -> String {
        self.editor.read_with(cx, |editor, cx| editor.text(cx))
    }

    /// The labels the popup lists, or `None` while it is closed.
    fn suggestions(&self, cx: &mut TestAppContext) -> Option<Vec<String>> {
        self.editor.read_with(cx, |editor, cx| {
            let menu = editor.editor().read(cx).completion_menu_state();
            menu.open
                .then(|| menu.items.iter().map(|item| item.label.clone()).collect())
        })
    }

    /// The detail the popup shows next to the suggestion `label`.
    fn detail(&self, cx: &mut TestAppContext, label: &str) -> Option<String> {
        self.editor.read_with(cx, |editor, cx| {
            let menu = editor.editor().read(cx).completion_menu_state();
            menu.items
                .iter()
                .find(|item| item.label == label)
                .and_then(|item| item.detail.clone())
        })
    }

    fn palette_commands(&self, cx: &mut TestAppContext) -> Vec<&'static str> {
        self.press(cx, "secondary-shift-p");
        let workspace = self.workspace.clone();
        let names = cx
            .update_window(self.window, |_, _, cx| {
                workspace
                    .read(cx)
                    .command_palette()
                    .map(|palette| palette.read(cx).names())
            })
            .unwrap()
            .expect("the palette opened");
        self.press(cx, "escape");
        names
    }
}

#[gpui_kit::test]
async fn typing_after_an_alias_suggests_its_columns(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.type_text(cx, "SELECT * FROM orders o WHERE o.");
    assert_eq!(
        ws.suggestions(cx).unwrap(),
        ["id", "customer_id", "Placed At"]
    );
    assert_eq!(
        ws.detail(cx, "customer_id").as_deref(),
        Some("column · integer")
    );
    // Typing narrows the list down, fuzzily.
    ws.type_text(cx, "pa");
    assert_eq!(ws.suggestions(cx).unwrap(), ["Placed At"]);
    // Enter accepts, quoting the name as it must be.
    ws.press(cx, "enter");
    assert_eq!(ws.text(cx), "SELECT * FROM orders o WHERE o.\"Placed At\"");
    assert_eq!(ws.suggestions(cx), None);
}

#[gpui_kit::test]
async fn tab_accepts_and_arrows_choose(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.type_text(cx, "SELECT * FROM o JOIN customers c ON c.");
    assert_eq!(ws.suggestions(cx).unwrap(), ["id", "email"]);
    ws.press(cx, "down");
    ws.press(cx, "tab");
    assert_eq!(ws.text(cx), "SELECT * FROM o JOIN customers c ON c.email");
    assert_eq!(ws.suggestions(cx), None);
    // Without the popup, tab indents as before.
    ws.press(cx, "tab");
    assert_ne!(ws.text(cx), "SELECT * FROM o JOIN customers c ON c.email");
}

#[gpui_kit::test]
async fn escape_closes_and_ctrl_space_opens_without_typing(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.type_text(cx, "SELECT * FROM ord");
    assert_eq!(ws.suggestions(cx).unwrap()[0], "orders");
    ws.press(cx, "escape");
    assert_eq!(ws.suggestions(cx), None);
    assert_eq!(ws.text(cx), "SELECT * FROM ord");

    ws.type_text(cx, "ers WHERE ");
    assert_eq!(ws.suggestions(cx), None);
    ws.press(cx, "ctrl-space");
    let suggestions = ws.suggestions(cx).unwrap();
    assert_eq!(suggestions[..3], ["id", "customer_id", "Placed At"]);
    assert_eq!(ws.detail(cx, "orders").as_deref(), Some("alias"));
}

#[gpui_kit::test]
async fn keywords_and_functions_are_suggested_in_the_case_typed(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.type_text(cx, "sel");
    assert_eq!(ws.suggestions(cx).unwrap(), ["select"]);
    assert_eq!(ws.detail(cx, "select").as_deref(), Some("keyword"));
    ws.press(cx, "enter");
    ws.type_text(cx, " COU");
    assert_eq!(ws.suggestions(cx).unwrap()[0], "count");
    assert_eq!(
        ws.detail(cx, "count").as_deref(),
        Some("aggregate · bigint · pg_catalog")
    );
    ws.press(cx, "enter");
    assert_eq!(ws.text(cx), "select count");
}

#[gpui_kit::test]
async fn nothing_is_suggested_in_strings_and_comments(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.type_text(cx, "SELECT 'ord");
    assert_eq!(ws.suggestions(cx), None);
    ws.set_text_and_type(cx, "-- ord");
    assert_eq!(ws.suggestions(cx), None);
}

impl Harness {
    fn set_text_and_type(&self, cx: &mut TestAppContext, text: &str) {
        let state = self
            .editor
            .read_with(cx, |editor, _| editor.editor().clone());
        cx.update_window(self.window, |_, window, cx| {
            state.update(cx, |state, cx| state.set_value(String::new(), window, cx));
        })
        .unwrap();
        self.type_text(cx, text);
    }
}

#[gpui_kit::test]
async fn a_new_model_changes_the_suggestions(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.type_text(cx, "SELECT * FROM inv");
    assert_eq!(ws.suggestions(cx), None);
    ws.press(cx, "escape");
    ws.set_index(cx, shop(&[(ORDERS, "orders"), (16_403, "invoices")]));
    ws.set_text_and_type(cx, "SELECT * FROM inv");
    assert_eq!(ws.suggestions(cx).unwrap(), ["invoices"]);
}

#[gpui_kit::test]
async fn without_a_connection_only_keywords_are_suggested(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.set_connection(cx, None);
    assert_eq!(
        ws.editor
            .read_with(cx, |editor, _| editor.connection().cloned()),
        None
    );
    ws.type_text(cx, "SELECT * FROM orders WHERE i");
    let suggestions = ws.suggestions(cx).unwrap();
    assert!(suggestions.contains(&"in".to_owned()));
    assert!(!suggestions.contains(&"id".to_owned()));
    // Refreshing without a connection does nothing.
    ws.press(cx, "escape");
    ws.press(cx, "f5");
}

#[gpui_kit::test]
async fn the_commands_are_in_the_palette(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let commands = ws.palette_commands(cx);
    assert!(commands.contains(&"input::ShowCompletions"));
    assert!(commands.contains(&"sql_editor::RefreshCompletions"));
}

#[gpui_kit::test]
async fn refreshing_a_closed_connection_keeps_the_model(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.press(cx, "f5");
    let (completes, loading) = cx.update(|cx| {
        let model = schema_model(&ProfileId::new("shop"), cx);
        let model = model.read(cx);
        (model.completes(), model.is_loading())
    });
    assert!(completes, "the editor completes on it");
    assert!(!loading, "nothing loads without a connection");
    ws.type_text(cx, "SELECT * FROM cus");
    assert_eq!(ws.suggestions(cx).unwrap(), ["customers"]);
}

#[test]
fn highlights_come_from_the_item() {
    let item = CompletionItem {
        label: "customer_id".into(),
        data: Some(serde_json::json!([[0, 1], [9, 11]])),
        ..CompletionItem::default()
    };
    assert_eq!(matched_ranges("cid", &item), vec![0..1, 9..11]);
    assert!(matched_ranges("x", &CompletionItem::default()).is_empty());
}
