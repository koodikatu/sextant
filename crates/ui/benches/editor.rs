//! The SQL editor's hot path on a 10,000-line script: highlighting after an edit, and a
//! keystroke from input to the next drawn frame. The budget for the second is 16 ms
//! (`docs/development-rules.md`). Run with
//! `cargo bench -p sextant-ui --features bench --bench editor`.

#![allow(missing_docs, clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;
use std::path::PathBuf;

use criterion::{Criterion, criterion_group, criterion_main};
use gpui_kit::base::Root;
use gpui_kit::base::input::{InputEdit, Point, Rope};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Focusable as _, TestAppContext, TestDispatcher};
use sextant_store::script;
use sextant_ui::sql_editor::{SqlEditor, SqlHighlighter};

const LINES: usize = 10_000;

/// A script of [`LINES`] lines that mixes everything the highlighter handles: functions with
/// dollar-quoted bodies, comments, strings, casts and plain queries.
fn script() -> String {
    let block = r#"-- Totals per customer, refreshed nightly
CREATE OR REPLACE FUNCTION shop.total(p_customer int) RETURNS numeric
LANGUAGE plpgsql AS $body$
DECLARE result numeric := 0;
BEGIN
  SELECT sum(o.amount)::numeric(12, 2) INTO result
  FROM "Orders" o WHERE o.customer = p_customer AND o.note <> 'it''s /* not */ a comment';
  RETURN result;
END
$body$;
/* A block comment
   over two lines */
SELECT c.id, c.name, E'tab\t', 1_000, .5e-3, $1 FROM customers c WHERE c.id = 42;
UPDATE customers SET name = upper(name) WHERE id IN (SELECT id FROM inactive);
"#;
    let lines_per_block = block.lines().count();
    block
        .repeat(LINES / lines_per_block + 1)
        .lines()
        .take(LINES)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The byte offset of the start of `line` in `text`.
fn line_start(text: &str, line: usize) -> usize {
    text.match_indices('\n')
        .nth(line - 1)
        .map_or(0, |(at, _)| at + 1)
}

/// Inserting `inserted` at byte `at` of an ASCII text.
fn insertion(at: usize, inserted: &str) -> InputEdit {
    InputEdit {
        start_byte: at,
        old_end_byte: at,
        new_end_byte: at + inserted.len(),
        start_position: Point::new(0, 0),
        old_end_position: Point::new(0, 0),
        new_end_position: Point::new(0, 0),
    }
}

/// Removing bytes `at..at + len` of an ASCII text.
fn removal(at: usize, len: usize) -> InputEdit {
    InputEdit {
        start_byte: at,
        old_end_byte: at + len,
        new_end_byte: at,
        start_position: Point::new(0, 0),
        old_end_position: Point::new(0, 0),
        new_end_position: Point::new(0, 0),
    }
}

fn highlighting(c: &mut Criterion) {
    let text = script();
    let mut group = c.benchmark_group("highlight 10k lines");

    group.bench_function("lex everything (open a file)", |b| {
        let rope = Rope::from_str(&text);
        b.iter(|| {
            let mut highlighter = SqlHighlighter::new();
            highlighter.apply(None, black_box(&rope));
            highlighter
        });
    });

    // Typing a quote in the middle of the script changes how the rest of it lexes, the worst
    // case for an edit; typing it again restores it. Then the visible lines are highlighted.
    group.bench_function("type a quote, then highlight 60 lines", |b| {
        let mut rope = Rope::from_str(&text);
        let mut highlighter = SqlHighlighter::new();
        highlighter.apply(None, &rope);
        let at = line_start(&text, LINES / 2);
        let visible = at..line_start(&text, LINES / 2 + 60);
        let mut inserted = false;
        b.iter(|| {
            let edit = if inserted {
                rope.remove(at..at + 1);
                removal(at, 1)
            } else {
                rope.insert(at, "'");
                insertion(at, "'")
            };
            inserted = !inserted;
            highlighter.apply(Some(&edit), &rope);
            black_box(highlighter.highlights(&visible))
        });
    });

    // An edit that changes nothing beyond its token: the common case while typing.
    group.bench_function("type a letter, then highlight 60 lines", |b| {
        let mut rope = Rope::from_str(&text);
        let mut highlighter = SqlHighlighter::new();
        highlighter.apply(None, &rope);
        let at = line_start(&text, LINES / 2) + 3;
        let visible = at..line_start(&text, LINES / 2 + 60);
        let mut inserted = false;
        b.iter(|| {
            let edit = if inserted {
                rope.remove(at..at + 1);
                removal(at, 1)
            } else {
                rope.insert(at, "x");
                insertion(at, "x")
            };
            inserted = !inserted;
            highlighter.apply(Some(&edit), &rope);
            black_box(highlighter.highlights(&visible))
        });
    });
    group.finish();
}

/// A keystroke typed into an editor holding the script, through to the next frame, with the
/// platform's real text shaping.
fn keystroke_to_frame(c: &mut Criterion) {
    let text_system = gpui_kit::platform::current_platform(true).text_system();
    let mut cx = TestAppContext::build_with_text_system(TestDispatcher::new(0), None, text_system);
    cx.update(sextant_ui::init);
    let loaded = script::decode(script().into_bytes()).unwrap();
    let mut editor = None;
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| SqlEditor::for_file(PathBuf::from("bench.sql"), loaded, window, cx));
        editor = Some(view.clone());
        Root::new(view, window, cx)
    });
    let editor = editor.unwrap();
    let render = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
    };
    cx.update_window(window.into(), |_, window, cx| {
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    })
    .unwrap();
    render(&mut cx);

    // Put the caret in the middle of the script, in view.
    let state = editor.read_with(&cx, |editor, _| editor.editor().clone());
    cx.update_window(window.into(), |_, _, cx| {
        state.update(cx, |state, cx| {
            let at = line_start(&state.value(), LINES / 2);
            state.set_selected_range(at..at, cx);
        });
    })
    .unwrap();
    render(&mut cx);

    let mut group = c.benchmark_group("editor 10k lines");
    group.bench_function("keystroke to frame", |b| {
        let mut forward = true;
        b.iter(|| {
            if forward {
                cx.simulate_input(window.into(), "x");
            } else {
                cx.simulate_keystrokes(window.into(), "backspace");
            }
            forward = !forward;
            render(&mut cx);
        });
    });
    group.finish();
    // Each letter typed was removed again, except perhaps the last.
    let len = state.read_with(&cx, |state, _| state.value().len());
    assert!(len == script().len() || len == script().len() + 1);
}

criterion_group!(benches, highlighting, keystroke_to_frame);
criterion_main!(benches);
