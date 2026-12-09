//! Identifiers as PostgreSQL reads and writes them: folding unquoted names to lowercase, and
//! quoting a name only when it has to be, as `quote_ident()` does.

use std::borrow::Cow;

use crate::lexer::TokenKind;

/// The key words that can't always stand as a bare identifier: every category but unreserved
/// (reserved, type or function name, and column name key words), in byte order. The union of
/// every supported major version, so that a name is quoted when any of them needs it: a script
/// can run on any server, and quoting a name that doesn't need it changes nothing. Older
/// versions need fewer: [`RESERVED_SINCE_17`] are unreserved in 16 and not key words in 15. The
/// `pg_complete` integration test checks the list against `pg_get_keywords()` of each server.
const QUOTED_KEYWORDS: &[&str] = &[
    "all",
    "analyse",
    "analyze",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "asymmetric",
    "authorization",
    "between",
    "bigint",
    "binary",
    "bit",
    "boolean",
    "both",
    "case",
    "cast",
    "char",
    "character",
    "check",
    "coalesce",
    "collate",
    "collation",
    "column",
    "concurrently",
    "constraint",
    "create",
    "cross",
    "current_catalog",
    "current_date",
    "current_role",
    "current_schema",
    "current_time",
    "current_timestamp",
    "current_user",
    "dec",
    "decimal",
    "default",
    "deferrable",
    "desc",
    "distinct",
    "do",
    "else",
    "end",
    "except",
    "exists",
    "extract",
    "false",
    "fetch",
    "float",
    "for",
    "foreign",
    "freeze",
    "from",
    "full",
    "grant",
    "greatest",
    "group",
    "grouping",
    "having",
    "ilike",
    "in",
    "initially",
    "inner",
    "inout",
    "int",
    "integer",
    "intersect",
    "interval",
    "into",
    "is",
    "isnull",
    "join",
    "json",
    "json_array",
    "json_arrayagg",
    "json_exists",
    "json_object",
    "json_objectagg",
    "json_query",
    "json_scalar",
    "json_serialize",
    "json_table",
    "json_value",
    "lateral",
    "leading",
    "least",
    "left",
    "like",
    "limit",
    "localtime",
    "localtimestamp",
    "merge_action",
    "national",
    "natural",
    "nchar",
    "none",
    "normalize",
    "not",
    "notnull",
    "null",
    "nullif",
    "numeric",
    "offset",
    "on",
    "only",
    "or",
    "order",
    "out",
    "outer",
    "overlaps",
    "overlay",
    "placing",
    "position",
    "precision",
    "primary",
    "real",
    "references",
    "returning",
    "right",
    "row",
    "select",
    "session_user",
    "setof",
    "similar",
    "smallint",
    "some",
    "substring",
    "symmetric",
    "system_user",
    "table",
    "tablesample",
    "then",
    "time",
    "timestamp",
    "to",
    "trailing",
    "treat",
    "trim",
    "true",
    "union",
    "unique",
    "user",
    "using",
    "values",
    "varchar",
    "variadic",
    "verbose",
    "when",
    "where",
    "window",
    "with",
    "xmlattributes",
    "xmlconcat",
    "xmlelement",
    "xmlexists",
    "xmlforest",
    "xmlnamespaces",
    "xmlparse",
    "xmlpi",
    "xmlroot",
    "xmlserialize",
    "xmltable",
];

/// The key words of [`QUOTED_KEYWORDS`] that PostgreSQL 16 still has as unreserved. They became
/// column name key words in 17, with SQL/JSON's functions and `MERGE ... RETURNING`.
pub const RESERVED_SINCE_17: &[&str] = &[
    "json",
    "json_exists",
    "json_query",
    "json_scalar",
    "json_serialize",
    "json_table",
    "json_value",
    "merge_action",
];

/// Whether `word` is a key word that a name must be quoted to be on some supported server: any
/// key word that isn't unreserved there, in any letter case.
pub fn is_quoted_keyword(word: &str) -> bool {
    if word.is_empty() || !word.is_ascii() {
        return false;
    }
    QUOTED_KEYWORDS
        .binary_search_by(|keyword| {
            keyword
                .bytes()
                .cmp(word.bytes().map(|byte| byte.to_ascii_lowercase()))
        })
        .is_ok()
}

/// `name` as it must be written in SQL to mean exactly that name: bare when PostgreSQL reads it
/// back unchanged, otherwise in double quotes, with quotes inside doubled. Like the server's
/// `quote_ident()`, a name is bare only if it is lowercase ASCII letters, digits and
/// underscores, doesn't start with a digit, and isn't a key word that needs quoting.
pub fn quote_identifier(name: &str) -> Cow<'_, str> {
    let mut bytes = name.bytes();
    let safe = bytes
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first == b'_')
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !is_quoted_keyword(name);
    if safe {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(format!("\"{}\"", name.replace('"', "\"\"")))
    }
}

/// The name a word or quoted identifier token stands for: an unquoted word folded to lowercase
/// (ASCII letters only, as the server does in UTF-8 databases), a quoted identifier without its
/// quotes and with doubled quotes made single. `None` for any other kind of token.
///
/// A Unicode-escaped identifier (`U&"d\0061t"`) keeps its escapes: completion only compares it
/// with names, and such names are rare.
pub fn identifier_name(token: &str, kind: TokenKind) -> Option<String> {
    match kind {
        TokenKind::Word => Some(token.to_ascii_lowercase()),
        TokenKind::QuotedIdentifier => Some(unquote(token)),
        _ => None,
    }
}

/// The text inside a quoted identifier token, terminated or not.
fn unquote(token: &str) -> String {
    let inner = token
        .strip_prefix("U&")
        .or_else(|| token.strip_prefix("u&"))
        .unwrap_or(token);
    let inner = inner.strip_prefix('"').unwrap_or(inner);
    let mut name = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' && chars.next_if_eq(&'"').is_none() {
            break;
        }
        name.push(c);
    }
    name
}

/// The schemas in a `search_path` setting, in order: unquoted names folded to lowercase, quoted
/// ones as written, and `$user` replaced by `user`. Empty entries are left out.
pub fn parse_search_path(setting: &str, user: &str) -> Vec<String> {
    let mut schemas = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut was_quoted = false;
    let mut chars = setting.chars().peekable();
    let mut push = |current: &mut String, was_quoted: &mut bool| {
        let raw = std::mem::take(current);
        let name = if *was_quoted {
            raw
        } else {
            raw.trim().to_ascii_lowercase()
        };
        *was_quoted = false;
        if name == "$user" {
            schemas.push(user.to_owned());
        } else if !name.is_empty() {
            schemas.push(name);
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted => {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current.push('"');
                } else {
                    quoted = false;
                }
            }
            '"' => {
                quoted = true;
                was_quoted = true;
                current.clear();
            }
            ',' if !quoted => push(&mut current, &mut was_quoted),
            c if quoted || !was_quoted => current.push(c),
            // White space after a closing quote.
            _ => {}
        }
    }
    push(&mut current, &mut was_quoted);
    schemas
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keywords_reserved_since_17_are_quoted() {
        for word in RESERVED_SINCE_17 {
            assert!(is_quoted_keyword(word), "{word}");
            assert_eq!(quote_identifier(word), format!("\"{word}\""));
        }
    }

    #[test]
    fn the_keyword_list_is_sorted_and_lowercase() {
        assert!(QUOTED_KEYWORDS.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(
            QUOTED_KEYWORDS
                .iter()
                .all(|word| word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
        );
    }

    #[test]
    fn only_keywords_that_need_it_are_quoted() {
        assert!(is_quoted_keyword("select"));
        assert!(is_quoted_keyword("SELECT"));
        assert!(is_quoted_keyword("user"));
        assert!(is_quoted_keyword("join"));
        assert!(!is_quoted_keyword("name"));
        assert!(!is_quoted_keyword("type"));
        assert!(!is_quoted_keyword(""));
        assert!(!is_quoted_keyword("sélect"));
    }

    #[test]
    fn names_are_quoted_like_quote_ident() {
        assert_eq!(quote_identifier("orders"), "orders");
        assert_eq!(quote_identifier("_tmp1"), "_tmp1");
        assert_eq!(quote_identifier("name"), "name");
        assert_eq!(quote_identifier("Orders"), "\"Orders\"");
        assert_eq!(quote_identifier("order"), "\"order\"");
        assert_eq!(quote_identifier("user"), "\"user\"");
        assert_eq!(quote_identifier("1st"), "\"1st\"");
        assert_eq!(quote_identifier("a b"), "\"a b\"");
        assert_eq!(quote_identifier("a$b"), "\"a$b\"");
        assert_eq!(quote_identifier("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(quote_identifier("café"), "\"café\"");
        assert_eq!(quote_identifier(""), "\"\"");
    }

    #[test]
    fn tokens_name_what_the_server_resolves() {
        assert_eq!(
            identifier_name("Orders", TokenKind::Word).as_deref(),
            Some("orders")
        );
        assert_eq!(
            identifier_name("\"Orders\"", TokenKind::QuotedIdentifier).as_deref(),
            Some("Orders")
        );
        assert_eq!(
            identifier_name("\"a\"\"b\"", TokenKind::QuotedIdentifier).as_deref(),
            Some("a\"b")
        );
        assert_eq!(
            identifier_name("\"open", TokenKind::QuotedIdentifier).as_deref(),
            Some("open")
        );
        assert_eq!(
            identifier_name("\"ends with \"\"\"", TokenKind::QuotedIdentifier).as_deref(),
            Some("ends with \"")
        );
        assert_eq!(
            identifier_name("U&\"x\"", TokenKind::QuotedIdentifier).as_deref(),
            Some("x")
        );
        assert_eq!(identifier_name("'x'", TokenKind::String), None);
    }

    #[test]
    fn search_paths_are_split_like_the_server_does() {
        assert_eq!(
            parse_search_path("\"$user\", public", "alice"),
            vec!["alice", "public"]
        );
        assert_eq!(
            parse_search_path("Sales,\"Mixed Case\" , \"a,b\",,Last", "u"),
            vec!["sales", "Mixed Case", "a,b", "last"]
        );
        assert_eq!(parse_search_path("$user", "bob"), vec!["bob"]);
        assert_eq!(parse_search_path("", "bob"), Vec::<String>::new());
        assert_eq!(parse_search_path("\"q\"\"uote\"", "u"), vec!["q\"uote"]);
    }
}
