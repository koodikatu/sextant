//! Finding destructive statements before they run, statements that would make a read-only
//! session writable, and queries that only read, which can safely run again.
//!
//! On a protected connection, Sextant asks before it runs a statement that destroys data or
//! objects: `DROP`, `TRUNCATE`, `ALTER TABLE ... DROP COLUMN`, and `UPDATE` or `DELETE` without a
//! `WHERE` clause, also inside a `WITH` query or under `EXPLAIN ANALYZE`, which runs the
//! statement. The confirmation names what is affected, so [`Danger`] carries the names as they
//! are written.
//!
//! The checks read tokens with PostgreSQL's lexical rules ([`crate::lexer`]), so strings, quoted
//! identifiers, dollar quotes and comments never trigger them, and nesting is known: a `WHERE`
//! in a subquery doesn't count for the `UPDATE` around it. They don't know the whole grammar.
//! Where a statement can't be read, they don't guess danger: a check that cries wolf gets
//! clicked through. What they don't follow on purpose:
//!
//! - The bodies of functions, procedures, rules and `DO` blocks: defining them changes no data,
//!   and what a function does when called is not visible in the call.
//! - `PREPARE name AS DELETE ...` prepares without running; the `EXECUTE` that runs it can't be
//!   seen through.

use super::Script;
use super::words::{Word, qualified_name, text_of, words};

/// A destructive part of a statement, with what it affects as written in the SQL.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Danger {
    /// `DROP` of any kind of object.
    Drop {
        /// The kind of object, in upper case, such as `TABLE` or `MATERIALIZED VIEW`.
        object: String,
        /// What is dropped. Function names come with their arguments when written with them.
        names: Vec<String>,
    },
    /// `TRUNCATE`: every row of the tables goes.
    Truncate {
        /// The tables.
        tables: Vec<String>,
    },
    /// `DELETE` without `WHERE`: every row of the table goes.
    DeleteAll {
        /// The table.
        table: String,
    },
    /// `UPDATE` without `WHERE`: every row of the table changes.
    UpdateAll {
        /// The table.
        table: String,
    },
    /// `ALTER TABLE ... DROP COLUMN`: the columns' data goes.
    DropColumns {
        /// The table.
        table: String,
        /// The columns.
        columns: Vec<String>,
    },
}

/// A destructive statement of a script.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Found {
    /// The statement's index in [`Script::statements`].
    pub statement: usize,
    /// What it destroys.
    pub danger: Danger,
}

/// Every destructive part of every statement in `script`, in order.
pub fn script_dangers(script: &Script) -> Vec<Found> {
    script
        .statements()
        .iter()
        .enumerate()
        .flat_map(|(index, statement)| {
            dangers(script.sql(statement))
                .into_iter()
                .map(move |danger| Found {
                    statement: index,
                    danger,
                })
        })
        .collect()
}

/// The destructive parts of one statement, in the order they appear.
pub fn dangers(sql: &str) -> Vec<Danger> {
    let all = words(sql);
    let words = match explained(&all) {
        Explained::Plain => &all[..],
        Explained::Runs(from) => &all[from..],
        Explained::DoesNotRun => return Vec::new(),
    };
    let Some(first) = words.first() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if first.is("drop") {
        found.extend(drop(sql, words));
    } else if first.is("truncate") {
        found.extend(truncate(sql, words));
    } else if first.is("alter") {
        found.extend(drop_columns(sql, words));
    }
    if !defines_without_running(words) {
        found.extend(unfiltered_writes(sql, words));
    }
    found
}

/// Whether `sql` would let a read-only session write: it turns `default_transaction_read_only`
/// or `transaction_read_only` off, or starts a `READ WRITE` transaction. Sextant refuses these
/// on read-only connections; turning read-only back on, or `RESET`, which returns to the
/// session's starting value, is fine.
pub fn lifts_read_only(sql: &str) -> bool {
    const SETTINGS: [&str; 2] = ["default_transaction_read_only", "transaction_read_only"];
    let words = words(sql);
    let Some(first) = words.first() else {
        return false;
    };
    let read_write = words
        .windows(2)
        .any(|pair| pair[0].is("read") && pair[1].is("write"));
    // `BEGIN READ WRITE`, `START TRANSACTION READ WRITE`, `SET TRANSACTION READ WRITE`,
    // `SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE`.
    if first.is_any(&["begin", "start", "set"]) && read_write {
        return true;
    }
    if first.is("set") {
        let mut rest = &words[1..];
        if rest
            .first()
            .is_some_and(|word| word.is_any(&["session", "local"]))
        {
            rest = &rest[1..];
        }
        if let [name, assign, value, ..] = rest
            && name.is_any(&SETTINGS)
            && (assign.is("to") || assign.is_punct("="))
        {
            return !turns_on(value);
        }
    }
    // `SELECT set_config('default_transaction_read_only', 'off', false)`, and the like.
    let calls_set_config = words.iter().any(|word| word.is("set_config"));
    calls_set_config
        && words.iter().any(|word| {
            let unquoted = word.text.trim_matches('\'');
            word.text.starts_with('\'') && SETTINGS.iter().any(|s| unquoted.eq_ignore_ascii_case(s))
        })
}

/// Whether `sql` only reads data, so running it again, to export all of its rows, changes
/// nothing: a `SELECT`, `VALUES`, `TABLE` or `SHOW`, also after `WITH`, or a plain `EXPLAIN`.
///
/// Anything that writes makes it not only read: `INSERT`, `UPDATE`, `DELETE` or `MERGE`
/// anywhere in it (in a `WITH` query too), `SELECT ... INTO`, which creates a table, and
/// `EXPLAIN ANALYZE` of such a statement. Row locks (`FOR UPDATE`, `FOR NO KEY UPDATE`) only
/// read. Where a word can't be told apart from a writing one, such as a column named `delete`
/// without quotes, the statement is not taken as only reading. What functions the query calls
/// do is not visible: a `SELECT` of a function that writes counts as only reading, as it did
/// when the user ran it.
pub fn only_reads(sql: &str) -> bool {
    let all = words(sql);
    let words = match explained(&all) {
        Explained::Plain => &all[..],
        Explained::Runs(from) => &all[from..],
        Explained::DoesNotRun => return !all.is_empty(),
    };
    let Some(first) = words.first() else {
        return false;
    };
    if !first.is_any(&["select", "values", "table", "with", "show"]) {
        return false;
    }
    !words.iter().enumerate().any(|(at, word)| {
        if word.is_any(&["insert", "delete", "merge", "into"]) {
            return true;
        }
        // `FOR UPDATE` and `FOR NO KEY UPDATE` lock rows; any other `UPDATE` writes.
        let locks = at
            .checked_sub(1)
            .and_then(|before| words.get(before))
            .is_some_and(|before| before.is_any(&["for", "key"]));
        word.is("update") && !locks
    })
}

/// The one table a simple query reads, as it is written: `orders` in
/// `SELECT * FROM orders WHERE id > 10`, `sales."Orders"` in `TABLE sales."Orders"`. `None`
/// when the query is not a plain `SELECT` or `TABLE` of one table: with a join, a list of
/// tables, a subquery or function in `FROM`, `WITH`, or `UNION`, `INTERSECT` or `EXCEPT`.
pub fn source_table(sql: &str) -> Option<String> {
    /// The clauses that may follow the table of a one-table query.
    const CLAUSES: [&str; 9] = [
        "where", "group", "having", "window", "order", "limit", "offset", "fetch", "for",
    ];
    let words = words(sql);
    let first = words.first()?;
    let mut at = if first.is("table") {
        1
    } else if first.is("select") {
        1 + words
            .iter()
            .position(|word| word.depth == 0 && word.is("from"))?
    } else {
        return None;
    };
    if words.get(at)?.is("only") {
        at += 1;
    }
    let start = words.get(at)?.start;
    let (end, mut next) = qualified_name(&words, at)?;
    if words.get(next).is_some_and(|word| word.is_punct("*")) {
        next += 1;
    }
    // An alias: `AS name`, or a name that isn't a clause.
    if words.get(next).is_some_and(|word| word.is("as")) {
        next += 1;
        words.get(next).filter(|word| word.is_name())?;
        next += 1;
    } else if words
        .get(next)
        .is_some_and(|word| word.is_name() && !word.is_any(&CLAUSES))
    {
        next += 1;
    }
    let one_table = match words.get(next) {
        None => true,
        Some(word) => word.depth == 0 && word.is_any(&CLAUSES),
    };
    let combined = words[next..]
        .iter()
        .any(|word| word.depth == 0 && word.is_any(&["union", "intersect", "except"]));
    (one_table && !combined).then(|| sql[start..end].to_owned())
}

/// Whether a setting's value turns it on. `DEFAULT` returns to the session's starting value,
/// which on a read-only connection is on.
fn turns_on(value: &Word<'_>) -> bool {
    let unquoted = value.text.trim_matches('\'');
    ["on", "true", "yes", "1", "default"]
        .iter()
        .any(|on| unquoted.eq_ignore_ascii_case(on))
}

/// What an `EXPLAIN` in front of a statement means for it.
enum Explained {
    /// No `EXPLAIN`: the statement itself.
    Plain,
    /// `EXPLAIN ANALYZE` runs the statement that starts at this token.
    Runs(usize),
    /// A plain `EXPLAIN` only plans it.
    DoesNotRun,
}

/// Reads `EXPLAIN [ ( option [, ...] ) ]` or the old `EXPLAIN [ ANALYZE ] [ VERBOSE ]`.
fn explained(words: &[Word<'_>]) -> Explained {
    if !words.first().is_some_and(|word| word.is("explain")) {
        return Explained::Plain;
    }
    let mut analyze = false;
    let mut at = 1;
    if words.get(1).is_some_and(|word| word.is_punct("(")) {
        at = 2;
        while let Some(word) = words.get(at) {
            if word.depth == 0 && word.text == ")" {
                at += 1;
                break;
            }
            if word.depth == 1 && word.is("analyze") {
                // `ANALYZE`, `ANALYZE true`, `ANALYZE off`, ...
                analyze = words
                    .get(at + 1)
                    .is_none_or(|value| value.text == "," || value.text == ")" || turns_on(value));
            }
            at += 1;
        }
    } else {
        while let Some(word) = words.get(at) {
            if word.is_any(&["analyze", "analyse"]) {
                analyze = true;
            } else if !word.is("verbose") {
                break;
            }
            at += 1;
        }
    }
    if analyze {
        Explained::Runs(at)
    } else {
        Explained::DoesNotRun
    }
}

/// `CREATE [OR REPLACE] { FUNCTION | PROCEDURE | RULE }`, `PREPARE`, and `DO`: their SQL is
/// stored or prepared, not run.
fn defines_without_running(words: &[Word<'_>]) -> bool {
    let Some(first) = words.first() else {
        return false;
    };
    if first.is_any(&["prepare", "do"]) {
        return true;
    }
    if !first.is("create") {
        return false;
    }
    let next = if words.get(1).is_some_and(|word| word.is("or"))
        && words.get(2).is_some_and(|word| word.is("replace"))
    {
        3
    } else {
        1
    };
    words
        .get(next)
        .is_some_and(|word| word.is_any(&["function", "procedure", "rule"]))
}

/// The kinds of object `DROP` takes, longest first so `MATERIALIZED VIEW` wins over a shorter
/// match.
const DROP_OBJECTS: &[&[&str]] = &[
    &["text", "search", "configuration"],
    &["text", "search", "dictionary"],
    &["text", "search", "parser"],
    &["text", "search", "template"],
    &["foreign", "data", "wrapper"],
    &["access", "method"],
    &["event", "trigger"],
    &["foreign", "table"],
    &["materialized", "view"],
    &["operator", "class"],
    &["operator", "family"],
    &["procedural", "language"],
    &["user", "mapping"],
    &["owned", "by"],
    &["aggregate"],
    &["cast"],
    &["collation"],
    &["conversion"],
    &["database"],
    &["domain"],
    &["extension"],
    &["function"],
    &["group"],
    &["index"],
    &["language"],
    &["operator"],
    &["policy"],
    &["procedure"],
    &["publication"],
    &["role"],
    &["routine"],
    &["rule"],
    &["schema"],
    &["sequence"],
    &["server"],
    &["statistics"],
    &["subscription"],
    &["table"],
    &["tablespace"],
    &["transform"],
    &["trigger"],
    &["type"],
    &["user"],
    &["view"],
];

/// `DROP <object> [CONCURRENTLY] [IF EXISTS] name [, ...] [CASCADE | RESTRICT]`.
fn drop(sql: &str, words: &[Word<'_>]) -> Option<Danger> {
    let rest = &words[1..];
    let object = DROP_OBJECTS.iter().find(|object| {
        object.len() <= rest.len() && object.iter().zip(rest).all(|(name, word)| word.is(name))
    });
    let taken = object.map_or(1, |object| object.len());
    let object_words = rest.get(..taken)?;
    let object = object_words
        .iter()
        .map(|word| word.text.to_uppercase())
        .collect::<Vec<_>>()
        .join(" ");
    let mut rest = &rest[taken..];
    if rest.first().is_some_and(|word| word.is("concurrently")) {
        rest = &rest[1..];
    }
    if rest.len() >= 2 && rest[0].is("if") && rest[1].is("exists") {
        rest = &rest[2..];
    }
    Some(Danger::Drop {
        object,
        names: listed(sql, rest),
    })
}

/// `TRUNCATE [TABLE] [ONLY] name [*] [, ...] [options]`.
fn truncate(sql: &str, words: &[Word<'_>]) -> Option<Danger> {
    let mut rest = &words[1..];
    if rest.first().is_some_and(|word| word.is("table")) {
        rest = &rest[1..];
    }
    let tables = listed(sql, rest)
        .into_iter()
        .map(|table| strip_only(&table))
        .collect();
    Some(Danger::Truncate { tables })
}

/// The comma-separated items of a list, as written, without the options that end it.
fn listed(sql: &str, words: &[Word<'_>]) -> Vec<String> {
    const ENDINGS: [&str; 4] = ["cascade", "restrict", "restart", "continue"];
    let end = words
        .iter()
        .position(|word| word.depth == 0 && word.is_any(&ENDINGS))
        .unwrap_or(words.len());
    words[..end]
        .split(|word| word.depth == 0 && word.is_punct(","))
        .map(|item| text_of(sql, item).to_owned())
        .filter(|item| !item.is_empty())
        .collect()
}

/// A table name without `ONLY` before it and `*` after it.
fn strip_only(name: &str) -> String {
    let name = name.trim_end_matches('*').trim_end();
    match name.split_once(char::is_whitespace) {
        Some((only, rest)) if only.eq_ignore_ascii_case("only") => rest.trim_start().to_owned(),
        _ => name.to_owned(),
    }
}

/// `ALTER TABLE [IF EXISTS] [ONLY] name [*] action [, ...]`, where an action may be
/// `DROP [COLUMN] [IF EXISTS] column [RESTRICT | CASCADE]`.
fn drop_columns(sql: &str, words: &[Word<'_>]) -> Option<Danger> {
    let mut at = 1;
    if !words.get(at)?.is("table") {
        return None;
    }
    at += 1;
    if words.get(at)?.is("if") && words.get(at + 1)?.is("exists") {
        at += 2;
    }
    if words.get(at)?.is("only") {
        at += 1;
    }
    let start = words.get(at)?.start;
    let (end, mut next) = qualified_name(words, at)?;
    if words.get(next).is_some_and(|word| word.is_punct("*")) {
        next += 1;
    }
    let table = sql[start..end].to_owned();
    let columns: Vec<String> = words[next..]
        .split(|word| word.depth == 0 && word.is_punct(","))
        .filter_map(|action| dropped_column(sql, action))
        .collect();
    (!columns.is_empty()).then_some(Danger::DropColumns { table, columns })
}

/// The column an `ALTER TABLE` action drops, if it drops one.
fn dropped_column(sql: &str, action: &[Word<'_>]) -> Option<String> {
    const NOT_COLUMNS: [&str; 6] = [
        "constraint",
        "default",
        "not",
        "expression",
        "identity",
        "row",
    ];
    let mut at = 0;
    if !action.get(at)?.is("drop") {
        return None;
    }
    at += 1;
    if action.get(at)?.is("column") {
        at += 1;
    } else if action[at].is_any(&NOT_COLUMNS) {
        return None;
    }
    if action.get(at)?.is("if") && action.get(at + 1)?.is("exists") {
        at += 2;
    }
    let start = action.get(at)?.start;
    let (end, _) = qualified_name(action, at)?;
    Some(sql[start..end].to_owned())
}

/// Every `UPDATE` and `DELETE` in the statement that has no `WHERE`: at its start, as the body
/// of a `WITH` query, or as the main statement after one.
fn unfiltered_writes(sql: &str, words: &[Word<'_>]) -> Vec<Danger> {
    let mut found = Vec::new();
    for (at, word) in words.iter().enumerate() {
        if !word.is_any(&["update", "delete"]) {
            continue;
        }
        // Where a data-changing statement can start. Everywhere else these words are part of
        // something else: `FOR UPDATE`, `ON DELETE CASCADE`, `GRANT UPDATE`, `DO UPDATE`,
        // `THEN DELETE` and so on.
        let starts = match at.checked_sub(1).and_then(|before| words.get(before)) {
            None => true,
            Some(before) => before.text == "(" || before.text == ")",
        };
        if !starts {
            continue;
        }
        let extent = words[at + 1..]
            .iter()
            .take_while(|later| later.depth >= word.depth && later.text != ";");
        let mut filtered = false;
        for later in extent {
            if later.depth == word.depth && later.is("where") {
                filtered = true;
                break;
            }
        }
        if filtered {
            continue;
        }
        let deletes = word.is("delete");
        let mut name_at = at + 1;
        if deletes && words.get(name_at).is_some_and(|w| w.is("from")) {
            name_at += 1;
        }
        if words.get(name_at).is_some_and(|w| w.is("only")) {
            name_at += 1;
        }
        let Some(start) = words.get(name_at).map(|w| w.start) else {
            continue;
        };
        let Some((end, _)) = qualified_name(words, name_at) else {
            continue;
        };
        let table = sql[start..end].to_owned();
        found.push(if deletes {
            Danger::DeleteAll { table }
        } else {
            Danger::UpdateAll { table }
        });
    }
    found
}

#[cfg(test)]
mod tests;
