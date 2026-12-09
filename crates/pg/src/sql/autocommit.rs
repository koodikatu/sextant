//! Manual commit: which statements open a transaction block when auto-commit is off.
//!
//! PostgreSQL itself always commits each statement unless a transaction block is open. With
//! auto-commit off, Sextant does what `psql` does with `\set AUTOCOMMIT off`: before a statement
//! that runs while no transaction block is open, it sends `BEGIN`. Not before transaction
//! control (which would be pointless or wrong), and not before the statements PostgreSQL refuses
//! to run in a transaction block, such as `VACUUM`. The list follows `psql`'s
//! `command_no_begin`, plus the subscription commands, which the server also refuses in a block.

use super::words::{Word, words};

/// Whether `sql`, run with no transaction block open and auto-commit off, gets a `BEGIN` first.
pub(crate) fn needs_begin(sql: &str) -> bool {
    let words = words(sql);
    let at = |index: usize| words.get(index);
    let is = |index: usize, keyword: &str| at(index).is_some_and(|word| word.is(keyword));
    let Some(first) = at(0) else {
        return false;
    };
    // Transaction control. `SAVEPOINT` and `RELEASE` need a block, so they get one.
    if first.is_any(&["abort", "begin", "start", "commit", "end", "rollback"]) {
        return false;
    }
    if first.is("prepare") {
        return !is(1, "transaction");
    }
    !refused_in_block(&words)
}

/// The statements that call `PreventInTransactionBlock` on the server.
fn refused_in_block(words: &[Word<'_>]) -> bool {
    let is = |index: usize, keyword: &str| words.get(index).is_some_and(|word| word.is(keyword));
    let Some(first) = words.first() else {
        return false;
    };
    if first.is("vacuum") {
        return true;
    }
    // `CLUSTER` with a table runs in a block; alone, it reclusters every table and doesn't.
    if first.is("cluster") {
        return words.len() == 1;
    }
    if first.is("create") {
        let next = if is(1, "unique") { 2 } else { 1 };
        return is(next, "database")
            || is(next, "tablespace")
            || is(next, "subscription")
            || (is(next, "index") && is(next + 1, "concurrently"));
    }
    if first.is("alter") {
        // `ALTER DATABASE ... SET TABLESPACE` moves the database's files.
        let moves_database = is(1, "database")
            && words
                .windows(2)
                .any(|pair| pair[0].is("set") && pair[1].is("tablespace"));
        return is(1, "system") || moves_database;
    }
    if first.is("drop") {
        return is(1, "database")
            || is(1, "tablespace")
            || is(1, "subscription")
            || (is(1, "index") && is(2, "concurrently"));
    }
    if first.is("reindex") {
        // `REINDEX [ ( options ) ] { INDEX | TABLE | SCHEMA } CONCURRENTLY ...`, and
        // `REINDEX { DATABASE | SYSTEM }`.
        let mut next = 1;
        if words.get(1).is_some_and(|word| word.is_punct("(")) {
            next = words
                .iter()
                .skip(2)
                .position(|word| word.depth == 0 && word.text == ")")
                .map_or(words.len(), |at| at + 3);
        }
        return is(next, "database")
            || is(next, "system")
            || (words
                .get(next)
                .is_some_and(|w| w.is_any(&["index", "table", "schema"]))
                && is(next + 1, "concurrently"));
    }
    if first.is("discard") {
        return is(1, "all");
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_statements_get_a_begin() {
        for sql in [
            "SELECT 1",
            "insert into t values (1)",
            "UPDATE t SET a = 1",
            "CREATE TABLE t (a int)",
            "CREATE INDEX i ON t (a)",
            "CREATE UNIQUE INDEX i ON t (a)",
            "DROP TABLE t",
            "DROP INDEX i",
            "ALTER TABLE t ADD b int",
            "ALTER DATABASE d SET search_path = app",
            "CLUSTER t",
            "REINDEX TABLE t",
            "REINDEX (VERBOSE) INDEX i",
            "DISCARD PLANS",
            "SAVEPOINT s",
            "RELEASE s",
            "PREPARE q AS SELECT 1",
            "-- a comment first\nSELECT 1",
            "COPY t TO STDOUT",
        ] {
            assert!(needs_begin(sql), "{sql}");
        }
    }

    #[test]
    fn transaction_control_gets_no_begin() {
        for sql in [
            "BEGIN",
            "begin isolation level serializable",
            "START TRANSACTION READ ONLY",
            "COMMIT",
            "END",
            "ROLLBACK",
            "ABORT",
            "ROLLBACK TO SAVEPOINT s",
            "PREPARE TRANSACTION 'x'",
            "COMMIT PREPARED 'x'",
            "ROLLBACK PREPARED 'x'",
            "",
            "-- only a comment",
        ] {
            assert!(!needs_begin(sql), "{sql}");
        }
    }

    #[test]
    fn statements_refused_in_a_block_get_no_begin() {
        for sql in [
            "VACUUM",
            "vacuum (analyze) t",
            "CLUSTER",
            "CREATE DATABASE d",
            "CREATE TABLESPACE s LOCATION '/x'",
            "CREATE INDEX CONCURRENTLY i ON t (a)",
            "CREATE UNIQUE INDEX CONCURRENTLY i ON t (a)",
            "CREATE SUBSCRIPTION s CONNECTION '' PUBLICATION p",
            "ALTER SYSTEM SET work_mem = '64MB'",
            "ALTER DATABASE d SET TABLESPACE s",
            "DROP DATABASE d",
            "DROP TABLESPACE s",
            "DROP SUBSCRIPTION s",
            "DROP INDEX CONCURRENTLY i",
            "REINDEX DATABASE d",
            "REINDEX SYSTEM d",
            "REINDEX INDEX CONCURRENTLY i",
            "REINDEX (VERBOSE, TABLESPACE s) TABLE CONCURRENTLY t",
            "REINDEX SCHEMA CONCURRENTLY s",
            "DISCARD ALL",
        ] {
            assert!(!needs_begin(sql), "{sql}");
        }
    }
}
