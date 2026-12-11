//! UI tests of editing rows in the results grid, driven through the keyboard. A fake backend
//! stands in for the connection; the PostgreSQL integration test (`tests/pg_edit.rs`) applies
//! the same changes to a real server.

use futures_channel::oneshot;
use gpui_kit::component::WindowExt as _;
use sextant_core::connection::{ConnectionProfile, Environment};
use sextant_core::edit::{EditTarget, NewValue, RelationKind, RowId, RowState, UniqueKey};
use sextant_core::schema::{Column as TableColumn, Oid};
use sextant_core::transaction::TransactionState;
use sextant_pg::ddl::Keywords;
use sextant_pg::edit::{Applied, ApplyOptions, EditError, EditFailure, EditPlan};

use super::*;
use crate::results::editing::{Applying, EditBackend, Pending, SessionStatus};

const TABLE: u32 = 16_384;

/// What the table lookup finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lookup {
    /// `public.people (id int PRIMARY KEY, name text)`.
    Table,
    /// The same table without its key.
    NoKey,
    /// The lookup fails.
    Fails,
}

/// What the fake connection was asked, and how it answers.
struct State {
    profile: ConnectionProfile,
    session: Option<SessionStatus>,
    lookup: Lookup,
    /// The plans it was asked to apply, as the review shows them.
    applied: Vec<(Vec<String>, ApplyOptions)>,
    reply: Option<oneshot::Sender<Result<Applied, EditFailure>>>,
    canceled: bool,
}

/// Shared with the editor's run tests, which need results that can be edited.
#[derive(Clone)]
pub(crate) struct FakeEdits(Rc<RefCell<State>>);

impl FakeEdits {
    pub(crate) fn new() -> Self {
        FakeEdits(Rc::new(RefCell::new(State {
            profile: ConnectionProfile::new("Shop", "db.example"),
            session: Some(SessionStatus {
                transaction: TransactionState::Idle,
                auto_commit: true,
            }),
            lookup: Lookup::Table,
            applied: Vec::new(),
            reply: None,
            canceled: false,
        })))
    }

    fn with(self, f: impl FnOnce(&mut State)) -> Self {
        f(&mut self.0.borrow_mut());
        self
    }

    /// Answers the apply that is waiting.
    fn reply(&self, result: Result<Applied, EditFailure>) {
        let reply = self.0.borrow_mut().reply.take();
        assert!(reply.expect("an apply is waiting").send(result).is_ok());
    }

    fn applied(&self) -> Vec<(Vec<String>, ApplyOptions)> {
        self.0.borrow().applied.clone()
    }
}

fn table_column(position: i16, name: &str, data_type: &str, nullable: bool) -> TableColumn {
    TableColumn {
        position,
        name: name.into(),
        data_type: data_type.into(),
        type_oid: Oid(0),
        nullable,
        default: None,
        identity: None,
        generated: None,
        collation: None,
        comment: None,
    }
}

fn people_table(keyed: bool) -> EditTarget {
    EditTarget {
        oid: Oid(TABLE),
        schema: "public".into(),
        name: "people".into(),
        kind: RelationKind::Table,
        columns: vec![
            table_column(1, "id", "integer", false),
            table_column(2, "name", "text", true),
        ],
        keys: if keyed {
            vec![UniqueKey {
                name: "people_pkey".into(),
                primary: true,
                columns: vec![1],
            }]
        } else {
            Vec::new()
        },
    }
}

impl EditBackend for FakeEdits {
    fn profile(&self, _: &gpui_kit::App) -> Option<ConnectionProfile> {
        Some(self.0.borrow().profile.clone())
    }

    fn session(&self, _: &gpui_kit::App) -> Option<SessionStatus> {
        self.0.borrow().session
    }

    fn load(
        &self,
        table: u32,
        _: &mut gpui_kit::App,
    ) -> Pending<Result<(Option<EditTarget>, Keywords), QueryError>> {
        assert_eq!(table, TABLE);
        let result = match self.0.borrow().lookup {
            Lookup::Table => Ok((Some(people_table(true)), Keywords::default())),
            Lookup::NoKey => Ok((Some(people_table(false)), Keywords::default())),
            Lookup::Fails => Err(QueryError::ConnectionLost),
        };
        Box::pin(async move { result })
    }

    fn apply(
        &self,
        plan: &EditPlan,
        options: ApplyOptions,
        _: &mut gpui_kit::App,
    ) -> Option<Applying> {
        let (sender, receiver) = oneshot::channel();
        let mut state = self.0.borrow_mut();
        state.session?;
        let sql = plan.statements().iter().map(|s| s.display()).collect();
        state.applied.push((sql, options));
        state.reply = Some(sender);
        let fake = self.0.clone();
        Some(Applying {
            result: Box::pin(async move {
                receiver.await.unwrap_or(Err(EditFailure {
                    statement: None,
                    error: EditError::Query(QueryError::Canceled),
                }))
            }),
            cancel: Box::new(move || fake.borrow_mut().canceled = true),
        })
    }
}

/// The columns of `people`, read straight from the table, then a computed one.
pub(crate) fn table_columns() -> Arc<[Column]> {
    let from_table = |name: &str, type_name: &str, position: i16| Column {
        name: name.into(),
        type_oid: 0,
        type_name: type_name.into(),
        table_oid: Some(TABLE),
        column_id: Some(position),
        enum_labels: None,
    };
    vec![
        from_table("id", "int4", 1),
        from_table("name", "text", 2),
        column("shout", "text"),
    ]
    .into()
}

pub(crate) fn table_people(first: i32, count: i32) -> Vec<Row> {
    people(first, count)
        .into_iter()
        .map(|mut row| {
            let shout = match &row[1] {
                Value::Text(name) => Value::Text(name.to_uppercase()),
                _ => Value::Null,
            };
            row.push(shout);
            row
        })
        .collect()
}

impl Harness {
    /// Shows a finished query of `rows` people from the table, editable through `edits`.
    fn show_table(
        &self,
        cx: &mut TestAppContext,
        edits: Option<&FakeEdits>,
        columns: Arc<[Column]>,
        rows: i32,
    ) -> Script {
        self.show_table_rows(cx, edits, columns, table_people(1, rows))
    }

    /// Shows a query of `rows` from the table, editable through `edits`.
    fn show_table_rows(
        &self,
        cx: &mut TestAppContext,
        edits: Option<&FakeEdits>,
        columns: Arc<[Column]>,
        rows: Vec<Row>,
    ) -> Script {
        let script = Script::default();
        let panel = self.panel.clone();
        let events = script.clone();
        let edits = edits.map(|edits| Rc::new(edits.clone()) as Rc<dyn EditBackend>);
        cx.update_window(self.window, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.show_editable(events, TimeZone::UTC, edits, window, cx)
            });
        })
        .unwrap();
        self.press(cx, "secondary-3");
        script.send(Event::Started { statement: 0 });
        script.send(Event::Columns {
            statement: 0,
            columns,
        });
        script.send(Event::Rows { statement: 0, rows });
        self.render(cx);
        script
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        cx.simulate_input(self.window, text);
        self.render(cx);
    }

    fn set<R>(&self, cx: &mut TestAppContext, f: impl FnOnce(&ResultSet) -> R) -> R {
        self.panel(cx, |panel, cx| panel.read_active(cx, |grid| f(grid.set())))
            .unwrap()
    }

    fn counts(&self, cx: &mut TestAppContext) -> sextant_core::edit::EditCounts {
        self.set(cx, |set| set.edits().counts())
    }

    fn label(&self, cx: &mut TestAppContext, id: &str) -> Option<String> {
        cx.update_window(self.window, |_, window, _| {
            window
                .try_find(id.to_owned())
                .and_then(|found| found.label().map(String::from))
        })
        .unwrap()
    }

    /// Whether a dialog is open, once a closing one has had time to leave.
    fn has_dialog(&self, cx: &mut TestAppContext) -> bool {
        cx.executor().advance_clock(Duration::from_secs(1));
        self.render(cx);
        cx.update_window(self.window, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    }

    /// The value of the first text field inside the element `container`.
    fn field(&self, cx: &mut TestAppContext, container: &str) -> Option<String> {
        cx.update_window(self.window, |_, window, _| {
            window.try_find(container.to_owned())?;
            window
                .within(container.to_owned())
                .elements()
                .into_iter()
                .find_map(|element| element.value().map(String::from))
        })
        .unwrap()
    }
}

#[gpui_kit::test]
async fn cells_are_edited_staged_and_discarded_from_the_keyboard(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new();
    let script = ws.show_table(cx, Some(&edits), table_columns(), 4);
    ws.finish(cx, &script, 4);
    assert!(ws.set(cx, |set| set.editability().editable().is_some()));
    assert_eq!(ws.label(cx, "results-read-only"), None);

    // f2 edits the name of the first row in place; what is typed replaces it.
    ws.press(cx, "right f2");
    assert_eq!(
        ws.panel(cx, |panel, _| panel.editing_cell()),
        Some(Cell::new(0, 1))
    );
    ws.type_text(cx, "Ann");
    ws.press(cx, "enter");
    assert_eq!(ws.panel(cx, |panel, _| panel.editing_cell()), None);
    assert!(!ws.has_dialog(cx), "enter only ends the edit");
    assert_eq!(ws.cell_text(cx, Cell::new(0, 1)).as_deref(), Some("Ann"));
    assert_eq!(ws.label(cx, "results-changes").as_deref(), Some("1 change"));
    assert_eq!(ws.status(cx), "4 rows in 12 ms");

    // escape leaves a cell as it was.
    ws.press(cx, "down f2");
    ws.type_text(cx, "Bob");
    ws.press(cx, "escape");
    assert_eq!(ws.panel(cx, |panel, _| panel.editing_cell()), None);
    assert_eq!(
        ws.cell_text(cx, Cell::new(1, 1)).as_deref(),
        Some("person 2")
    );
    // Typing the value it already has changes nothing.
    ws.press(cx, "f2");
    ws.type_text(cx, "person 2");
    ws.press(cx, "enter");
    assert_eq!(ws.counts(cx).total(), 1);

    // NULL is set with its own command, not by typing.
    ws.press(cx, "shift-delete");
    assert_eq!(ws.cell_text(cx, Cell::new(1, 1)).as_deref(), Some("NULL"));
    assert_eq!(
        ws.label(cx, "results-changes").as_deref(),
        Some("2 changes")
    );
    // The id is the key, and can be changed too; the computed column can't.
    ws.press(cx, "right f2");
    assert_eq!(ws.panel(cx, |panel, _| panel.editing_cell()), None);
    assert_eq!(ws.notifications(cx), 1);

    // alt-z discards the changes of the row under the cursor; alt-shift-z all of them.
    ws.press(cx, "alt-z");
    assert_eq!(
        ws.cell_text(cx, Cell::new(1, 1)).as_deref(),
        Some("person 2")
    );
    assert_eq!(ws.counts(cx).total(), 1);
    ws.press(cx, "alt-shift-z");
    assert!(ws.set(cx, |set| set.edits().is_empty()));
    assert_eq!(ws.label(cx, "results-changes"), None);
    assert_eq!(
        ws.cell_text(cx, Cell::new(0, 1)).as_deref(),
        Some("person 1")
    );
}

#[gpui_kit::test]
async fn rows_are_added_after_the_others_and_deleted(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new();
    let script = ws.show_table(cx, Some(&edits), table_columns(), 3);
    ws.finish(cx, &script, 3);

    // alt-n adds a row after the others, with the cursor on its first column.
    ws.press(cx, "alt-n");
    assert_eq!(ws.cursor(cx), Cell::new(3, 0));
    assert_eq!(ws.set(cx, ResultSet::shown), 4);
    assert_eq!(
        ws.cell_text(cx, Cell::new(3, 0)).as_deref(),
        Some("DEFAULT")
    );
    ws.press(cx, "f2");
    ws.type_text(cx, "10");
    ws.press(cx, "enter");
    assert_eq!(ws.cell_text(cx, Cell::new(3, 0)).as_deref(), Some("10"));
    assert_eq!(ws.set(cx, |set| set.row_id(3)), Some(RowId::New(0)));

    // delete marks a fetched row deleted; the row stays until the change is applied.
    ws.press(cx, "up delete");
    assert_eq!(ws.set(cx, |set| set.row_state(2)), RowState::Deleted);
    assert_eq!(
        ws.counts(cx),
        sextant_core::edit::EditCounts {
            updated: 0,
            inserted: 1,
            deleted: 1
        }
    );
    // A deleted row's cells can't be edited.
    ws.press(cx, "f2");
    assert_eq!(ws.panel(cx, |panel, _| panel.editing_cell()), None);

    // Deleting a new row just drops it.
    ws.press(cx, "down secondary-backspace");
    assert_eq!(ws.set(cx, ResultSet::shown), 3);
    assert_eq!(ws.cursor(cx), Cell::new(2, 0));
    assert_eq!(ws.counts(cx).total(), 1);
    // Discarding the deleted row's change keeps it.
    ws.press(cx, "alt-z");
    assert!(ws.set(cx, |set| set.edits().is_empty()));
}

#[gpui_kit::test]
async fn shift_f2_and_values_on_several_lines_open_the_value_dialog(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new();
    let script = ws.show_table(cx, Some(&edits), table_columns(), 2);
    ws.finish(cx, &script, 2);

    ws.press(cx, "right shift-f2");
    assert!(ws.has_dialog(cx));
    assert_eq!(ws.field(cx, "results-viewer").as_deref(), Some("person 1"));
    ws.press(cx, "secondary-a");
    ws.type_text(cx, "first line");
    ws.press(cx, "enter");
    ws.type_text(cx, "second line");
    ws.press(cx, "secondary-enter");
    assert!(!ws.has_dialog(cx));
    assert_eq!(ws.focused(cx), Some(Area::Results));
    assert_eq!(
        ws.set(cx, |set| set.staged(Cell::new(0, 1))),
        Some(StagedCell::Value(NewValue::Text(
            "first line\nsecond line".into()
        )))
    );
    // The grid shows the value on one line.
    assert_eq!(
        ws.cell_text(cx, Cell::new(0, 1)).as_deref(),
        Some("first line↵second line")
    );

    // A value on several lines opens in the value dialog from f2 too; escape keeps it.
    ws.press(cx, "f2");
    assert!(ws.has_dialog(cx));
    assert_eq!(ws.panel(cx, |panel, _| panel.editing_cell()), None);
    ws.press(cx, "escape");
    assert!(!ws.has_dialog(cx));
    assert_eq!(ws.counts(cx).total(), 1);
}

impl Harness {
    fn double_click(&self, cx: &mut TestAppContext, cell: Cell) {
        cx.update_window(self.window, |_, window, cx| {
            window.double_click(cell_id(cell), cx);
        })
        .unwrap();
        self.render(cx);
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        cx.update_window(self.window, |_, window, cx| window.click(id.to_owned(), cx))
            .unwrap();
        self.render(cx);
    }

    fn exists(&self, cx: &mut TestAppContext, id: &str) -> bool {
        cx.update_window(self.window, |_, window, _| {
            window.try_find(id.to_owned()).is_some()
        })
        .unwrap()
    }
}

#[gpui_kit::test]
async fn a_double_click_opens_the_value_to_edit_and_save(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new();
    let script = ws.show_table(cx, Some(&edits), table_columns(), 3);
    ws.finish(cx, &script, 3);

    // The dialog holds the value, with a save button and no reason it can't be edited.
    ws.double_click(cx, Cell::new(0, 1));
    assert!(ws.has_dialog(cx));
    assert_eq!(ws.field(cx, "results-viewer").as_deref(), Some("person 1"));
    assert!(ws.exists(cx, "results-viewer-save"));
    assert_eq!(ws.label(cx, "results-viewer-lock"), None);
    ws.press(cx, "secondary-a");
    ws.type_text(cx, "Ann");
    // Copy value copies the text as edited.
    ws.click(cx, "results-viewer-copy");
    assert_eq!(ws.clipboard(cx).as_deref(), Some("Ann"));
    ws.click(cx, "results-viewer-save");
    assert!(!ws.has_dialog(cx));
    assert_eq!(ws.focused(cx), Some(Area::Results));
    assert_eq!(ws.cell_text(cx, Cell::new(0, 1)).as_deref(), Some("Ann"));
    assert_eq!(ws.label(cx, "results-changes").as_deref(), Some("1 change"));

    // Reopened, it edits the staged value; secondary-enter saves from the keyboard.
    ws.press(cx, "enter");
    assert_eq!(ws.field(cx, "results-viewer").as_deref(), Some("Ann"));
    ws.press(cx, "secondary-a");
    ws.type_text(cx, "Anna");
    ws.press(cx, "secondary-enter");
    assert!(!ws.has_dialog(cx));
    assert_eq!(ws.cell_text(cx, Cell::new(0, 1)).as_deref(), Some("Anna"));

    // Escape closes it without saving.
    ws.double_click(cx, Cell::new(1, 1));
    ws.press(cx, "secondary-a");
    ws.type_text(cx, "Bob");
    ws.press(cx, "escape");
    assert!(!ws.has_dialog(cx));
    assert_eq!(
        ws.cell_text(cx, Cell::new(1, 1)).as_deref(),
        Some("person 2")
    );

    // A NULL opens empty, says so, and what is typed replaces it.
    ws.double_click(cx, Cell::new(2, 1));
    assert_eq!(ws.field(cx, "results-viewer").as_deref(), Some(""));
    assert_eq!(
        ws.label(cx, "results-viewer-null").as_deref(),
        Some("The value is NULL. Text you type replaces it.")
    );
    ws.type_text(cx, "Cy");
    assert_eq!(ws.label(cx, "results-viewer-null"), None);
    ws.press(cx, "secondary-enter");
    assert_eq!(ws.cell_text(cx, Cell::new(2, 1)).as_deref(), Some("Cy"));

    // The change is staged like any other: the review shows its SQL, and nothing ran.
    ws.press(cx, "secondary-s");
    assert!(ws.has_dialog(cx));
    let sql = ws.field(cx, "results-review").unwrap();
    assert!(
        sql.contains(
            "UPDATE public.people SET name = $1 WHERE id = $2 RETURNING id, name;\n-- $1 = 'Anna'"
        ),
        "{sql}"
    );
    assert!(sql.contains("-- $1 = 'Cy'"), "{sql}");
    assert!(edits.applied().is_empty());
}

#[gpui_kit::test]
async fn saving_the_value_unchanged_stages_nothing_and_keeps_json_as_it_is(
    cx: &mut TestAppContext,
) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new();
    let json = r#"{"a": [1, 2]}"#;
    let rows = vec![
        vec![Value::Int4(1), Value::Jsonb(json.into()), Value::Null],
        vec![Value::Int4(2), Value::Null, Value::Null],
    ];
    let script = ws.show_table_rows(cx, Some(&edits), table_columns(), rows);
    ws.finish(cx, &script, 2);

    ws.double_click(cx, Cell::new(0, 1));
    assert_eq!(ws.field(cx, "results-viewer").as_deref(), Some(json));
    ws.click(cx, "results-viewer-save");
    assert!(!ws.has_dialog(cx));
    assert_eq!(ws.focused(cx), Some(Area::Results));
    assert!(ws.set(cx, |set| set.edits().is_empty()));
    assert_eq!(ws.label(cx, "results-changes"), None);

    // A NULL saved still empty stays NULL.
    ws.press(cx, "down enter");
    assert!(ws.has_dialog(cx));
    ws.press(cx, "secondary-enter");
    assert!(!ws.has_dialog(cx));
    assert!(ws.set(cx, |set| set.edits().is_empty()));
}

#[gpui_kit::test]
async fn the_value_of_a_cell_that_cant_be_edited_opens_read_only_with_the_reason(
    cx: &mut TestAppContext,
) {
    let ws = Harness::open(cx).await;

    // A result that can't be edited.
    let edits = FakeEdits::new().with(|state| state.lookup = Lookup::NoKey);
    let script = ws.show_table(cx, Some(&edits), table_columns(), 2);
    ws.finish(cx, &script, 2);
    ws.double_click(cx, Cell::new(0, 1));
    assert!(ws.has_dialog(cx));
    assert_eq!(ws.field(cx, "results-viewer").as_deref(), Some("person 1"));
    assert!(
        ws.label(cx, "results-viewer-lock")
            .unwrap()
            .starts_with("Can't edit: public.people has no primary key")
    );
    assert!(!ws.exists(cx, "results-viewer-save"));
    ws.press(cx, "secondary-a");
    ws.type_text(cx, "Ann");
    ws.press(cx, "secondary-enter");
    assert_eq!(ws.field(cx, "results-viewer").as_deref(), Some("person 1"));
    ws.press(cx, "escape");
    assert!(!ws.has_dialog(cx));
    assert!(ws.set(cx, |set| set.edits().is_empty()));

    // A column of an editable result that can't be written, opened with shift-f2.
    let edits = FakeEdits::new();
    let script = ws.show_table(cx, Some(&edits), table_columns(), 2);
    ws.finish(cx, &script, 2);
    ws.press(cx, "right right shift-f2");
    assert!(ws.has_dialog(cx));
    assert_eq!(ws.field(cx, "results-viewer").as_deref(), Some("PERSON 1"));
    assert_eq!(
        ws.label(cx, "results-viewer-lock").as_deref(),
        Some("This column can't be edited: it is computed, generated or shown twice.")
    );
    assert!(!ws.exists(cx, "results-viewer-save"));
    // Copy value still copies it.
    ws.click(cx, "results-viewer-copy");
    assert_eq!(ws.clipboard(cx).as_deref(), Some("PERSON 1"));
    ws.press(cx, "escape");
    assert!(!ws.has_dialog(cx));

    // A row marked for deletion.
    ws.press(cx, "left delete");
    ws.double_click(cx, Cell::new(0, 1));
    assert_eq!(
        ws.label(cx, "results-viewer-lock").as_deref(),
        Some("This row is marked for deletion. Discard its change to edit it.")
    );
    ws.press(cx, "escape");
    assert!(!ws.has_dialog(cx));
    // f2 says the same, instead of blaming the column.
    ws.press(cx, "f2");
    assert_eq!(ws.panel(cx, |panel, _| panel.editing_cell()), None);
    assert_eq!(ws.notifications(cx), 1);
}

#[gpui_kit::test]
async fn a_value_cut_in_the_dialog_cant_be_saved(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new();
    let long = "x".repeat(crate::results::viewer::VIEWER_MAX_CHARS + 5);
    let rows = vec![vec![Value::Int4(1), Value::Text(long.clone()), Value::Null]];
    let script = ws.show_table_rows(cx, Some(&edits), table_columns(), rows);
    ws.finish(cx, &script, 1);

    ws.double_click(cx, Cell::new(0, 1));
    assert!(ws.has_dialog(cx));
    let shown = ws.field(cx, "results-viewer").unwrap();
    assert_eq!(
        shown.chars().count(),
        crate::results::viewer::VIEWER_MAX_CHARS + 1
    );
    assert!(shown.ends_with('…'));
    assert_eq!(
        ws.label(cx, "results-viewer-lock").as_deref(),
        Some("This value is too long to edit here: saving it would drop the rest.")
    );
    assert!(!ws.exists(cx, "results-viewer-save"));
    ws.press(cx, "secondary-enter");
    ws.click(cx, "results-viewer-copy");
    assert_eq!(ws.clipboard(cx), Some(long));
    ws.press(cx, "escape");
    assert!(!ws.has_dialog(cx));
    assert!(ws.set(cx, |set| set.edits().is_empty()));
}

#[gpui_kit::test]
async fn the_review_shows_the_sql_and_applying_it_saves_the_rows(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new();
    let script = ws.show_table(cx, Some(&edits), table_columns(), 3);
    ws.finish(cx, &script, 3);
    ws.press(cx, "right f2");
    ws.type_text(cx, "Ann");
    ws.press(cx, "enter down down delete");

    // secondary-s shows the exact SQL, keyed by the primary key, before anything runs.
    ws.press(cx, "secondary-s");
    assert!(ws.has_dialog(cx));
    let sql = ws.field(cx, "results-review").unwrap();
    assert_eq!(
        sql,
        "-- Row 3\nDELETE FROM public.people WHERE id = $1;\n-- $1 = '3'\n\n\
         -- Row 1\nUPDATE public.people SET name = $1 WHERE id = $2 RETURNING id, name;\n\
         -- $1 = 'Ann'\n-- $2 = '1'"
    );
    assert_eq!(
        ws.label(cx, "results-review-summary").as_deref(),
        Some("1 row updated, 0 rows inserted, 1 row deleted")
    );
    assert!(
        ws.label(cx, "results-review-note")
            .unwrap()
            .contains("one transaction")
    );
    assert_eq!(ws.label(cx, "results-review-warning"), None);
    assert!(edits.applied().is_empty(), "nothing runs before enter");

    ws.press(cx, "enter");
    assert!(!ws.has_dialog(cx));
    let applied = edits.applied();
    assert_eq!(applied.len(), 1);
    assert!(applied[0].1.commit, "auto-commit commits the changes");
    assert_eq!(ws.status(cx), "Applying changes…");
    // Nothing else is applied meanwhile.
    ws.press(cx, "secondary-s enter");
    assert_eq!(edits.applied().len(), 1);

    edits.reply(Ok(Applied {
        rows: vec![None, Some(vec![Value::Int4(1), Value::Text("Ann".into())])],
        committed: true,
    }));
    ws.render(cx);
    // The grid shows the table as it now is: the deleted row is gone and nothing is staged.
    assert!(ws.set(cx, |set| set.edits().is_empty()));
    assert_eq!(ws.shown_ids(cx), [1, 2]);
    assert_eq!(ws.fetched(cx), 2);
    assert_eq!(ws.cell_text(cx, Cell::new(0, 1)).as_deref(), Some("Ann"));
    assert_eq!(ws.status(cx), "2 rows in 12 ms");
    assert_eq!(ws.label(cx, "results-changes"), None);
    assert_eq!(ws.focused(cx), Some(Area::Results));
}

#[gpui_kit::test]
async fn a_failing_change_names_its_row_and_keeps_every_change(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new().with(|state| {
        state.session = Some(SessionStatus {
            transaction: TransactionState::InTransaction,
            auto_commit: true,
        });
    });
    let script = ws.show_table(cx, Some(&edits), table_columns(), 4);
    ws.finish(cx, &script, 4);
    ws.press(cx, "right f2");
    ws.type_text(cx, "Ann");
    ws.press(cx, "enter down down f2");
    ws.type_text(cx, "Cy");
    ws.press(cx, "enter alt-n");
    ws.press(cx, "secondary-s");
    assert!(
        ws.label(cx, "results-review-note")
            .unwrap()
            .contains("savepoint")
    );
    ws.press(cx, "enter");
    // The second statement, the update of row 3, fails.
    edits.reply(Err(EditFailure {
        statement: Some(1),
        error: EditError::RowNotFound,
    }));
    ws.render(cx);
    assert_eq!(
        ws.label(cx, "results-error").as_deref(),
        Some("Row 3 failed, nothing was saved: The row no longer exists, or its key changed.")
    );
    assert_eq!(ws.cursor(cx), Cell::new(2, 0), "the cursor is on the row");
    assert_eq!(
        ws.counts(cx),
        sextant_core::edit::EditCounts {
            updated: 2,
            inserted: 1,
            deleted: 0
        }
    );
    // Fixing the row clears the error.
    assert!(!ws.has_dialog(cx));
    assert_eq!(ws.focused(cx), Some(Area::Results));
    ws.press(cx, "f2");
    ws.type_text(cx, "Di");
    ws.press(cx, "enter");
    assert_eq!(ws.label(cx, "results-error"), None);
}

#[gpui_kit::test]
async fn applying_waits_for_the_query_and_can_be_canceled(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new().with(|state| {
        state.profile.environment = Some(Environment::Production);
    });
    let script = ws.show_table(cx, Some(&edits), table_columns(), 2);
    ws.press(cx, "delete secondary-s");
    // On production, the review warns, and says how many rows go.
    assert_eq!(
        ws.label(cx, "results-review-warning").as_deref(),
        Some("Shop is a production connection, and 1 row will be deleted.")
    );
    // The query still holds the session.
    ws.press(cx, "enter");
    assert!(edits.applied().is_empty());
    assert_eq!(ws.notifications(cx), 1);

    ws.finish(cx, &script, 2);
    ws.press(cx, "secondary-s enter");
    assert_eq!(edits.applied().len(), 1);
    // escape cancels applying, with a cancel request to the server.
    ws.press(cx, "escape");
    assert!(edits.0.borrow().canceled);
    edits.reply(Err(EditFailure {
        statement: None,
        error: EditError::Query(QueryError::Canceled),
    }));
    ws.render(cx);
    assert_eq!(
        ws.label(cx, "results-error").as_deref(),
        Some("The changes were not saved: The query was canceled.")
    );
    assert_eq!(ws.counts(cx).deleted, 1);
}

#[gpui_kit::test]
async fn results_that_cant_be_edited_say_why(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let reason = |ws: &Harness, cx: &mut TestAppContext| ws.label(cx, "results-read-only");

    // Columns that don't come from a table.
    let edits = FakeEdits::new();
    let script = ws.show_table(cx, Some(&edits), people_columns(), 2);
    ws.finish(cx, &script, 2);
    assert_eq!(
        reason(&ws, cx).as_deref(),
        Some("No column of these results comes straight from a table.")
    );
    ws.press(cx, "f2 delete alt-n secondary-s");
    assert!(ws.set(cx, |set| set.edits().is_empty()));
    assert_eq!(ws.panel(cx, |panel, _| panel.editing_cell()), None);
    assert!(!ws.has_dialog(cx));
    assert_eq!(ws.notifications(cx), 4);

    // A table without a key.
    let edits = FakeEdits::new().with(|state| state.lookup = Lookup::NoKey);
    let script = ws.show_table(cx, Some(&edits), table_columns(), 2);
    ws.finish(cx, &script, 2);
    assert!(
        reason(&ws, cx)
            .unwrap()
            .starts_with("public.people has no primary key")
    );

    // A read-only connection.
    let edits = FakeEdits::new().with(|state| state.profile.read_only = true);
    let script = ws.show_table(cx, Some(&edits), table_columns(), 2);
    ws.finish(cx, &script, 2);
    assert_eq!(
        reason(&ws, cx).as_deref(),
        Some("The connection is read-only.")
    );

    // The lookup fails.
    let edits = FakeEdits::new().with(|state| state.lookup = Lookup::Fails);
    let script = ws.show_table(cx, Some(&edits), table_columns(), 2);
    ws.finish(cx, &script, 2);
    assert_eq!(
        reason(&ws, cx).as_deref(),
        Some("The table could not be looked up: The connection to the server was lost.")
    );

    // Results shown without a connection.
    let script = ws.show_table(cx, None, table_columns(), 2);
    ws.finish(cx, &script, 2);
    assert_eq!(
        reason(&ws, cx).as_deref(),
        Some("These results were not run on a connection that can save changes.")
    );
}

#[gpui_kit::test]
async fn changes_not_applied_are_counted_and_reviewed_across_results(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new();
    // Two results of the same table: the script's first statement is already sent.
    let script = ws.show_table(cx, Some(&edits), table_columns(), 2);
    script.send(Event::Finished {
        statement: 0,
        result: done(2, 2),
    });
    script.send(Event::Started { statement: 1 });
    script.send(Event::Columns {
        statement: 1,
        columns: table_columns(),
    });
    script.send(Event::Rows {
        statement: 1,
        rows: table_people(1, 3),
    });
    script.send(Event::Finished {
        statement: 1,
        result: done(3, 3),
    });
    script.send(Event::Ended(Outcome::Completed));
    ws.render(cx);
    assert_eq!(ws.panel(cx, |panel, _| panel.result_count()), 2);
    assert_eq!(ws.panel(cx, |panel, cx| panel.staged_changes(cx)), 0);

    // Nothing to review: nothing opens.
    let panel = ws.panel.clone();
    let review_staged = |cx: &mut TestAppContext| {
        cx.update_window(ws.window, |_, window, cx| {
            panel.update(cx, |panel, cx| panel.review_staged_changes(window, cx))
        })
        .unwrap();
        ws.render(cx);
    };
    review_staged(cx);
    assert!(!ws.has_dialog(cx));

    // A change in the second result, and two in the first, count three rows.
    ws.press(cx, "alt-pagedown");
    assert_eq!(ws.panel(cx, |panel, _| panel.active_result()), Some(1));
    ws.press(cx, "right f2");
    ws.type_text(cx, "Ann");
    ws.press(cx, "enter");
    ws.press(cx, "alt-pageup");
    ws.press(cx, "delete down delete");
    assert_eq!(ws.panel(cx, |panel, cx| panel.staged_changes(cx)), 3);

    // Once the first result's changes are discarded, the review shows the second one's.
    ws.press(cx, "alt-shift-z");
    assert_eq!(ws.panel(cx, |panel, cx| panel.staged_changes(cx)), 1);
    review_staged(cx);
    assert_eq!(ws.panel(cx, |panel, _| panel.active_result()), Some(1));
    assert!(ws.has_dialog(cx));
    assert_eq!(
        ws.label(cx, "results-review-summary").as_deref(),
        Some("1 row updated, 0 rows inserted, 0 rows deleted")
    );
}

/// The labels of `mood`, in their sort order.
fn moods() -> Vec<String> {
    ["sad", "ok", "happy", "so so"].map(String::from).to_vec()
}

/// The columns of `people` with `name` of the enum type `mood`, then a computed one.
fn mood_columns() -> Arc<[Column]> {
    let mut columns = table_columns().to_vec();
    columns[1].type_name = "mood".into();
    columns[1].enum_labels = Some(moods());
    columns.into()
}

fn mood_rows() -> Vec<Row> {
    let row = |id: i32, mood: Option<&str>| {
        let mood = mood.map_or(Value::Null, |mood| Value::Enum(mood.into()));
        vec![Value::Int4(id), mood, Value::Null]
    };
    vec![row(1, Some("ok")), row(2, None), row(3, Some("happy"))]
}

impl Harness {
    /// The labels the enum picker lists, and the one highlighted. `None` when it isn't open.
    fn picker(&self, cx: &mut TestAppContext) -> Option<(Vec<String>, Option<String>)> {
        cx.update_window(self.window, |_, window, _| {
            window.try_find("results-enum-picker".to_owned())?;
            let options: Vec<(String, bool)> = window
                .within("results-enum-picker".to_owned())
                .elements()
                .into_iter()
                .filter(|element| element.role() == Some(gpui_kit::Role::ListBoxOption))
                .filter_map(|element| {
                    let label = element.label()?.to_owned();
                    Some((label, element.selected() == Some(true)))
                })
                .collect();
            let highlighted = options
                .iter()
                .find(|(_, selected)| *selected)
                .map(|(label, _)| label.clone());
            Some((
                options.into_iter().map(|(label, _)| label).collect(),
                highlighted,
            ))
        })
        .unwrap()
    }

    fn staged_at(&self, cx: &mut TestAppContext, cell: Cell) -> Option<StagedCell> {
        self.set(cx, |set| set.staged(cell))
    }
}

fn listed(labels: &[&str], highlighted: Option<&str>) -> Option<(Vec<String>, Option<String>)> {
    Some((
        labels.iter().map(|label| (*label).to_owned()).collect(),
        highlighted.map(str::to_owned),
    ))
}

#[gpui_kit::test]
async fn an_enum_cell_is_edited_by_picking_one_of_its_labels(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new();
    let script = ws.show_table_rows(cx, Some(&edits), mood_columns(), mood_rows());
    ws.finish(cx, &script, 3);

    // f2 lists the labels in their sort order, with the cell's value highlighted; no text
    // editor opens.
    ws.press(cx, "right f2");
    assert!(ws.has_dialog(cx));
    assert_eq!(ws.panel(cx, |panel, _| panel.editing_cell()), None);
    assert_eq!(
        ws.picker(cx),
        listed(&["sad", "ok", "happy", "so so"], Some("ok"))
    );
    assert_eq!(
        ws.label(cx, "results-enum-picker-empty"),
        None,
        "labels are listed"
    );

    // down and enter pick the next label, which is staged like any edit.
    ws.press(cx, "down enter");
    assert!(!ws.has_dialog(cx));
    assert_eq!(ws.focused(cx), Some(Area::Results));
    assert_eq!(
        ws.staged_at(cx, Cell::new(0, 1)),
        Some(StagedCell::Value(NewValue::Text("happy".into())))
    );
    assert_eq!(ws.cell_text(cx, Cell::new(0, 1)).as_deref(), Some("happy"));

    // The staged label is the one highlighted next time; picking it again stages nothing new.
    ws.press(cx, "f2");
    assert_eq!(
        ws.picker(cx),
        listed(&["sad", "ok", "happy", "so so"], Some("happy"))
    );
    ws.press(cx, "enter");
    assert!(!ws.has_dialog(cx));
    assert_eq!(ws.counts(cx).total(), 1);

    // Picking the value a cell was fetched with stages nothing.
    ws.press(cx, "down down f2");
    assert_eq!(ws.cursor(cx), Cell::new(2, 1));
    ws.press(cx, "enter");
    assert_eq!(ws.counts(cx).total(), 1);
    assert_eq!(ws.staged_at(cx, Cell::new(2, 1)), None);

    // The review shows the picked label as the new value.
    ws.press(cx, "secondary-s");
    assert!(ws.has_dialog(cx));
    assert_eq!(
        ws.field(cx, "results-review").as_deref(),
        Some(
            "-- Row 1\nUPDATE public.people SET name = $1 WHERE id = $2 RETURNING id, name;\n\
             -- $1 = 'happy'\n-- $2 = '1'"
        )
    );
    ws.press(cx, "escape");
    assert!(!ws.has_dialog(cx));
}

#[gpui_kit::test]
async fn typing_filters_the_labels_and_escape_leaves_the_cell_as_it_was(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new();
    let script = ws.show_table_rows(cx, Some(&edits), mood_columns(), mood_rows());
    ws.finish(cx, &script, 3);

    // A NULL cell holds no label: the first one is highlighted.
    ws.press(cx, "right down f2");
    assert_eq!(
        ws.picker(cx),
        listed(&["sad", "ok", "happy", "so so"], Some("sad"))
    );
    // Typing keeps the labels that have what is typed, in their order.
    ws.type_text(cx, "S");
    assert_eq!(ws.picker(cx), listed(&["sad", "so so"], Some("sad")));
    ws.type_text(cx, "o");
    assert_eq!(ws.picker(cx), listed(&["so so"], Some("so so")));
    // Nothing that matches: no free text can be staged.
    ws.type_text(cx, "zzz");
    assert_eq!(ws.picker(cx), listed(&[], None));
    assert_eq!(
        ws.label(cx, "results-enum-picker-empty").as_deref(),
        Some("No matching labels")
    );
    ws.press(cx, "enter");
    assert!(
        ws.has_dialog(cx),
        "enter with nothing to pick keeps the picker"
    );
    assert!(ws.set(cx, |set| set.edits().is_empty()));

    // escape clears what was typed, then closes the picker without changing the cell.
    ws.press(cx, "escape");
    assert_eq!(
        ws.picker(cx),
        listed(&["sad", "ok", "happy", "so so"], Some("sad"))
    );
    ws.press(cx, "down escape");
    assert!(!ws.has_dialog(cx));
    assert_eq!(ws.focused(cx), Some(Area::Results));
    assert!(ws.set(cx, |set| set.edits().is_empty()));
    assert_eq!(ws.cell_text(cx, Cell::new(1, 1)).as_deref(), Some("NULL"));

    // A filtered pick stages the label picked.
    ws.press(cx, "f2");
    ws.type_text(cx, "hap");
    ws.press(cx, "enter");
    assert_eq!(
        ws.staged_at(cx, Cell::new(1, 1)),
        Some(StagedCell::Value(NewValue::Text("happy".into())))
    );
    // NULL is still set with its own command.
    ws.press(cx, "shift-delete");
    assert_eq!(ws.cell_text(cx, Cell::new(1, 1)).as_deref(), Some("NULL"));
    assert!(ws.set(cx, |set| set.edits().is_empty()));
}

#[gpui_kit::test]
async fn the_value_dialog_and_new_rows_pick_enum_labels_too(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new();
    let script = ws.show_table_rows(cx, Some(&edits), mood_columns(), mood_rows());
    ws.finish(cx, &script, 3);

    // shift-f2 and a double-click open the picker on an enum cell, not the text dialog.
    ws.press(cx, "right shift-f2");
    assert!(!ws.exists(cx, "results-viewer"));
    assert_eq!(
        ws.picker(cx),
        listed(&["sad", "ok", "happy", "so so"], Some("ok"))
    );
    ws.press(cx, "up enter");
    assert_eq!(
        ws.staged_at(cx, Cell::new(0, 1)),
        Some(StagedCell::Value(NewValue::Text("sad".into())))
    );
    ws.double_click(cx, Cell::new(2, 1));
    assert_eq!(
        ws.picker(cx),
        listed(&["sad", "ok", "happy", "so so"], Some("happy"))
    );
    ws.press(cx, "escape");
    assert!(!ws.has_dialog(cx));
    assert_eq!(ws.counts(cx).total(), 1);

    // Other columns keep their editors.
    ws.press(cx, "left shift-f2");
    assert!(ws.exists(cx, "results-viewer"));
    assert_eq!(ws.picker(cx), None);
    ws.press(cx, "escape");

    // A new row's enum cell picks a label too; left alone, it keeps the column's default.
    ws.press(cx, "alt-n");
    assert_eq!(ws.cursor(cx), Cell::new(3, 0));
    ws.press(cx, "f2");
    ws.type_text(cx, "4");
    ws.press(cx, "enter right f2");
    assert_eq!(
        ws.picker(cx),
        listed(&["sad", "ok", "happy", "so so"], Some("sad"))
    );
    ws.press(cx, "down down enter");
    assert_eq!(
        ws.staged_at(cx, Cell::new(3, 1)),
        Some(StagedCell::Value(NewValue::Text("happy".into())))
    );
    ws.press(cx, "alt-n right f2 escape");
    assert_eq!(ws.staged_at(cx, Cell::new(4, 1)), Some(StagedCell::Default));
    assert_eq!(
        ws.cell_text(cx, Cell::new(4, 1)).as_deref(),
        Some("DEFAULT")
    );
}

#[gpui_kit::test]
async fn an_enum_cell_that_cant_be_edited_opens_the_value_read_only(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let edits = FakeEdits::new().with(|state| state.profile.read_only = true);
    let script = ws.show_table_rows(cx, Some(&edits), mood_columns(), mood_rows());
    ws.finish(cx, &script, 3);

    ws.press(cx, "right shift-f2");
    assert!(ws.exists(cx, "results-viewer"));
    assert_eq!(ws.picker(cx), None);
    assert_eq!(ws.field(cx, "results-viewer").as_deref(), Some("ok"));
    ws.press(cx, "escape f2");
    assert_eq!(ws.picker(cx), None);
    assert!(!ws.has_dialog(cx));
}
