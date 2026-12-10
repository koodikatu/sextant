//! DDL for data types (enum, composite, domain, range and base types, and shell types), as
//! `pg_dump` writes it.

use std::fmt::Write as _;

use super::{Keywords, Statements, quote_literal};

/// What `pg_dump` reads about a data type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TypeDef {
    pub schema: String,
    pub name: String,
    pub kind: TypeDefKind,
    pub comment: Option<String>,
}

/// Which kind of type, with what only that kind has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TypeDefKind {
    Enum {
        /// The labels, in sort order.
        labels: Vec<String>,
    },
    Composite {
        attributes: Vec<AttributeDef>,
    },
    Domain(DomainDef),
    Range(RangeDef),
    Base(BaseDef),
    /// A shell type: a name reserved by `CREATE TYPE name` and not defined yet.
    Shell,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AttributeDef {
    pub name: String,
    /// `format_type`.
    pub data_type: String,
    /// The collation's schema and name, when it differs from the data type's.
    pub collation: Option<(String, String)>,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DomainDef {
    /// `format_type` of the base type, with its modifier.
    pub base_type: String,
    /// The collation's schema and name, when it differs from the base type's.
    pub collation: Option<(String, String)>,
    pub not_null: bool,
    /// The default: an expression, or for a default kept only as text, an SQL string.
    pub default: Option<String>,
    /// The check constraints, and from PostgreSQL 17 its `NOT NULL` constraint, in name order.
    pub constraints: Vec<DomainConstraintDef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DomainConstraintDef {
    pub name: String,
    /// `c` (check) or `n` (not null).
    pub kind: char,
    /// `pg_get_constraintdef`.
    pub definition: String,
    pub validated: bool,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RangeDef {
    /// `format_type` of the subtype.
    pub subtype: String,
    /// `format_type` of the multirange type.
    pub multirange: Option<String>,
    /// The operator class's schema and name, when it isn't the subtype's default.
    pub opclass: Option<(String, String)>,
    /// The collation's schema and name, when it differs from the subtype's.
    pub collation: Option<(String, String)>,
    /// As `regproc` prints them, `-` when there is none.
    pub canonical: String,
    pub subtype_diff: String,
}

/// A base type. The functions are as `regproc` prints them; the optional ones are `None` when
/// there is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BaseDef {
    /// `typlen`: `-1` for a variable length.
    pub length: i16,
    pub input: String,
    pub output: String,
    pub receive: Option<String>,
    pub send: Option<String>,
    pub typmod_in: Option<String>,
    pub typmod_out: Option<String>,
    pub analyze: Option<String>,
    pub collatable: bool,
    /// The default: an expression, or for a default kept only as text, an SQL string.
    pub default: Option<String>,
    pub subscript: Option<String>,
    /// `format_type` of the element type.
    pub element: Option<String>,
    pub category: String,
    pub preferred: bool,
    pub delimiter: String,
    /// `typalign`: `c`, `s`, `i` or `d`.
    pub align: char,
    /// `typstorage`: `p`, `e`, `x` or `m`.
    pub storage: char,
    pub by_value: bool,
}

/// The statements of a data type.
pub(crate) fn render_type(ty: &TypeDef, kw: &Keywords) -> String {
    let name = kw.qualify(&ty.schema, &ty.name);
    let mut out = Statements::default();
    match &ty.kind {
        TypeDefKind::Enum { labels } => {
            let labels: Vec<String> = labels
                .iter()
                .map(|label| format!("\n    {}", quote_literal(label)))
                .collect();
            out.push(format!(
                "CREATE TYPE {name} AS ENUM ({}\n)",
                labels.join(",")
            ));
            out.comment(&format!("TYPE {name}"), ty.comment.as_ref());
        }
        TypeDefKind::Composite { attributes } => {
            let lines: Vec<String> = attributes
                .iter()
                .map(|attribute| {
                    let mut line =
                        format!("\n\t{} {}", kw.quote(&attribute.name), attribute.data_type);
                    if let Some((schema, collation)) = &attribute.collation {
                        let _ = write!(line, " COLLATE {}", kw.qualify(schema, collation));
                    }
                    line
                })
                .collect();
            out.push(format!("CREATE TYPE {name} AS ({}\n)", lines.join(",")));
            out.comment(&format!("TYPE {name}"), ty.comment.as_ref());
            for attribute in attributes {
                let target = format!("COLUMN {name}.{}", kw.quote(&attribute.name));
                out.comment(&target, attribute.comment.as_ref());
            }
        }
        TypeDefKind::Domain(domain) => render_domain(ty, &name, domain, kw, &mut out),
        TypeDefKind::Range(range) => {
            let mut sql = format!(
                "CREATE TYPE {name} AS RANGE (\n    subtype = {}",
                range.subtype
            );
            if let Some(multirange) = &range.multirange {
                let _ = write!(sql, ",\n    multirange_type_name = {multirange}");
            }
            if let Some((schema, opclass)) = &range.opclass {
                let _ = write!(
                    sql,
                    ",\n    subtype_opclass = {}",
                    kw.qualify(schema, opclass)
                );
            }
            if let Some((schema, collation)) = &range.collation {
                let _ = write!(sql, ",\n    collation = {}", kw.qualify(schema, collation));
            }
            for (option, function) in [
                ("canonical", &range.canonical),
                ("subtype_diff", &range.subtype_diff),
            ] {
                if function != "-" {
                    let _ = write!(sql, ",\n    {option} = {function}");
                }
            }
            sql.push_str("\n)");
            out.push(sql);
            out.comment(&format!("TYPE {name}"), ty.comment.as_ref());
        }
        TypeDefKind::Base(base) => {
            out.push(base_type(&name, base));
            out.comment(&format!("TYPE {name}"), ty.comment.as_ref());
        }
        TypeDefKind::Shell => {
            out.push(format!("CREATE TYPE {name}"));
            out.comment(&format!("TYPE {name}"), ty.comment.as_ref());
        }
    }
    out.finish()
}

/// `CREATE DOMAIN` with its `NOT NULL`, default and valid check constraints, the comments on it
/// and on those constraints, then each constraint that isn't validated yet, added separately as
/// `pg_dump` adds it after the data.
fn render_domain(
    ty: &TypeDef,
    name: &str,
    domain: &DomainDef,
    kw: &Keywords,
    out: &mut Statements,
) {
    let mut sql = format!("CREATE DOMAIN {name} AS {}", domain.base_type);
    if let Some((schema, collation)) = &domain.collation {
        let _ = write!(sql, " COLLATE {}", kw.qualify(schema, collation));
    }
    // From PostgreSQL 17 the domain's NOT NULL is a constraint, named unless it has the name
    // PostgreSQL chooses.
    let not_null = domain.constraints.iter().find(|c| c.kind == 'n');
    if domain.not_null {
        match not_null {
            None => sql.push_str(" NOT NULL"),
            Some(constraint) if !constraint.validated => {}
            Some(constraint) if constraint.name == format!("{}_not_null", ty.name) => {
                sql.push_str(" NOT NULL");
            }
            Some(constraint) => {
                let _ = write!(
                    sql,
                    " CONSTRAINT {} {}",
                    kw.quote(&constraint.name),
                    constraint.definition
                );
            }
        }
    }
    if let Some(default) = &domain.default {
        let _ = write!(sql, " DEFAULT {default}");
    }
    let checks = domain
        .constraints
        .iter()
        .filter(|c| c.kind == 'c' && c.validated);
    for check in checks.clone() {
        let _ = write!(
            sql,
            "\n\tCONSTRAINT {} {}",
            kw.quote(&check.name),
            check.definition
        );
    }
    out.push(sql);
    out.comment(&format!("DOMAIN {name}"), ty.comment.as_ref());
    let constraint_comment = |out: &mut Statements, constraint: &DomainConstraintDef| {
        let target = format!("CONSTRAINT {} ON DOMAIN {name}", kw.quote(&constraint.name));
        out.comment(&target, constraint.comment.as_ref());
    };
    for check in checks {
        constraint_comment(out, check);
    }
    if let Some(constraint) = not_null.filter(|c| c.validated) {
        constraint_comment(out, constraint);
    }
    for constraint in domain.constraints.iter().filter(|c| !c.validated) {
        out.push(format!(
            "ALTER DOMAIN {name}\n    ADD CONSTRAINT {} {}",
            kw.quote(&constraint.name),
            constraint.definition
        ));
        constraint_comment(out, constraint);
    }
}

fn base_type(name: &str, base: &BaseDef) -> String {
    let length = if base.length == -1 {
        "variable".to_owned()
    } else {
        base.length.to_string()
    };
    let mut sql = format!(
        "CREATE TYPE {name} (\n    INTERNALLENGTH = {length},\n    INPUT = {},\n    OUTPUT = {}",
        base.input, base.output
    );
    for (option, function) in [
        ("RECEIVE", &base.receive),
        ("SEND", &base.send),
        ("TYPMOD_IN", &base.typmod_in),
        ("TYPMOD_OUT", &base.typmod_out),
        ("ANALYZE", &base.analyze),
    ] {
        if let Some(function) = function {
            let _ = write!(sql, ",\n    {option} = {function}");
        }
    }
    if base.collatable {
        sql.push_str(",\n    COLLATABLE = true");
    }
    if let Some(default) = &base.default {
        let _ = write!(sql, ",\n    DEFAULT = {default}");
    }
    if let Some(subscript) = &base.subscript {
        let _ = write!(sql, ",\n    SUBSCRIPT = {subscript}");
    }
    if let Some(element) = &base.element {
        let _ = write!(sql, ",\n    ELEMENT = {element}");
    }
    if base.category != "U" {
        let _ = write!(sql, ",\n    CATEGORY = {}", quote_literal(&base.category));
    }
    if base.preferred {
        sql.push_str(",\n    PREFERRED = true");
    }
    if base.delimiter != "," {
        let _ = write!(sql, ",\n    DELIMITER = {}", quote_literal(&base.delimiter));
    }
    let align = match base.align {
        'c' => Some("char"),
        's' => Some("int2"),
        'i' => Some("int4"),
        'd' => Some("double"),
        _ => None,
    };
    if let Some(align) = align {
        let _ = write!(sql, ",\n    ALIGNMENT = {align}");
    }
    let storage = match base.storage {
        'p' => Some("plain"),
        'e' => Some("external"),
        'x' => Some("extended"),
        'm' => Some("main"),
        _ => None,
    };
    if let Some(storage) = storage {
        let _ = write!(sql, ",\n    STORAGE = {storage}");
    }
    if base.by_value {
        sql.push_str(",\n    PASSEDBYVALUE");
    }
    sql.push_str("\n)");
    sql
}

#[cfg(test)]
mod tests;
