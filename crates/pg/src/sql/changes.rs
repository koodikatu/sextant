//! Which part of the schema a statement changes: the statements that create, alter, drop or
//! comment on objects (DDL), and what they name.
//!
//! After the user's session runs one of these, the views that show the schema model load the
//! parts it touched again, without a manual refresh. [`schema_change`] reads a statement's
//! words with the splitter's lexical rules ([`super`]), so strings, quoted identifiers, dollar
//! quotes and comments never count. It knows the statements' first words, not their whole
//! grammar, and errs on the side of loading more:
//!
//! - `CREATE`, `ALTER` and `DROP` of an object kind the model shows (tables, views, materialized
//!   views, sequences, functions and procedures, types and domains) name the kind and the
//!   objects, with their schema when it is written.
//! - Any statement about a schema changes the list of schemas.
//! - Kinds the model doesn't show, such as indexes, triggers, roles or databases, change
//!   nothing in it.
//! - `DROP ... CASCADE`, extensions, `DROP OWNED`, `REASSIGN OWNED` and kinds it doesn't know
//!   can change anything: the whole model loads again.
//!
//! Statements that change the schema in ways no word shows, such as a function that runs DDL
//! or a `DO` block, are not seen; a refresh brings their changes in.

use sextant_core::schema::SchemaObjectKind;

use super::Token;
use super::words::{Word, qualified_name, words};
use crate::complete::ident::identifier_name;
use crate::lexer::TokenKind;

/// A part of the schema a statement changes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SchemaChange {
    /// The list of schemas: `CREATE SCHEMA`, `DROP SCHEMA`, `ALTER SCHEMA ... RENAME`.
    Schemas,
    /// Objects of some kinds.
    Objects {
        /// The kinds whose lists may have changed, such as tables and the sequences that
        /// `serial` columns create. Empty when only columns changed.
        kinds: Vec<SchemaObjectKind>,
        /// The objects named, in order. Empty when the statement names none that can be read:
        /// then the kinds may have changed in any schema.
        names: Vec<ObjectName>,
        /// Whether the columns of the named relations may have changed.
        columns: bool,
    },
    /// Anything may have changed.
    Everything,
}

/// An object's name as a statement gives it: unquoted names folded to lower case, quoted ones
/// as written.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ObjectName {
    /// The schema written before the name. `None` when the name is unqualified: the server
    /// finds the object on the search path, and creates it in the first schema there.
    pub schema: Option<String>,
    /// The object's name.
    pub name: String,
}

/// Kinds of object the schema model shows, by the words that name them in DDL, longest first.
const KINDS: &[(&[&str], &[SchemaObjectKind], bool)] = &[
    (
        &["foreign", "table"],
        &[SchemaObjectKind::Table, SchemaObjectKind::Sequence],
        true,
    ),
    (
        &["materialized", "view"],
        &[SchemaObjectKind::MaterializedView],
        true,
    ),
    (
        &["table"],
        &[SchemaObjectKind::Table, SchemaObjectKind::Sequence],
        true,
    ),
    (&["view"], &[SchemaObjectKind::View], true),
    (&["sequence"], &[SchemaObjectKind::Sequence], false),
    (&["function"], &[SchemaObjectKind::Function], false),
    (&["procedure"], &[SchemaObjectKind::Function], false),
    (&["routine"], &[SchemaObjectKind::Function], false),
    (&["aggregate"], &[SchemaObjectKind::Function], false),
    (&["type"], &[SchemaObjectKind::Type], false),
    (&["domain"], &[SchemaObjectKind::Type], false),
];

/// The first words of kinds of object the model doesn't show, whose DDL changes nothing in it.
const UNSHOWN: &[&str] = &[
    "access",
    "cast",
    "collation",
    "constraint",
    "conversion",
    "database",
    "default",
    "event",
    "group",
    "index",
    "language",
    "large",
    "operator",
    "policy",
    "publication",
    "role",
    "rule",
    "server",
    "statistics",
    "subscription",
    "system",
    "tablespace",
    "text",
    "transform",
    "trigger",
    "user",
];

/// Words that may come between the verb and the kind of object.
const MODIFIERS: &[&str] = &[
    "or",
    "replace",
    "temp",
    "temporary",
    "unlogged",
    "global",
    "local",
    "recursive",
    "unique",
    "trusted",
    "procedural",
];

/// Words that may come between the kind of object and its name.
const BEFORE_NAME: &[&str] = &["if", "not", "exists", "only", "concurrently"];

/// The part of the schema `sql`, one statement, changes when it succeeds; `None` for a
/// statement that changes no part the schema model shows.
pub fn schema_change(sql: &str) -> Option<SchemaChange> {
    let words = words(sql);
    let first = words.first()?;
    let at = if first.is_any(&["create", "alter", "drop"]) {
        1
    } else if first.is("comment") && words.get(1).is_some_and(|word| word.is("on")) {
        2
    } else if first.is("reassign") {
        return Some(SchemaChange::Everything);
    } else {
        return None;
    };
    let commenting = first.is("comment");
    let mut at = at;
    while words.get(at).is_some_and(|word| word.is_any(MODIFIERS)) {
        at += 1;
    }
    let kind = words.get(at)?;
    if kind.is("schema") {
        return Some(SchemaChange::Schemas);
    }
    if kind.is("column") {
        // `COMMENT ON COLUMN [schema.]table.column`: the name before the last part.
        let name = match name_parts(&words, at + 1).as_slice() {
            [.., schema, table, _] => ObjectName {
                schema: Some(schema.clone()),
                name: table.clone(),
            },
            [table, _] => ObjectName {
                schema: None,
                name: table.clone(),
            },
            _ => return None,
        };
        return Some(SchemaChange::Objects {
            kinds: Vec::new(),
            names: vec![name],
            columns: true,
        });
    }
    let Some((length, kinds, relations)) = KINDS.iter().find_map(|(spelled, kinds, relations)| {
        spelled
            .iter()
            .enumerate()
            .all(|(i, part)| words.get(at + i).is_some_and(|word| word.is(part)))
            .then_some((spelled.len(), *kinds, *relations))
    }) else {
        if commenting || kind.is_any(UNSHOWN) || kind.kind != Token::Word {
            return None;
        }
        // Extensions, `DROP OWNED`, and kinds this doesn't know.
        return Some(SchemaChange::Everything);
    };
    if !commenting && cascades(&words) {
        return Some(SchemaChange::Everything);
    }
    let mut start = at + length;
    while words
        .get(start)
        .is_some_and(|word| word.is_any(BEFORE_NAME))
    {
        start += 1;
    }
    let several = first.is("drop");
    let mut names = object_names(&words, start, several);
    if first.is("alter")
        && let Some(target) = new_schema(&words)
        && let Some(name) = names.first()
    {
        // `ALTER ... SET SCHEMA other`: the object leaves its schema for `other`.
        names.push(ObjectName {
            schema: Some(target),
            name: name.name.clone(),
        });
    }
    Some(SchemaChange::Objects {
        kinds: kinds.to_vec(),
        names,
        columns: relations,
    })
}

/// Whether a statement ends with `CASCADE`, at its top level: it drops what depends on the
/// objects it drops, wherever that is.
fn cascades(words: &[Word<'_>]) -> bool {
    words
        .iter()
        .any(|word| word.depth == 0 && word.is("cascade"))
}

/// The schema of `SET SCHEMA name`, if the statement moves an object to another schema.
fn new_schema(words: &[Word<'_>]) -> Option<String> {
    let at = words
        .windows(2)
        .position(|pair| pair[0].depth == 0 && pair[0].is("set") && pair[1].is("schema"))?;
    name_parts(words, at + 2).pop()
}

/// The names starting at `words[at]`: one, or with `several` a list separated by commas. A
/// function's argument list after its name is skipped.
fn object_names(words: &[Word<'_>], at: usize, several: bool) -> Vec<ObjectName> {
    let mut names = Vec::new();
    let mut at = at;
    while let Some((_, next)) = qualified_name(words, at) {
        let mut parts = name_parts(words, at);
        let Some(name) = parts.pop() else {
            break;
        };
        names.push(ObjectName {
            schema: parts.pop(),
            name,
        });
        at = skip_parentheses(words, next);
        if !several || !words.get(at).is_some_and(|word| word.is_punct(",")) {
            break;
        }
        at += 1;
    }
    names
}

/// The parts of the qualified name at `words[at]`, folded.
fn name_parts(words: &[Word<'_>], at: usize) -> Vec<String> {
    let Some((_, next)) = qualified_name(words, at) else {
        return Vec::new();
    };
    words[at..next].iter().step_by(2).filter_map(fold).collect()
}

/// The name a word or quoted identifier stands for.
fn fold(word: &Word<'_>) -> Option<String> {
    let kind = match word.kind {
        Token::Word => TokenKind::Word,
        _ => TokenKind::QuotedIdentifier,
    };
    identifier_name(word.text, kind)
}

/// The position after the parenthesized list at `words[at]`, or `at` if there is none.
fn skip_parentheses(words: &[Word<'_>], at: usize) -> usize {
    let Some(open) = words.get(at).filter(|word| word.is_punct("(")) else {
        return at;
    };
    let depth = open.depth;
    words[at + 1..]
        .iter()
        .position(|word| word.depth == depth && word.is_punct(")"))
        .map_or(words.len(), |close| at + 1 + close + 1)
}

#[cfg(test)]
mod tests;
