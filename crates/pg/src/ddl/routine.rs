//! DDL for functions, procedures and aggregates, as `pg_dump` writes it.
//!
//! `pg_dump` doesn't use `pg_get_functiondef`: it assembles `CREATE FUNCTION` from the catalog
//! itself, with the argument lists, the result type and the SQL-standard body taken from the
//! server's functions. The renderer here follows it clause by clause.

use std::fmt::Write as _;

use super::{Keywords, Statements, quote_literal};

/// What `pg_dump` reads about a function, procedure or window function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FunctionDef {
    pub schema: String,
    pub name: String,
    /// `pg_proc.prokind`: `f`, `p` or `w`.
    pub kind: char,
    /// `pg_get_function_arguments`: with modes, names and defaults.
    pub arguments: String,
    /// `pg_get_function_identity_arguments`: what identifies it among its overloads.
    pub identity_arguments: String,
    /// `pg_get_function_result`; `None` for a procedure.
    pub result: Option<String>,
    pub language: String,
    /// The types of its `TRANSFORM FOR TYPE` clauses (`format_type`).
    pub transforms: Vec<String>,
    /// `pg_proc.provolatile`: `i`, `s` or `v`.
    pub volatility: char,
    pub strict: bool,
    pub security_definer: bool,
    pub leakproof: bool,
    /// `procost`, as the server prints it.
    pub cost: String,
    /// `prorows`, as the server prints it.
    pub rows: String,
    pub returns_set: bool,
    /// The support function, as `regproc` prints it, or `-`.
    pub support: String,
    /// `pg_proc.proparallel`: `s`, `r` or `u`.
    pub parallel: char,
    /// The `SET` clauses, as `name=value`.
    pub config: Vec<String>,
    pub body: FunctionBody,
    pub comment: Option<String>,
    /// `pronargs`.
    pub argument_count: i16,
}

/// How a function's body is stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FunctionBody {
    /// An SQL-standard body (`RETURN …` or `BEGIN ATOMIC … END`), from
    /// `pg_get_function_sqlbody`.
    Sql(String),
    /// A body given as a string: `prosrc`, and for a C function the library in `probin`
    /// (empty otherwise).
    Source { source: String, library: String },
}

/// What `pg_dump` reads about an aggregate. The functions and types are as `regproc` and
/// `regtype` print them, `-` where there is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AggregateDef {
    pub schema: String,
    pub name: String,
    pub arguments: String,
    pub identity_arguments: String,
    /// `pronargs`: an aggregate without arguments is written `(*)`.
    pub argument_count: i16,
    /// `pg_aggregate.aggkind`: `n` (normal), `o` (ordered-set) or `h` (hypothetical-set).
    pub kind: char,
    pub transition: String,
    pub state_type: String,
    pub state_space: i32,
    pub initial: Option<String>,
    pub final_function: String,
    pub final_extra: bool,
    /// `aggfinalmodify`: `r`, `s` or `w`.
    pub final_modify: char,
    pub combine: String,
    pub serial: String,
    pub deserial: String,
    pub moving_transition: String,
    pub moving_inverse: String,
    pub moving_state_type: String,
    pub moving_state_space: i32,
    pub moving_initial: Option<String>,
    pub moving_final: String,
    pub moving_final_extra: bool,
    pub moving_final_modify: char,
    /// The sort operator's schema and name.
    pub sort_operator: Option<(String, String)>,
    pub support: String,
    pub parallel: char,
    pub comment: Option<String>,
}

/// The configuration parameters whose values are lists of quoted names: `pg_dump` writes each
/// element of their lists as a string of its own.
const LIST_PARAMETERS: [&str; 8] = [
    "local_preload_libraries",
    "oauth_validator_libraries",
    "output_plugin_libraries",
    "search_path",
    "session_preload_libraries",
    "shared_preload_libraries",
    "temp_tablespaces",
    "unix_socket_directories",
];

/// The statements of a function or procedure.
pub(crate) fn render_function(function: &FunctionDef, kw: &Keywords) -> String {
    let keyword = if function.kind == 'p' {
        "PROCEDURE"
    } else {
        "FUNCTION"
    };
    let schema = kw.quote(&function.schema);
    let name = kw.quote(&function.name);
    let mut sql = format!("CREATE {keyword} {schema}.{name}({})", function.arguments);
    if function.kind != 'p'
        && let Some(result) = &function.result
    {
        let _ = write!(sql, " RETURNS {result}");
    }
    let _ = write!(sql, "\n    LANGUAGE {}", kw.quote(&function.language));
    if !function.transforms.is_empty() {
        let transforms: Vec<String> = function
            .transforms
            .iter()
            .map(|ty| format!("FOR TYPE {ty}"))
            .collect();
        let _ = write!(sql, " TRANSFORM {}", transforms.join(", "));
    }
    if function.kind == 'w' {
        sql.push_str(" WINDOW");
    }
    match function.volatility {
        'i' => sql.push_str(" IMMUTABLE"),
        's' => sql.push_str(" STABLE"),
        _ => {}
    }
    for (set, clause) in [
        (function.strict, " STRICT"),
        (function.security_definer, " SECURITY DEFINER"),
        (function.leakproof, " LEAKPROOF"),
    ] {
        if set {
            sql.push_str(clause);
        }
    }
    // COST and ROWS only when they differ from the defaults, which depend on the language.
    let default_cost = if matches!(function.language.as_str(), "internal" | "c") {
        "1"
    } else {
        "100"
    };
    if function.cost != "0" && function.cost != default_cost {
        let _ = write!(sql, " COST {}", function.cost);
    }
    if function.returns_set && function.rows != "0" && function.rows != "1000" {
        let _ = write!(sql, " ROWS {}", function.rows);
    }
    if function.support != "-" {
        let _ = write!(sql, " SUPPORT {}", function.support);
    }
    push_parallel(
        &mut sql,
        function.parallel,
        " PARALLEL SAFE",
        " PARALLEL RESTRICTED",
    );
    for item in &function.config {
        let Some((parameter, value)) = item.split_once('=') else {
            continue;
        };
        let _ = write!(sql, "\n    SET {} TO ", kw.quote(parameter));
        if LIST_PARAMETERS.contains(&parameter.to_ascii_lowercase().as_str()) {
            if let Some(elements) = split_guc_list(value) {
                if elements.is_empty() {
                    sql.push_str("NULL");
                }
                let quoted: Vec<String> = elements.iter().map(|e| quote_literal(e)).collect();
                sql.push_str(&quoted.join(", "));
            }
        } else {
            sql.push_str(&quote_literal(value));
        }
    }
    let _ = write!(sql, "\n    {}", body(&function.body));

    let mut out = Statements::default();
    out.push(sql);
    let target = format!("{keyword} {schema}.{name}({})", function.identity_arguments);
    out.comment(&target, function.comment.as_ref());
    out.finish()
}

/// The `AS` clause, or the SQL-standard body.
fn body(body: &FunctionBody) -> String {
    match body {
        FunctionBody::Sql(sql) => sql.clone(),
        FunctionBody::Source { source, library } if !library.is_empty() => {
            let mut text = format!("AS {}", quote_literal(library));
            if !source.is_empty() {
                // Next to a library, the symbol is dollar-quoted only when it needs quoting.
                let symbol = if source.contains(['\'', '\\']) {
                    dollar_quote(source)
                } else {
                    quote_literal(source)
                };
                let _ = write!(text, ", {symbol}");
            }
            text
        }
        FunctionBody::Source { source, .. } => format!("AS {}", dollar_quote(source)),
    }
}

/// The statements of an aggregate.
pub(crate) fn render_aggregate(aggregate: &AggregateDef, kw: &Keywords) -> String {
    let schema = kw.quote(&aggregate.schema);
    let name = kw.quote(&aggregate.name);
    let signature = |arguments: &str| {
        if aggregate.argument_count == 0 {
            format!("{name}(*)")
        } else {
            format!("{name}({arguments})")
        }
    };
    // The modify flag that `CREATE AGGREGATE` assumes when none is given.
    let default_modify = if aggregate.kind == 'n' { 'r' } else { 'w' };
    let mut details = format!(
        "    SFUNC = {},\n    STYPE = {}",
        aggregate.transition, aggregate.state_type
    );
    if aggregate.state_space != 0 {
        let _ = write!(details, ",\n    SSPACE = {}", aggregate.state_space);
    }
    if let Some(initial) = &aggregate.initial {
        let _ = write!(details, ",\n    INITCOND = {}", quote_literal(initial));
    }
    if aggregate.final_function != "-" {
        let _ = write!(details, ",\n    FINALFUNC = {}", aggregate.final_function);
        if aggregate.final_extra {
            details.push_str(",\n    FINALFUNC_EXTRA");
        }
        push_modify(
            &mut details,
            "FINALFUNC_MODIFY",
            aggregate.final_modify,
            default_modify,
        );
    }
    for (option, function) in [
        ("COMBINEFUNC", &aggregate.combine),
        ("SERIALFUNC", &aggregate.serial),
        ("DESERIALFUNC", &aggregate.deserial),
    ] {
        if function != "-" {
            let _ = write!(details, ",\n    {option} = {function}");
        }
    }
    if aggregate.moving_transition != "-" {
        let _ = write!(
            details,
            ",\n    MSFUNC = {},\n    MINVFUNC = {},\n    MSTYPE = {}",
            aggregate.moving_transition, aggregate.moving_inverse, aggregate.moving_state_type
        );
    }
    if aggregate.moving_state_space != 0 {
        let _ = write!(details, ",\n    MSSPACE = {}", aggregate.moving_state_space);
    }
    if let Some(initial) = &aggregate.moving_initial {
        let _ = write!(details, ",\n    MINITCOND = {}", quote_literal(initial));
    }
    if aggregate.moving_final != "-" {
        let _ = write!(details, ",\n    MFINALFUNC = {}", aggregate.moving_final);
        if aggregate.moving_final_extra {
            details.push_str(",\n    MFINALFUNC_EXTRA");
        }
        push_modify(
            &mut details,
            "MFINALFUNC_MODIFY",
            aggregate.moving_final_modify,
            default_modify,
        );
    }
    if let Some((operator_schema, operator)) = &aggregate.sort_operator {
        let _ = write!(
            details,
            ",\n    SORTOP = OPERATOR({}.{operator})",
            kw.quote(operator_schema)
        );
    }
    if aggregate.support != "-" {
        let _ = write!(details, ",\n    SUPPORT = {}", aggregate.support);
    }
    if aggregate.kind == 'h' {
        details.push_str(",\n    HYPOTHETICAL");
    }
    push_parallel(
        &mut details,
        aggregate.parallel,
        ",\n    PARALLEL = safe",
        ",\n    PARALLEL = restricted",
    );

    let mut out = Statements::default();
    out.push(format!(
        "CREATE AGGREGATE {schema}.{} (\n{details}\n)",
        signature(&aggregate.arguments)
    ));
    let target = format!(
        "AGGREGATE {schema}.{}",
        signature(&aggregate.identity_arguments)
    );
    out.comment(&target, aggregate.comment.as_ref());
    out.finish()
}

fn push_parallel(sql: &mut String, parallel: char, safe: &str, restricted: &str) {
    match parallel {
        's' => sql.push_str(safe),
        'r' => sql.push_str(restricted),
        _ => {}
    }
}

fn push_modify(details: &mut String, option: &str, modify: char, default: char) {
    if modify == default {
        return;
    }
    let value = match modify {
        'r' => "READ_ONLY",
        's' => "SHAREABLE",
        'w' => "READ_WRITE",
        _ => return,
    };
    let _ = write!(details, ",\n    {option} = {value}");
}

/// `text` dollar-quoted as `pg_dump` quotes it: between `$$`, or, when the text contains a
/// `$`, between the shortest tag made of `_` and `X` whose opening part it doesn't contain.
pub(crate) fn dollar_quote(text: &str) -> String {
    const SUFFIXES: &[u8] = b"_XXXXXXX";
    let mut delimiter = String::from("$");
    let mut next = 0;
    while text.contains(&delimiter) {
        delimiter.push(char::from(SUFFIXES[next]));
        next = (next + 1) % SUFFIXES.len();
    }
    delimiter.push('$');
    format!("{delimiter}{text}{delimiter}")
}

/// The elements of a list-valued setting as the server stores it in `proconfig`: separated by
/// commas, each either a plain word or a name in double quotes with `""` for a quote, around
/// optional white space. `None` if it isn't such a list. Like `SplitGUCList` in `pg_dump`.
pub(crate) fn split_guc_list(value: &str) -> Option<Vec<String>> {
    let mut elements = Vec::new();
    let mut rest = value.trim_start_matches(is_space);
    if rest.is_empty() {
        return Some(elements);
    }
    loop {
        if let Some(quoted) = rest.strip_prefix('"') {
            let mut element = String::new();
            let mut chars = quoted.char_indices();
            let end = loop {
                let (at, c) = chars.next()?;
                if c != '"' {
                    element.push(c);
                } else if quoted[at + 1..].starts_with('"') {
                    element.push('"');
                    chars.next();
                } else {
                    break at + 1;
                }
            };
            elements.push(element);
            rest = &quoted[end..];
        } else {
            let end = rest
                .find(|c: char| c == ',' || is_space(c))
                .unwrap_or(rest.len());
            if end == 0 {
                return None;
            }
            elements.push(rest[..end].to_owned());
            rest = &rest[end..];
        }
        rest = rest.trim_start_matches(is_space);
        if let Some(after) = rest.strip_prefix(',') {
            rest = after.trim_start_matches(is_space);
        } else if rest.is_empty() {
            return Some(elements);
        } else {
            return None;
        }
    }
}

/// White space as C's `isspace` sees it in the C locale.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r')
}

#[cfg(test)]
mod tests;
