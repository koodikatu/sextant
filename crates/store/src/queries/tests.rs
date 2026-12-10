use super::*;
use proptest::prelude::*;

/// A fixed point in time, so tests don't depend on the clock.
fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

fn entry(connection: &str, sql: &str, seconds: u64, status: Status) -> NewEntry {
    NewEntry {
        connection: ProfileId::new(connection),
        sql: sql.to_owned(),
        executed_at: at(seconds),
        duration: Duration::from_millis(12),
        rows: (status == Status::Succeeded).then_some(3),
        status,
        error: (status == Status::Failed).then(|| String::from("relation \"x\" does not exist")),
    }
}

fn store_with(entries: &[NewEntry]) -> QueryStore {
    let mut store = QueryStore::open_in_memory().unwrap();
    for entry in entries {
        store.record(entry).unwrap();
    }
    store
}

fn texts(page: &HistoryPage) -> Vec<&str> {
    page.entries
        .iter()
        .map(|entry| entry.sql.as_str())
        .collect()
}

fn search(store: &QueryStore, filter: HistoryFilter) -> Vec<String> {
    texts(&store.search_history(&filter, 100).unwrap())
        .into_iter()
        .map(str::to_owned)
        .collect()
}

fn text(query: &str) -> HistoryFilter {
    HistoryFilter {
        text: query.to_owned(),
        ..HistoryFilter::default()
    }
}

#[test]
fn a_recorded_entry_comes_back_as_it_was_recorded() {
    let recorded = entry("shop", "SELECT * FROM orders", 5, Status::Succeeded);
    let store = store_with(std::slice::from_ref(&recorded));
    let page = store.search_history(&HistoryFilter::default(), 10).unwrap();
    assert!(!page.more);
    let [found] = page.entries.as_slice() else {
        panic!("one entry expected: {page:?}");
    };
    assert_eq!(found.connection, recorded.connection);
    assert_eq!(found.sql, recorded.sql);
    assert_eq!(found.executed_at, recorded.executed_at);
    assert_eq!(found.duration, recorded.duration);
    assert_eq!(found.rows, Some(3));
    assert_eq!(found.status, Status::Succeeded);
    assert_eq!(found.error, None);
    assert_eq!(store.history_len().unwrap(), 1);

    let failed = store_with(&[entry("shop", "SELECT x", 1, Status::Failed)]);
    let page = failed
        .search_history(&HistoryFilter::default(), 10)
        .unwrap();
    assert_eq!(page.entries[0].status, Status::Failed);
    assert_eq!(page.entries[0].rows, None);
    assert_eq!(
        page.entries[0].error.as_deref(),
        Some("relation \"x\" does not exist")
    );
}

#[test]
fn history_is_most_recent_first_and_limited() {
    let store = store_with(&[
        entry("shop", "SELECT 1", 1, Status::Succeeded),
        entry("shop", "SELECT 3", 3, Status::Succeeded),
        entry("shop", "SELECT 2", 2, Status::Succeeded),
        // Same time as the one before: the later recorded comes first.
        entry("shop", "SELECT 2b", 2, Status::Succeeded),
    ]);
    let all = store.search_history(&HistoryFilter::default(), 10).unwrap();
    assert_eq!(
        texts(&all),
        ["SELECT 3", "SELECT 2b", "SELECT 2", "SELECT 1"]
    );
    assert!(!all.more);
    let two = store.search_history(&HistoryFilter::default(), 2).unwrap();
    assert_eq!(texts(&two), ["SELECT 3", "SELECT 2b"]);
    assert!(two.more);
    let four = store.search_history(&HistoryFilter::default(), 4).unwrap();
    assert!(!four.more);
}

#[test]
fn search_matches_every_word_in_any_order_ignoring_case() {
    let store = store_with(&[
        entry(
            "shop",
            "SELECT * FROM orders WHERE total > 10",
            1,
            Status::Succeeded,
        ),
        entry("shop", "select id from customers", 2, Status::Succeeded),
        entry(
            "shop",
            "UPDATE orders SET paid = true",
            3,
            Status::Succeeded,
        ),
    ]);
    assert_eq!(
        search(&store, text("orders")),
        [
            "UPDATE orders SET paid = true",
            "SELECT * FROM orders WHERE total > 10"
        ]
    );
    assert_eq!(
        search(&store, text("  ORDERS   select ")),
        ["SELECT * FROM orders WHERE total > 10"]
    );
    assert_eq!(search(&store, text("total orders")).len(), 1);
    assert_eq!(search(&store, text("CUSTOM")), ["select id from customers"]);
    assert!(search(&store, text("invoices")).is_empty());
    assert_eq!(search(&store, text("")).len(), 3);
}

#[test]
fn search_takes_like_wildcards_literally() {
    let store = store_with(&[
        entry("shop", "SELECT '50%' AS discount", 1, Status::Succeeded),
        entry("shop", "SELECT 500 AS total", 2, Status::Succeeded),
        entry("shop", "SELECT order_id FROM items", 3, Status::Succeeded),
        entry("shop", "SELECT orderxid FROM items", 4, Status::Succeeded),
        entry("shop", r"SELECT E'a\\b'", 5, Status::Succeeded),
    ]);
    assert_eq!(search(&store, text("50%")), ["SELECT '50%' AS discount"]);
    assert_eq!(
        search(&store, text("order_id")),
        ["SELECT order_id FROM items"]
    );
    assert_eq!(search(&store, text(r"a\\b")), [r"SELECT E'a\\b'"]);
}

#[test]
fn history_filters_by_connection_status_and_date() {
    let store = store_with(&[
        entry("shop", "SELECT 1", 10, Status::Succeeded),
        entry("crm", "SELECT 2", 20, Status::Failed),
        entry("shop", "SELECT 3", 30, Status::Canceled),
        entry("shop", "SELECT 4", 40, Status::Failed),
    ]);
    let shop = HistoryFilter {
        connection: Some(ProfileId::new("shop")),
        ..HistoryFilter::default()
    };
    assert_eq!(
        search(&store, shop.clone()),
        ["SELECT 4", "SELECT 3", "SELECT 1"]
    );
    let failed = HistoryFilter {
        status: Some(Status::Failed),
        ..HistoryFilter::default()
    };
    assert_eq!(search(&store, failed), ["SELECT 4", "SELECT 2"]);
    let recent = HistoryFilter {
        since: Some(at(30)),
        ..HistoryFilter::default()
    };
    assert_eq!(search(&store, recent), ["SELECT 4", "SELECT 3"]);
    let everything = HistoryFilter {
        connection: Some(ProfileId::new("shop")),
        status: Some(Status::Failed),
        since: Some(at(15)),
        text: String::from("select"),
    };
    assert_eq!(search(&store, everything), ["SELECT 4"]);
    let canceled = HistoryFilter {
        status: Some(Status::Canceled),
        ..shop
    };
    assert_eq!(search(&store, canceled), ["SELECT 3"]);
}

#[test]
fn entries_are_deleted_one_by_one_per_connection_or_all() {
    let mut store = store_with(&[
        entry("shop", "SELECT 1", 1, Status::Succeeded),
        entry("crm", "SELECT 2", 2, Status::Succeeded),
        entry("shop", "SELECT 3", 3, Status::Succeeded),
        entry("crm", "SELECT 4", 4, Status::Succeeded),
    ]);
    let first = store
        .search_history(&HistoryFilter::default(), 1)
        .unwrap()
        .entries[0]
        .id;
    assert!(store.delete_entry(first).unwrap());
    assert!(!store.delete_entry(first).unwrap(), "already deleted");
    assert_eq!(
        search(&store, text("")),
        ["SELECT 3", "SELECT 2", "SELECT 1"]
    );

    assert_eq!(
        store.clear_history(Some(&ProfileId::new("shop"))).unwrap(),
        2
    );
    assert_eq!(search(&store, text("")), ["SELECT 2"]);
    assert_eq!(store.clear_history(None).unwrap(), 1);
    assert_eq!(store.history_len().unwrap(), 0);
}

#[test]
fn the_history_lists_each_of_its_connections_once_also_after_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DATABASE_FILE);
    let archive = ProfileId::on_database(&ProfileId::new("shop"), "archive");
    {
        let mut store = QueryStore::open(&path).unwrap();
        assert_eq!(
            store.history_connections().unwrap(),
            Vec::<ProfileId>::new()
        );
        for (seconds, connection) in ["shop", archive.as_str(), "crm", "shop", archive.as_str()]
            .into_iter()
            .enumerate()
        {
            store
                .record(&entry(
                    connection,
                    "SELECT 1",
                    seconds as u64,
                    Status::Succeeded,
                ))
                .unwrap();
        }
    }
    let mut store = QueryStore::open(&path).unwrap();
    assert_eq!(
        store.history_connections().unwrap(),
        [
            ProfileId::new("crm"),
            ProfileId::new("shop"),
            archive.clone()
        ]
    );
    // An entry on another database is found by its connection after reopening.
    let filter = HistoryFilter {
        connection: Some(archive.clone()),
        ..HistoryFilter::default()
    };
    assert_eq!(store.search_history(&filter, 10).unwrap().entries.len(), 2);

    store.clear_history(Some(&archive)).unwrap();
    assert_eq!(
        store.history_connections().unwrap(),
        [ProfileId::new("crm"), ProfileId::new("shop")]
    );
}

#[test]
fn retention_removes_old_entries_and_the_oldest_beyond_the_limit() {
    let mut store = store_with(&[
        entry("shop", "SELECT 1", 1, Status::Succeeded),
        entry("shop", "SELECT 2", 100, Status::Succeeded),
        entry("shop", "SELECT 3", 200, Status::Succeeded),
        entry("shop", "SELECT 3b", 200, Status::Succeeded),
        entry("shop", "SELECT 4", 300, Status::Succeeded),
    ]);
    let generous = Retention {
        max_entries: 100,
        max_age: Duration::from_secs(1_000),
    };
    assert_eq!(store.apply_retention(generous, at(400)).unwrap(), 0);

    // At 400 s, a maximum age of 350 s keeps what ran from 50 s on.
    let by_age = Retention {
        max_age: Duration::from_secs(350),
        ..generous
    };
    assert_eq!(store.apply_retention(by_age, at(400)).unwrap(), 1);
    assert_eq!(
        search(&store, text("")),
        ["SELECT 4", "SELECT 3b", "SELECT 3", "SELECT 2"]
    );

    // Two entries at the same time: the later recorded one is newer.
    let by_count = Retention {
        max_entries: 2,
        ..generous
    };
    assert_eq!(store.apply_retention(by_count, at(400)).unwrap(), 2);
    assert_eq!(search(&store, text("")), ["SELECT 4", "SELECT 3b"]);

    let none = Retention {
        max_entries: 0,
        ..generous
    };
    assert_eq!(store.apply_retention(none, at(400)).unwrap(), 2);
    assert_eq!(store.history_len().unwrap(), 0);
}

#[test]
fn saved_queries_are_saved_renamed_tagged_and_deleted() {
    let mut store = QueryStore::open_in_memory().unwrap();
    let before = SystemTime::now();
    let monthly = store
        .save_query(&NewSavedQuery {
            name: String::from("Monthly revenue"),
            sql: String::from("SELECT sum(total) FROM orders"),
            tags: vec![String::from("report"), String::from("finance")],
            connection: Some(ProfileId::new("shop")),
        })
        .unwrap();
    assert_eq!(monthly.name, "Monthly revenue");
    assert_eq!(monthly.tags, ["report", "finance"]);
    assert_eq!(monthly.connection, Some(ProfileId::new("shop")));
    assert!(monthly.created_at >= before - Duration::from_secs(1));
    assert_eq!(monthly.created_at, monthly.updated_at);
    let active = store
        .save_query(&NewSavedQuery {
            name: String::from("active users"),
            sql: String::from("SELECT * FROM users WHERE active"),
            tags: Vec::new(),
            connection: None,
        })
        .unwrap();

    // By name, ignoring case.
    let names: Vec<String> = store
        .saved_queries()
        .unwrap()
        .into_iter()
        .map(|query| query.name)
        .collect();
    assert_eq!(names, ["active users", "Monthly revenue"]);

    let tags = vec![String::from("kpi")];
    assert!(store.update_query(monthly.id, "Revenue", &tags).unwrap());
    let renamed = store.saved_query(monthly.id).unwrap().unwrap();
    assert_eq!(renamed.name, "Revenue");
    assert_eq!(renamed.tags, ["kpi"]);
    assert_eq!(renamed.sql, monthly.sql);
    assert!(renamed.updated_at >= renamed.created_at);

    assert!(store.delete_query(active.id).unwrap());
    assert!(!store.delete_query(active.id).unwrap());
    assert!(!store.update_query(active.id, "x", &[]).unwrap());
    assert_eq!(store.saved_query(active.id).unwrap(), None);
    assert!(store.delete_query(monthly.id).unwrap());
    // The tags go with the query.
    let tags: i64 = store
        .connection
        .query_row("SELECT count(*) FROM saved_query_tag", [], |row| row.get(0))
        .unwrap();
    assert_eq!(tags, 0);
}

#[test]
fn a_database_file_is_created_private_and_reopened_with_its_contents() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join(DATABASE_FILE);
    {
        let mut store = QueryStore::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        store
            .record(&entry("shop", "SELECT 1", 1, Status::Succeeded))
            .unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
    }
    let store = QueryStore::open(&path).unwrap();
    assert_eq!(search(&store, text("")), ["SELECT 1"]);
}

#[test]
fn a_database_that_cannot_be_created_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("file");
    std::fs::write(&blocker, b"x").unwrap();
    let err = QueryStore::open(&blocker.join(DATABASE_FILE))
        .err()
        .unwrap();
    assert!(matches!(err, QueryStoreError::Create { .. }), "{err:?}");
    assert!(err.to_string().starts_with("cannot create"), "{err}");
}

#[test]
fn migrations_upgrade_an_older_database_step_by_step() {
    // A made-up history of two versions.
    let history: &[&str] = &[
        "CREATE TABLE note (text TEXT NOT NULL); INSERT INTO note VALUES ('kept');",
        "ALTER TABLE note ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;",
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.sqlite");
    let version_one = QueryStore::setup(Connection::open(&path).unwrap(), &history[..1]).unwrap();
    assert_eq!(version_one.schema_version().unwrap(), 1);
    drop(version_one);

    let upgraded = QueryStore::setup(Connection::open(&path).unwrap(), history).unwrap();
    assert_eq!(upgraded.schema_version().unwrap(), 2);
    let (note, pinned): (String, i64) = upgraded
        .connection
        .query_row("SELECT text, pinned FROM note", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!((note.as_str(), pinned), ("kept", 0));
    drop(upgraded);

    // Opening it again changes nothing.
    let again = QueryStore::setup(Connection::open(&path).unwrap(), history).unwrap();
    assert_eq!(again.schema_version().unwrap(), 2);
}

#[test]
fn a_failed_migration_leaves_the_database_at_its_version() {
    let history: &[&str] = &[
        "CREATE TABLE note (text TEXT);",
        "INSERT INTO note VALUES ('half'); THIS IS NOT SQL;",
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.sqlite");
    drop(QueryStore::setup(Connection::open(&path).unwrap(), &history[..1]).unwrap());
    assert!(QueryStore::setup(Connection::open(&path).unwrap(), history).is_err());
    let connection = Connection::open(&path).unwrap();
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    let notes: i64 = connection
        .query_row("SELECT count(*) FROM note", [], |row| row.get(0))
        .unwrap();
    assert_eq!((version, notes), (1, 0));
}

#[test]
fn a_database_of_a_newer_version_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DATABASE_FILE);
    {
        let connection = Connection::open(&path).unwrap();
        connection
            .pragma_update(None, "user_version", i64::from(SCHEMA_VERSION) + 1)
            .unwrap();
    }
    let err = QueryStore::open(&path).err().unwrap();
    assert!(
        matches!(err, QueryStoreError::NewerVersion { found } if found == i64::from(SCHEMA_VERSION) + 1),
        "{err:?}"
    );
    assert!(err.to_string().contains("newer") || err.to_string().contains("knows up to"));
    let connection = Connection::open(&path).unwrap();
    let tables: i64 = connection
        .query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))
        .unwrap();
    assert_eq!(tables, 0, "nothing was created in it");
}

#[test]
fn the_current_schema_is_version_two() {
    let store = QueryStore::open_in_memory().unwrap();
    assert_eq!(SCHEMA_VERSION, 2);
    assert_eq!(store.schema_version().unwrap(), 2);
}

#[test]
fn a_version_one_database_keeps_its_saved_queries_as_the_users_own() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DATABASE_FILE);
    {
        let mut old =
            QueryStore::setup(Connection::open(&path).unwrap(), &MIGRATIONS[..1]).unwrap();
        old.connection
            .execute(
                "INSERT INTO saved_query (name, sql, connection, created_at, updated_at)
                 VALUES ('Old', 'SELECT 1', NULL, 0, 0)",
                [],
            )
            .unwrap();
        old.record(&entry("shop", "SELECT 2", 1, Status::Succeeded))
            .unwrap();
    }
    let mut store = QueryStore::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), 2);
    let saved = store.saved_queries().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].name, "Old");
    assert_eq!(saved[0].revision, 1);
    assert_eq!(saved[0].created_by, None);
    assert!(!saved[0].is_assistant_script());
    assert_eq!(store.history_len().unwrap(), 1);
    // The user's own query is invisible to assistants, and can't be changed or deleted by one.
    assert!(store.assistant_scripts().unwrap().is_empty());
    assert_eq!(store.assistant_script(saved[0].id).unwrap(), None);
    assert!(matches!(
        store.update_script(saved[0].id, 1, &sql_change("DROP TABLE x"), "agent"),
        Err(ScriptError::NotFound)
    ));
    assert!(matches!(
        store.delete_script(saved[0].id, None, at(0)),
        Err(ScriptError::NotFound)
    ));
    assert_eq!(store.saved_queries().unwrap()[0].sql, "SELECT 1");
}

fn new_script(name: &str, sql: &str) -> NewScript {
    NewScript {
        name: name.to_owned(),
        sql: sql.to_owned(),
        description: Some(String::from("Replace the date")),
        connection: Some(ProfileId::new("shop")),
        client: String::from("Claude Code"),
    }
}

fn sql_change(sql: &str) -> ScriptChange {
    ScriptChange {
        sql: Some(sql.to_owned()),
        ..ScriptChange::default()
    }
}

#[test]
fn assistant_scripts_are_created_listed_and_kept_apart_from_the_users_queries() {
    let mut store = QueryStore::open_in_memory().unwrap();
    let mine = store
        .save_query(&NewSavedQuery {
            name: String::from("Mine"),
            sql: String::from("SELECT secret FROM vault"),
            tags: Vec::new(),
            connection: None,
        })
        .unwrap();
    assert_eq!(mine.revision, 1);
    let script = store
        .create_script(&new_script("Overdue orders", "SELECT * FROM orders"))
        .unwrap();
    assert_eq!(script.revision, 1);
    assert_eq!(script.created_by.as_deref(), Some("Claude Code"));
    assert_eq!(script.changed_by, None);
    assert_eq!(script.description.as_deref(), Some("Replace the date"));
    assert_eq!(script.connection, Some(ProfileId::new("shop")));
    assert!(script.tags.is_empty());

    // The user sees both; assistants only see theirs.
    let names: Vec<String> = store
        .saved_queries()
        .unwrap()
        .into_iter()
        .map(|query| query.name)
        .collect();
    assert_eq!(names, ["Mine", "Overdue orders"]);
    assert_eq!(store.assistant_scripts().unwrap(), vec![script.clone()]);
    assert_eq!(
        store.assistant_script(script.id).unwrap(),
        Some(script.clone())
    );
    assert_eq!(store.assistant_script(mine.id).unwrap(), None);
}

#[test]
fn an_update_based_on_an_old_revision_is_refused_and_changes_nothing() {
    let mut store = QueryStore::open_in_memory().unwrap();
    let script = store
        .create_script(&new_script("Overdue", "SELECT 1"))
        .unwrap();
    let updated = store
        .update_script(script.id, 1, &sql_change("SELECT 2"), "Cursor")
        .unwrap();
    assert_eq!(updated.sql, "SELECT 2");
    assert_eq!(updated.revision, 2);
    assert_eq!(updated.changed_by.as_deref(), Some("Cursor"));
    assert_eq!(updated.name, "Overdue", "what isn't changed stays");
    assert_eq!(updated.description, script.description);

    // The user types into the script.
    let typed = store
        .save_script_text(script.id, "SELECT 2 -- mine")
        .unwrap()
        .unwrap();
    assert_eq!(typed.revision, 3);
    assert_eq!(typed.changed_by, None);
    // The same text again is no change.
    assert_eq!(
        store
            .save_script_text(script.id, "SELECT 2 -- mine")
            .unwrap()
            .unwrap()
            .revision,
        3
    );

    // An assistant's change based on revision 2 doesn't overwrite it.
    let refused = store.update_script(script.id, 2, &sql_change("SELECT 3"), "Cursor");
    assert!(
        matches!(refused, Err(ScriptError::Conflict { current: 3 })),
        "{refused:?}"
    );
    assert_eq!(
        store.saved_query(script.id).unwrap().unwrap().sql,
        "SELECT 2 -- mine"
    );

    // Based on the current revision, it goes through.
    let renamed = store
        .update_script(
            script.id,
            3,
            &ScriptChange {
                name: Some(String::from("Overdue, fixed")),
                description: Some(String::from("No values to change")),
                sql: None,
            },
            "Cursor",
        )
        .unwrap();
    assert_eq!(renamed.name, "Overdue, fixed");
    assert_eq!(renamed.sql, "SELECT 2 -- mine");
    assert_eq!(renamed.revision, 4);
    assert!(matches!(
        store.update_script(SavedQueryId(999), 1, &sql_change("x"), "Cursor"),
        Err(ScriptError::NotFound)
    ));
    assert_eq!(
        store.save_script_text(SavedQueryId(999), "x").unwrap(),
        None
    );
    // Renaming in the app is a change too.
    assert!(store.update_query(script.id, "Renamed", &[]).unwrap());
    let after = store.saved_query(script.id).unwrap().unwrap();
    assert_eq!((after.revision, after.changed_by), (5, None));
}

#[test]
fn a_deleted_script_is_hidden_restorable_and_purged_after_a_while() {
    let mut store = QueryStore::open_in_memory().unwrap();
    let first = store
        .create_script(&new_script("First", "SELECT 1"))
        .unwrap();
    let second = store
        .create_script(&new_script("Second", "SELECT 2"))
        .unwrap();

    // A deletion based on an old revision is refused.
    store
        .update_script(first.id, 1, &sql_change("SELECT 10"), "agent")
        .unwrap();
    assert!(matches!(
        store.delete_script(first.id, Some(1), at(0)),
        Err(ScriptError::Conflict { current: 2 })
    ));

    let deleted = store.delete_script(first.id, Some(2), at(10)).unwrap();
    assert_eq!(deleted.sql, "SELECT 10");
    store.delete_script(second.id, None, at(20)).unwrap();
    assert!(store.saved_queries().unwrap().is_empty());
    assert!(store.assistant_scripts().unwrap().is_empty());
    assert_eq!(store.saved_query(first.id).unwrap(), None);
    assert!(matches!(
        store.delete_script(first.id, None, at(30)),
        Err(ScriptError::NotFound)
    ));
    assert!(matches!(
        store.update_script(first.id, 2, &sql_change("x"), "agent"),
        Err(ScriptError::NotFound)
    ));
    assert_eq!(store.save_script_text(first.id, "x").unwrap(), None);

    // Most recently deleted first.
    let names: Vec<String> = store
        .deleted_scripts()
        .unwrap()
        .into_iter()
        .map(|script| script.name)
        .collect();
    assert_eq!(names, ["Second", "First"]);

    let restored = store.restore_script(second.id).unwrap().unwrap();
    assert_eq!(restored.sql, "SELECT 2");
    assert_eq!(store.restore_script(second.id).unwrap(), None);
    assert_eq!(store.assistant_scripts().unwrap(), vec![restored]);

    // Deleted long ago: gone for good. Restored ones stay.
    assert_eq!(store.purge_deleted_scripts(at(15)).unwrap(), 1);
    assert!(store.deleted_scripts().unwrap().is_empty());
    assert_eq!(store.restore_script(first.id).unwrap(), None);
    assert_eq!(store.purge_deleted_scripts(at(1000)).unwrap(), 0);
    assert_eq!(store.saved_queries().unwrap().len(), 1);
}

#[test]
fn script_errors_say_what_happened() {
    assert_eq!(ScriptError::NotFound.to_string(), "there is no such script");
    assert_eq!(
        ScriptError::Conflict { current: 4 }.to_string(),
        "the script is at revision 4"
    );
    let store_error = ScriptError::from(rusqlite::Error::QueryReturnedNoRows);
    assert!(matches!(store_error, ScriptError::Store(_)));
}

#[test]
fn status_codes_round_trip_and_unknown_codes_read_as_failures() {
    for status in Status::ALL {
        assert_eq!(Status::from_code(status.code()), status);
    }
    assert_eq!(Status::from_code(42), Status::Failed);
}

#[test]
fn tags_are_split_at_commas_and_spaces() {
    assert_eq!(
        parse_tags("report, finance  #kpi"),
        ["report", "finance", "kpi"]
    );
    assert_eq!(parse_tags("Report,report,REPORT"), ["Report"]);
    assert_eq!(parse_tags(" , ## ,"), Vec::<String>::new());
    assert_eq!(format_tags(&parse_tags("a b,c")), "a, b, c");
}

proptest! {
    #[test]
    fn formatted_tags_parse_back(tags in proptest::collection::vec("[a-zA-Z0-9_\\-]{1,12}", 0..6)) {
        let parsed = parse_tags(&tags.join(" "));
        prop_assert_eq!(parse_tags(&format_tags(&parsed)), parsed);
    }

    #[test]
    fn times_round_trip_at_millisecond_precision(millis in -10_000_000_000_000i64..10_000_000_000_000i64) {
        prop_assert_eq!(to_millis(from_millis(millis)), millis);
    }

    #[test]
    fn any_text_is_found_by_its_own_words(sql in "[ -~]{1,40}") {
        let store = store_with(&[NewEntry {
            sql: sql.clone(),
            ..entry("shop", "", 1, Status::Succeeded)
        }]);
        prop_assert_eq!(search(&store, text(&sql)), vec![sql]);
    }
}
