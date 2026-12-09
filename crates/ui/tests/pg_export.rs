//! Exporting results against a real server: a result with a value of every type, special
//! values included, is exported with the query run again, and PostgreSQL reads the `INSERT`
//! statements and the CSV file back to identical rows. Runs against every supported major
//! version.

// The harness's helpers aren't tests themselves, but a failure in them is a test failure.
#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::path::Path;

use futures_util::{SinkExt as _, StreamExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext};
use sextant_core::results::{CsvOptions, ExportFormat, InsertOptions, JsonStyle};
use sextant_pg::sql::Script;
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{Connection, Runtime};
use sextant_ui::results::ResultsPanel;
use sextant_ui::results::export::{ExportEnd, ExportRequest, ExportRows};

/// A table with a column of every type the value model knows, and some it doesn't, filled with
/// ordinary values, `NULL`s, and the values that are hard to write.
const SETUP: &str = r#"
CREATE TYPE mood AS ENUM ('sad', 'ok', 'it''s "fine"');
CREATE TABLE src (
    id int PRIMARY KEY,
    b boolean, i2 smallint, i4 integer, i8 bigint,
    n numeric, n3 numeric(10, 3), r real, d double precision,
    t text, vc varchar(20), c char(5), "Mixed Case" text, "select" int,
    bt bytea, dt date, tm time, ttz timetz, ts timestamp, tstz timestamptz, iv interval,
    u uuid, j json, jb jsonb, ia int[], ta text[], m mood,
    ir int4range, imr int4multirange, tsr tstzrange,
    ine inet, ci cidr, mac macaddr, mac8 macaddr8,
    p point, money money, bits bit varying(8), tsv tsvector
);
INSERT INTO src VALUES
(1, true, 1, 2, 3, 12.50, 1.234, 1.5, 0.1,
 'plain', 'varchar', 'ab', 'mixed', 7,
 '\xdeadbeef', '2024-02-29', '12:34:56.789', '12:00:00+05:30', '2024-01-02 03:04:05.678901',
 '2024-07-01 12:00:00+00', '1 year 2 mons 3 days 04:05:06', 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11',
 '{"b": [1, 2.50],  "a": "é"}', '{"z": null, "a": 1}', '{1,NULL,3}', '{{"a b",NULL},{"\"q\"","\\"}}',
 'ok', '[1,10)', '{[1,3),[5,7)}', '[2024-01-01 00:00:00+00,infinity)',
 '192.168.0.1/24', '10.0.0.0/8', '08:00:2b:01:02:03', '08:00:2b:01:02:03:04:05',
 '(1.5,-2)', '12.34', B'101', 'a:1 b:2'),
(2, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
 NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
 NULL, NULL, NULL, NULL, NULL),
(3, false, -32768, -2147483648, -9223372036854775808, 'NaN', -0.001, 'NaN', '-Infinity',
 E'it''s, "quoted"\r\nback\\slash\ttab;semi|pipe', '', '', '', 0,
 '\x00ff00', 'infinity', '24:00', '00:00+14', '-infinity',
 '0044-03-15 10:00:00+00 BC', '-1 years -2 days +03:04:05.678', '00000000-0000-0000-0000-000000000000',
 '"just a string"', '[]', '[0:1]={1,NULL}', '{}',
 'it''s "fine"', 'empty', '{}', '(,)',
 '::1/128', '2001:db8::/32', '00:00:00:00:00:00', 'ff:ff:ff:ff:ff:ff:ff:ff',
 '(-0,1e-300)', '-1.00', B'', ''),
(4, true, 32767, 2147483647, 9223372036854775807, 'Infinity', 9999999.999, '-0', '-0',
 'NULL', 'NULL', 'NULL', '\N', -1,
 '\x', '0044-03-15 BC', '00:00', '23:59:59.999999-12', '294276-12-31 23:59:59.999999',
 '294276-12-31 23:59:59.999999+00', '-178000000 years', 'ffffffff-ffff-ffff-ffff-ffffffffffff',
 'null', '"tab\tand \u00e9 and \u0001"', '{-2147483648,2147483647}', '{"",NULL,"NULL"}',
 'sad', '(,5]', '{(,3),[4,)}', 'empty',
 '0.0.0.0/0', '0.0.0.0/0', 'ff:ff:ff:ff:ff:ff', '00:00:00:00:00:00:00:00',
 '(1e+300,-1e-300)', '0', B'11111111', 'fat:2,4 cat:3 rat:5A'),
(5, false, 0, 0, 0, '-Infinity', 0, 3.4028235e+38, 1.7976931348623157e+308,
 E'é中\U0001F600', ' leading', 'x    ', 'trailing ', NULL,
 '\x5c', '4713-01-01 BC', '00:00:00.000001', '00:00:00.000001+00', '4713-01-01 00:00:00 BC',
 '4713-01-01 00:00:00+00 BC', '00:00:00.000001', NULL,
 '[1, {"x": "y"}]', '{"k": "v''s"}', '{{1,2},{3,4}}', '{"a,b","c\"d","e\\f"}',
 NULL, '[-2147483648,2147483647)', '{}', '[-infinity,infinity]',
 '10.1.2.3', '10.1.2.0/24', NULL, NULL,
 '(0,0)', '-92233720368547758.08', B'0', '');
"#;

/// The query whose rows are exported: every column, in a fixed order.
const QUERY: &str = "SELECT * FROM src ORDER BY id";

/// Rows of `dst` that differ from those of `src`, compared as their whole text forms, so
/// types without equality (`json`, `point`) compare too, and `-0` differs from `0`.
const DIFFERENCES: &str = "SELECT count(*) FROM src AS old FULL JOIN dst AS new \
                           ON old.id = new.id WHERE old::text IS DISTINCT FROM new::text";

struct Harness {
    window: AnyWindowHandle,
    panel: Entity<ResultsPanel>,
    connection: Connection,
    _runtime: Runtime,
    db: Option<TestDatabase>,
    tokio: tokio::runtime::Runtime,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _tokio = self.tokio.enter();
        self.db.take();
    }
}

impl Harness {
    async fn open(cx: &mut TestAppContext) -> Harness {
        cx.executor().allow_parking();
        let tokio = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let db = tokio.block_on(TestDatabase::create()).unwrap();
        let runtime = Runtime::new().unwrap();
        let connection = runtime.connect(db.connect_params()).await.unwrap();
        cx.update(sextant_ui::init);
        let (window, workspace) = cx.update(sextant_ui::open_main_window).await.unwrap();
        let panel = workspace.read_with(cx, |workspace, _| workspace.results().clone());
        let harness = Harness {
            window,
            panel,
            connection,
            _runtime: runtime,
            db: Some(db),
            tokio,
        };
        // After the harness exists: its drop removes the database's container, also when the
        // setup fails.
        harness.tokio.block_on(async {
            let client = harness.db().connect().await.unwrap();
            client.batch_execute(SETUP).await.unwrap();
        });
        harness.render(cx);
        harness
    }

    fn db(&self) -> &TestDatabase {
        self.db.as_ref().unwrap()
    }

    fn render(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
    }

    fn run(&self, cx: &mut TestAppContext, sql: &str) {
        let session = self.connection.user().clone();
        let panel = self.panel.clone();
        cx.update_window(self.window, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.run(&session, Script::new(sql), window, cx);
            });
        })
        .unwrap();
    }

    async fn until(
        &self,
        cx: &mut TestAppContext,
        mut done: impl FnMut(&ResultsPanel, &App) -> bool,
    ) {
        let mut changes = cx.notifications(&self.panel);
        loop {
            cx.run_until_parked();
            if self.panel.read_with(cx, |panel, cx| done(panel, cx)) {
                break;
            }
            changes.next().await;
        }
        self.render(cx);
    }

    /// Exports the result shown as `format`, with the query run again, and waits for the end.
    async fn export_all(&self, cx: &mut TestAppContext, format: ExportFormat, path: &Path) {
        let request = ExportRequest {
            format,
            path: path.to_path_buf(),
            rows: ExportRows::All,
        };
        let panel = self.panel.clone();
        let started = cx
            .update_window(self.window, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.start_export(request, window, cx))
            })
            .unwrap();
        assert!(started);
        self.until(cx, |panel, _| !panel.is_exporting()).await;
        let end = self.panel.read_with(cx, |panel, _| {
            panel.last_export().map(|(_, end)| end.clone())
        });
        assert!(
            matches!(end, Some(ExportEnd::Done { .. })),
            "the export ended with {end:?}"
        );
    }

    /// How many rows of `dst` differ from `src`, after `load` filled `dst`, a new table with
    /// `src`'s columns.
    fn differences(&self, load: Load) -> i64 {
        self.tokio.block_on(async {
            let client = self.db().connect().await.unwrap();
            client
                .batch_execute("DROP TABLE IF EXISTS dst; CREATE TABLE dst (LIKE src)")
                .await
                .unwrap();
            match load {
                Load::Sql(sql) => client.batch_execute(&sql).await.unwrap(),
                Load::Csv(csv) => {
                    let sink = client
                        .copy_in("COPY dst FROM STDIN WITH (FORMAT csv, HEADER true)")
                        .await
                        .unwrap();
                    let mut sink = std::pin::pin!(sink);
                    sink.send(Cursor::new(csv)).await.unwrap();
                    sink.as_mut().finish().await.unwrap();
                }
            }
            let rows: i64 = client
                .query_one("SELECT count(*) FROM dst", &[])
                .await
                .unwrap()
                .get(0);
            assert_eq!(rows, 5, "every row was loaded");
            client.query_one(DIFFERENCES, &[]).await.unwrap().get(0)
        })
    }
}

/// How an exported file goes back into the server.
enum Load {
    /// Runs the file's statements.
    Sql(String),
    /// Reads the file with `COPY ... FROM STDIN (FORMAT csv)`.
    Csv(Vec<u8>),
}

#[gpui_kit::test]
async fn exports_of_every_type_read_back_to_identical_rows(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    // A fetch limit below the row count: the result pauses, and the export runs the query
    // again to get every row. The session's time zone is not UTC, and the script's second
    // statement is the one exported.
    ws.panel.update(cx, |panel, _| panel.set_fetch_limit(2));
    cx.update(|cx| sextant_ui::settings::update(cx, |settings| settings.fetch_size = 1));
    ws.run(cx, &format!("SET TIME ZONE 'Asia/Kathmandu'; {QUERY}"));
    ws.until(cx, |panel, _| panel.is_paused()).await;
    let info = ws
        .panel
        .read_with(cx, |panel, cx| panel.export_info(cx))
        .unwrap();
    assert!(info.can_rerun);
    assert_eq!(info.table.as_deref(), Some("src"));

    let folder = tempfile::tempdir().unwrap();
    let insert = folder.path().join("src.sql");
    ws.export_all(
        cx,
        ExportFormat::Insert(InsertOptions {
            table: "dst".into(),
            batch_rows: 2,
        }),
        &insert,
    )
    .await;
    let sql = std::fs::read_to_string(&insert).unwrap();
    assert_eq!(
        sql.matches("INSERT INTO dst").count(),
        3,
        "batches of two rows"
    );
    assert!(
        sql.contains("\"select\""),
        "key words are quoted as column names"
    );
    let differences = ws.differences(Load::Sql(sql));
    assert_eq!(
        differences, 0,
        "the INSERT statements read back to identical rows"
    );

    let csv_path = folder.path().join("src.csv");
    ws.export_all(cx, ExportFormat::Csv(CsvOptions::default()), &csv_path)
        .await;
    let csv = std::fs::read(&csv_path).unwrap();
    let differences = ws.differences(Load::Csv(csv));
    assert_eq!(
        differences, 0,
        "COPY ... CSV reads the file back to identical rows"
    );

    let json_path = folder.path().join("src.json");
    ws.export_all(cx, ExportFormat::Json(JsonStyle::Array), &json_path)
        .await;
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
    let rows = json.as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0]["jb"], serde_json::json!({"a": 1, "z": null}));
    assert_eq!(rows[0]["ia"], serde_json::json!([1, null, 3]));
    assert_eq!(rows[2]["d"], serde_json::json!("-Infinity"));
    assert_eq!(rows[1]["t"], serde_json::Value::Null);
}

#[gpui_kit::test]
async fn a_large_export_streams_every_row_to_the_file(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    ws.panel.update(cx, |panel, _| panel.set_fetch_limit(100));
    // In the select list, `generate_series` makes rows one at a time.
    ws.run(cx, "SELECT generate_series(1, 200000) AS n, 'row' AS label");
    ws.until(cx, |panel, _| panel.is_paused()).await;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("rows.csv");
    ws.export_all(
        cx,
        ExportFormat::Csv(CsvOptions {
            header: false,
            ..CsvOptions::default()
        }),
        &path,
    )
    .await;
    let csv = std::fs::read_to_string(&path).unwrap();
    assert_eq!(csv.lines().count(), 200_000);
    assert!(csv.starts_with("1,row\r\n2,row\r\n"));
    assert!(csv.ends_with("200000,row\r\n"));
    // The grid kept the rows it had.
    let fetched = ws.panel.read_with(cx, |panel, cx| {
        panel.read_active(cx, |grid| grid.set().fetched())
    });
    assert_eq!(fetched, Some(100));
}
