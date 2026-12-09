//! UI tests of exporting results: the dialog driven through the keyboard and its model, the
//! export's progress in the results header, canceling it, and the notification at the end.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::{Entity, TestAppContext};
use sextant_core::results::{ExportFormat, JsonStyle};
use sextant_pg::sql::Script as SqlScript;

use super::*;
use crate::results::export::{
    ExportDialog, ExportEnd, ExportFailure, ExportRows, FormatKind, Rerun,
};

/// The statements an export ran again, with the scripted query standing in for each.
type Reruns = Rc<RefCell<Vec<(String, Script)>>>;

impl Harness {
    /// Lets exports run the statement `sql` of the script shown again. Each run is a
    /// scripted query the test feeds.
    fn allow_rerun(&self, cx: &mut TestAppContext, sql: &str) -> Reruns {
        let reruns: Reruns = Rc::default();
        let recorded = reruns.clone();
        let rerun: Rerun = Rc::new(move |script: SqlScript, _| {
            let query = Script::default();
            recorded
                .borrow_mut()
                .push((script.text().to_owned(), query.clone()));
            let events: Box<dyn ScriptEvents> = Box::new(query);
            Some(events)
        });
        let script = SqlScript::new(sql);
        self.panel
            .update(cx, |panel, _| panel.set_rerun(script, rerun));
        reruns
    }

    fn open_export(&self, cx: &mut TestAppContext) -> Option<Entity<ExportDialog>> {
        let panel = self.panel.clone();
        let dialog = cx
            .update_window(self.window, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.open_export(window, cx))
            })
            .unwrap();
        self.render(cx);
        dialog
    }

    fn update_dialog(
        &self,
        cx: &mut TestAppContext,
        dialog: &Entity<ExportDialog>,
        f: impl FnOnce(&mut ExportDialog, &mut gpui_kit::Window, &mut gpui_kit::Context<ExportDialog>),
    ) {
        cx.update_window(self.window, |_, window, cx| {
            dialog.update(cx, |dialog, cx| f(dialog, window, cx))
        })
        .unwrap();
        self.render(cx);
    }

    fn dialog_open(&self, cx: &mut TestAppContext) -> bool {
        cx.update_window(self.window, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    }

    fn notifications(&self, cx: &mut TestAppContext) -> usize {
        cx.update_window(self.window, |_, window, cx| window.notifications(cx).len())
            .unwrap()
    }

    fn export_status(&self, cx: &mut TestAppContext) -> Option<String> {
        let status = self.panel(cx, |panel, cx| {
            panel.export_status(cx).map(|status| status.to_string())
        });
        let drawn = cx
            .update_window(self.window, |_, window, _| {
                window
                    .try_find("results-export-status")
                    .and_then(|element| element.label().map(String::from))
            })
            .unwrap();
        assert_eq!(drawn, status, "the header shows the export's progress");
        status
    }

    fn last_export(&self, cx: &mut TestAppContext) -> Option<(PathBuf, ExportEnd)> {
        self.panel(cx, |panel, _| {
            panel
                .last_export()
                .map(|(path, end)| (path.to_path_buf(), end.clone()))
        })
    }

    fn drawn_text(&self, cx: &mut TestAppContext, id: &'static str) -> Option<String> {
        cx.update_window(self.window, |_, window, _| {
            window
                .try_find(id)
                .and_then(|element| element.label().map(String::from))
        })
        .unwrap()
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// The events of a query returning `rows` people at once.
fn send_people(query: &Script, rows: i32) {
    query.send(Event::Started { statement: 0 });
    query.send(Event::Columns {
        statement: 0,
        columns: people_columns(),
    });
    query.send(Event::Rows {
        statement: 0,
        rows: people(1, rows),
    });
}

#[gpui_kit::test]
async fn the_shortcut_exports_the_rows_fetched_to_the_file_typed(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 3);
    ws.finish(cx, &script, 3);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("people.csv");

    // Exporting works from anywhere in the workspace, also from the editor.
    ws.press(cx, "secondary-2");
    ws.press(cx, "secondary-shift-e");
    assert!(ws.dialog_open(cx));
    assert!(
        !ws.is_drawn(cx, "results-export-rows-all".into()),
        "every row was fetched: there is no choice of rows"
    );
    // The file field has the focus: replace it, and Enter exports.
    ws.press(cx, "secondary-a");
    cx.simulate_input(ws.window, path.to_str().unwrap());
    ws.render(cx);
    ws.press(cx, "enter");
    assert!(!ws.dialog_open(cx));

    assert_eq!(read(&path), "id,name\r\n1,person 1\r\n2,person 2\r\n3,\r\n");
    assert_eq!(
        ws.last_export(cx),
        Some((path.clone(), ExportEnd::Done { rows: 3 }))
    );
    assert!(!ws.panel(cx, |panel, _| panel.is_exporting()));
    assert_eq!(ws.export_status(cx), None);
    assert_eq!(
        ws.notifications(cx),
        1,
        "a notification says where the file is"
    );

    // The next export starts from these choices, in the same folder.
    let choices = ws.panel(cx, |panel, _| panel.export_choices().clone());
    assert_eq!(choices.directory.as_deref(), Some(folder.path()));
    let dialog = ws.open_export(cx).unwrap();
    let suggested = dialog.read_with(cx, |dialog, _| dialog.form().path().to_owned());
    assert_eq!(Path::new(&suggested), folder.path().join("results.csv"));
}

#[gpui_kit::test]
async fn the_dialog_switches_formats_and_writes_json(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 2);
    ws.finish(cx, &script, 2);
    let folder = tempfile::tempdir().unwrap();
    let dialog = ws.open_export(cx).unwrap();
    let path = folder.path().join("people.csv");
    ws.update_dialog(cx, &dialog, |dialog, window, cx| {
        dialog.set_path(&path, window, cx);
        dialog.set_kind(FormatKind::Json, window, cx);
        dialog.set_json(JsonStyle::Lines, window, cx);
    });
    let json = folder.path().join("people.jsonl");
    let typed = dialog.read_with(cx, |dialog, _| dialog.form().path().to_owned());
    assert_eq!(Path::new(&typed), json, "the extension follows the format");
    ws.press(cx, "enter");
    assert_eq!(
        read(&json),
        "{\"id\": 1, \"name\": \"person 1\"}\n{\"id\": 2, \"name\": \"person 2\"}\n"
    );
}

#[gpui_kit::test]
async fn browse_takes_the_file_from_the_save_dialog(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 1);
    ws.finish(cx, &script, 1);
    let dialog = ws.open_export(cx).unwrap();
    ws.update_dialog(cx, &dialog, |dialog, window, cx| dialog.browse(window, cx));
    assert!(cx.did_prompt_for_new_path());
    let chosen = PathBuf::from("/exports/chosen.csv");
    let answer = chosen.clone();
    cx.simulate_new_path_selection(move |_| Some(answer));
    ws.render(cx);
    let path = dialog.read_with(cx, |dialog, _| dialog.form().path().to_owned());
    assert_eq!(Path::new(&path), chosen);
}

#[gpui_kit::test]
async fn exporting_all_rows_runs_the_query_again_and_shows_progress(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.panel.update(cx, |panel, _| panel.set_fetch_limit(2));
    let script = ws.stream_people(cx, 5);
    assert!(ws.panel(cx, |panel, _| panel.is_paused()));
    let reruns = ws.allow_rerun(cx, "SELECT * FROM people");

    let dialog = ws.open_export(cx).unwrap();
    let form = dialog.read_with(cx, |dialog, _| dialog.form().clone());
    assert_eq!(form.rows(), ExportRows::All, "more rows are waiting");
    assert_eq!(form.table(), "people");
    assert!(form.path().ends_with("people.csv"));
    assert!(ws.is_drawn(cx, "results-export-rows-all".into()));

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("all.sql");
    ws.update_dialog(cx, &dialog, |dialog, window, cx| {
        dialog.set_kind(FormatKind::Insert, window, cx);
        dialog.set_path(&path, window, cx);
        dialog.submit(window, cx);
    });
    assert!(!ws.dialog_open(cx));
    assert!(
        script.canceled(),
        "the paused query frees the session first"
    );
    assert_eq!(reruns.borrow().len(), 1);
    assert_eq!(reruns.borrow()[0].0, "SELECT * FROM people");
    assert_eq!(ws.export_status(cx).as_deref(), Some("Exporting… 0 rows"));

    // A second export waits for this one.
    assert!(ws.open_export(cx).is_none());
    assert_eq!(ws.notifications(cx), 1);

    let query = reruns.borrow()[0].1.clone();
    send_people(&query, 5);
    ws.render(cx);
    assert_eq!(ws.export_status(cx).as_deref(), Some("Exporting… 5 rows"));
    query.send(Event::Finished {
        statement: 0,
        result: done(5, 5),
    });
    query.send(Event::Ended(Outcome::Completed));
    ws.render(cx);
    assert_eq!(
        ws.last_export(cx),
        Some((path.clone(), ExportEnd::Done { rows: 5 }))
    );
    let sql = read(&path);
    assert!(sql.starts_with("INSERT INTO people (id, name) VALUES\n(1, 'person 1'),\n"));
    assert!(sql.ends_with("(5, 'person 5');\n"));
    assert_eq!(ws.export_status(cx), None);
}

#[gpui_kit::test]
async fn escape_cancels_the_export_and_removes_its_file(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.panel.update(cx, |panel, _| panel.set_fetch_limit(2));
    let _script = ws.stream_people(cx, 5);
    let reruns = ws.allow_rerun(cx, "TABLE people");
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("people.csv");
    let dialog = ws.open_export(cx).unwrap();
    ws.update_dialog(cx, &dialog, |dialog, window, cx| {
        dialog.set_path(&path, window, cx);
        dialog.submit(window, cx);
    });
    let query = reruns.borrow()[0].1.clone();
    send_people(&query, 3);
    ws.render(cx);
    assert!(path.exists());

    ws.press(cx, "escape");
    assert!(
        query.canceled(),
        "the query running for the export gets a cancel request"
    );
    assert_eq!(
        ws.export_status(cx).as_deref(),
        Some("Canceling the export…")
    );
    query.send(Event::Ended(Outcome::Canceled));
    ws.render(cx);
    assert_eq!(
        ws.last_export(cx),
        Some((path.clone(), ExportEnd::Canceled))
    );
    assert!(!path.exists(), "the partly written file is removed");
    // Nothing is left to cancel: escape goes on.
    assert!(!ws.panel.update(cx, |panel, cx| panel.cancel_export(cx)));
}

#[gpui_kit::test]
async fn a_statement_that_may_write_exports_only_its_fetched_rows(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.panel.update(cx, |panel, _| panel.set_fetch_limit(2));
    let _script = ws.stream_people(cx, 5);
    let reruns = ws.allow_rerun(cx, "DELETE FROM people RETURNING *");
    let dialog = ws.open_export(cx).unwrap();
    let form = dialog.read_with(cx, |dialog, _| dialog.form().clone());
    assert_eq!(form.rows(), ExportRows::Fetched);
    assert!(!form.info().can_rerun);
    assert!(
        ws.drawn_text(cx, "results-export-no-rerun")
            .is_some_and(|note| note.contains("may change data"))
    );

    // INSERT statements need a table, which this statement doesn't name.
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("people.sql");
    ws.update_dialog(cx, &dialog, |dialog, window, cx| {
        dialog.set_rows(ExportRows::All, cx);
        dialog.set_kind(FormatKind::Insert, window, cx);
        dialog.set_path(&path, window, cx);
        dialog.submit(window, cx);
    });
    assert!(ws.dialog_open(cx), "the problem keeps the dialog open");
    assert_eq!(
        ws.drawn_text(cx, "results-export-problem").as_deref(),
        Some("Enter the table the INSERT statements insert into.")
    );
    // The field with the problem has the focus.
    cx.simulate_input(ws.window, "people_copy");
    ws.render(cx);
    let table = dialog.read_with(cx, |dialog, _| dialog.form().table().to_owned());
    assert_eq!(table, "people_copy");
    ws.update_dialog(cx, &dialog, |dialog, window, cx| dialog.submit(window, cx));
    assert!(!ws.dialog_open(cx));
    assert!(reruns.borrow().is_empty(), "the statement didn't run again");
    assert_eq!(
        read(&path),
        "INSERT INTO people_copy (id, name) VALUES\n(1, 'person 1'),\n(2, 'person 2');\n"
    );
}

#[gpui_kit::test]
async fn a_file_that_cannot_be_written_fails_the_export(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    let script = ws.stream_people(cx, 2);
    ws.finish(cx, &script, 2);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("missing").join("people.csv");
    let request = crate::results::export::ExportRequest {
        format: ExportFormat::Json(JsonStyle::Array),
        path: path.clone(),
        rows: ExportRows::Fetched,
    };
    let panel = ws.panel.clone();
    let started = cx
        .update_window(ws.window, |_, window, cx| {
            panel.update(cx, |panel, cx| panel.start_export(request, window, cx))
        })
        .unwrap();
    assert!(started);
    ws.render(cx);
    let (failed, end) = ws.last_export(cx).unwrap();
    assert_eq!(failed, path);
    assert!(matches!(end, ExportEnd::Failed(ExportFailure::Write(_))));
    assert_eq!(ws.notifications(cx), 1);
    assert!(!folder.path().join("missing").exists());
}

#[gpui_kit::test]
async fn without_results_there_is_nothing_to_export(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.press(cx, "secondary-shift-e");
    assert!(!ws.dialog_open(cx));
    assert_eq!(ws.notifications(cx), 1, "a notification says why");
    assert!(ws.panel(cx, |panel, cx| panel.export_info(cx)).is_none());
    // Canceling an export that doesn't run does nothing.
    ws.press(cx, "secondary-3");
    ws.press(cx, "escape");
    assert_eq!(ws.last_export(cx), None);
}
