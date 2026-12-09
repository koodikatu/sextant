//! What surrounds the cursor in a SQL script: the statement it is in, the word being typed, the
//! names before a dot, which clause the cursor is in, and the tables, aliases and common table
//! expressions visible there.
//!
//! The analysis is lexical and forgiving, not a parser: it reads [`lexer`] tokens, follows
//! parentheses, and recognizes the key words that start clauses. Half-typed and wrong SQL still
//! gives the best guess it can, and never an error, because the text being edited is usually
//! incomplete.

use std::ops::Range;

use super::ident::{identifier_name, is_quoted_keyword};
use crate::lexer::{self, TokenKind};

/// What can go at the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Position {
    /// The start of a statement: a command such as `SELECT` or `UPDATE`.
    Statement,
    /// The name of a table or view: after `FROM`, `JOIN`, `UPDATE`, `INSERT INTO`, `TRUNCATE`.
    Relation,
    /// After a table name in a clause: an alias, or a key word that continues the statement.
    AfterRelation(RelationClause),
    /// An expression: the select list, `WHERE`, `ON`, `GROUP BY`, `ORDER BY`, `HAVING`,
    /// function arguments.
    Expression,
    /// A column of the statement's target table: the column list of `INSERT INTO t (...)`, or
    /// the left side of an assignment in `UPDATE t SET`.
    TargetColumn,
    /// Where a new name is being defined, such as an alias after `AS` or the name in
    /// `CREATE TABLE`: nothing to suggest.
    NewName,
    /// Anywhere else: only key words, once something is typed.
    Other,
}

/// The clause a relation was named in, for [`Position::AfterRelation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RelationClause {
    /// `FROM`, or `USING` in a `DELETE`.
    From,
    /// `JOIN`.
    Join,
    /// `UPDATE`.
    Update,
    /// `INSERT INTO`.
    Into,
    /// `TRUNCATE`, `TABLE`, `ANALYZE` and other commands that name tables.
    Command,
}

/// A schema-qualified or unqualified relation name, as the statement writes it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RelationName {
    /// The schema, when the name is qualified.
    pub schema: Option<String>,
    /// The relation's name.
    pub name: String,
}

/// A relation the statement reads or writes: a table or view, a common table expression, a
/// subquery or a function in `FROM`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RelationRef {
    /// The name the statement refers to it by: its alias, or its own name.
    pub reference: String,
    /// Whether the reference is an alias the statement gave it.
    pub aliased: bool,
    /// The table or view, when it is one, and not a common table expression, a subquery or a
    /// function.
    pub relation: Option<RelationName>,
    /// Column names the statement itself gives: a column alias list (`AS t(a, b)`), or the
    /// select list of a subquery or common table expression. Empty when unknown.
    pub columns: Vec<String>,
}

/// A common table expression (`WITH name AS (...)`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Cte {
    /// Its name.
    pub name: String,
    /// Its column names, when they are known.
    pub columns: Vec<String>,
}

/// What surrounds the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorContext {
    /// The bytes a suggestion replaces: the word or quoted identifier the cursor is in or right
    /// after, or an empty range at the cursor.
    pub replace: Range<usize>,
    /// What has been typed of the word, up to the cursor, without an opening quote.
    pub prefix: String,
    /// Whether the word is a quoted identifier.
    pub quoted: bool,
    /// The names before the word, each followed by a dot: `["s", "t"]` in `s.t.c`.
    pub qualifier: Vec<String>,
    /// What can go at the cursor.
    pub position: Position,
    /// The relations visible at the cursor: those of its own query first, then those of the
    /// queries around it.
    pub scope: Vec<RelationRef>,
    /// The common table expressions of the statement.
    pub ctes: Vec<Cte>,
    /// The table an `INSERT` or `UPDATE` writes, for [`Position::TargetColumn`].
    pub target: Option<RelationRef>,
}

/// What surrounds the byte `cursor` of `text`, or `None` where nothing can be completed: in a
/// string, a comment, a number or a parameter. A cursor past the end, or inside a character,
/// counts as being at the nearest character boundary before it.
pub fn analyze(text: &str, cursor: usize) -> Option<CursorContext> {
    let mut cursor = cursor.min(text.len());
    while !text.is_char_boundary(cursor) {
        cursor -= 1;
    }
    // One pass over the text up to the end of the cursor's statement: the statement's tokens
    // that aren't white space or comments, and the token the cursor is in or right after. Every
    // `;` ends a statement, even inside parentheses: while typing, parentheses are often
    // unbalanced, and one statement's mistake shouldn't swallow the next.
    let mut statement_tokens: Vec<lexer::Token> = Vec::new();
    let mut at = None;
    for token in lexer::tokenize(text) {
        if token.start() < cursor && cursor <= token.end() {
            at = Some(token.clone());
        }
        if token.kind() == TokenKind::Semicolon {
            if token.start() < cursor {
                statement_tokens.clear();
                continue;
            }
            break;
        }
        if !token.kind().is_trivia() {
            statement_tokens.push(token);
        }
    }
    let at = at.as_ref();
    let (replace, prefix, quoted) = match at {
        Some(token) if token.kind() == TokenKind::Word => {
            (token.range(), text[token.start()..cursor].to_owned(), false)
        }
        Some(token)
            if token.kind() == TokenKind::QuotedIdentifier
                && (cursor < token.end() || !token.is_terminated()) =>
        {
            let open = token.start() + text[token.start()..].find('"')? + 1;
            if cursor < open {
                return None;
            }
            if !token.is_terminated() {
                // The opening quote swallows the rest of the text. Analyze it as if the name
                // ended at the cursor, so that the rest of the statement still counts.
                let closed = format!("{}\"{}", &text[..cursor], &text[cursor..]);
                let mut context = analyze(&closed, cursor)?;
                context.replace = token.start()..cursor;
                return Some(context);
            }
            (token.range(), text[open..cursor].to_owned(), true)
        }
        Some(token) if is_inside(token, cursor) => return None,
        _ => (cursor..cursor, String::new(), false),
    };

    // Without the word being typed: it is not part of the statement yet.
    let significant: Vec<Tok<'_>> = statement_tokens
        .iter()
        .filter(|token| replace.is_empty() || token.start() != replace.start)
        .map(|token| Tok {
            kind: token.kind(),
            text: &text[token.range()],
            start: token.start(),
        })
        .collect();
    let pos = significant
        .iter()
        .position(|tok| tok.start >= replace.start)
        .unwrap_or(significant.len());
    let statement = Statement::new(&significant);

    let mut head = pos;
    let mut qualifier = Vec::new();
    while head >= 2
        && statement.tokens[head - 1].kind == TokenKind::Dot
        && statement.tokens[head - 2].is_name()
    {
        qualifier.push(statement.tokens[head - 2].name().unwrap_or_default());
        head -= 2;
    }
    qualifier.reverse();

    let group = statement.group_before(head);
    let position = statement.position(head, group);
    let (scope, ctes, target) = statement.scope(group);
    Some(CursorContext {
        replace,
        prefix,
        quoted,
        qualifier,
        position,
        scope,
        ctes,
        target,
    })
}

/// Whether the cursor is inside `token` (or at its end, where typing would extend it), in a
/// kind of token where nothing is completed.
fn is_inside(token: &lexer::Token, cursor: usize) -> bool {
    use TokenKind::*;
    match token.kind() {
        String | DollarString | QuotedIdentifier | BlockComment => {
            cursor < token.end() || !token.is_terminated()
        }
        LineComment | Number | Parameter => true,
        _ => false,
    }
}

/// A token of the statement.
#[derive(Clone, Copy, Debug)]
struct Tok<'a> {
    kind: TokenKind,
    text: &'a str,
    start: usize,
}

impl Tok<'_> {
    /// Whether the token is the key word `word`, in any letter case.
    fn is(&self, word: &str) -> bool {
        self.kind == TokenKind::Word && self.text.eq_ignore_ascii_case(word)
    }

    /// Whether the token is one of the key words `words` (lowercase).
    fn is_any(&self, words: &[&str]) -> bool {
        words.iter().any(|word| self.is(word))
    }

    /// Whether the token is a word or a quoted identifier.
    fn is_name(&self) -> bool {
        matches!(self.kind, TokenKind::Word | TokenKind::QuotedIdentifier)
    }

    /// Whether the token can be an alias or a table name: a quoted identifier, or a word that
    /// is neither a key word that needs quoting nor one that continues a clause.
    fn is_plain_name(&self) -> bool {
        match self.kind {
            TokenKind::QuotedIdentifier => true,
            TokenKind::Word => {
                !is_quoted_keyword(self.text) && !self.is_any(&["set", "overriding", "conflict"])
            }
            _ => false,
        }
    }

    /// The name the token stands for, if it is a word or quoted identifier.
    fn name(&self) -> Option<String> {
        identifier_name(self.text, self.kind)
    }
}

/// The parenthesized groups of a statement. Group 0 is the statement itself; the parentheses
/// of a group belong to the group around it.
#[derive(Debug)]
struct Groups {
    /// The group around each group; the statement's is itself.
    parent: Vec<usize>,
    /// The `(` that opens each group; `None` for the statement.
    open: Vec<Option<usize>>,
    /// The `)` that closes each group, if it is closed.
    close: Vec<Option<usize>>,
    /// The group of each token.
    of: Vec<usize>,
    /// The group the text is in before each token, and after the last one.
    before: Vec<usize>,
}

/// One statement's tokens and their groups.
struct Statement<'a, 'b> {
    tokens: &'b [Tok<'a>],
    groups: Groups,
}

/// Words that start a clause in which tables are named.
const RELATION_COMMANDS: &[&str] = &[
    "table", "truncate", "view", "analyze", "analyse", "vacuum", "copy", "lock",
];

/// Words that end a select list.
const SELECT_LIST_END: &[&str] = &[
    "from",
    "into",
    "where",
    "group",
    "having",
    "window",
    "order",
    "limit",
    "offset",
    "fetch",
    "for",
    "union",
    "except",
    "intersect",
    "returning",
];

impl<'a, 'b> Statement<'a, 'b> {
    fn new(tokens: &'b [Tok<'a>]) -> Self {
        let mut groups = Groups {
            parent: vec![0],
            open: vec![None],
            close: vec![None],
            of: Vec::with_capacity(tokens.len()),
            before: Vec::with_capacity(tokens.len() + 1),
        };
        let mut current = 0;
        for (i, tok) in tokens.iter().enumerate() {
            groups.before.push(current);
            match tok.kind {
                TokenKind::OpenParen => {
                    groups.of.push(current);
                    groups.parent.push(current);
                    groups.open.push(Some(i));
                    groups.close.push(None);
                    current = groups.parent.len() - 1;
                }
                TokenKind::CloseParen if current != 0 => {
                    groups.close[current] = Some(i);
                    current = groups.parent[current];
                    groups.of.push(current);
                }
                _ => groups.of.push(current),
            }
        }
        groups.before.push(current);
        Self { tokens, groups }
    }

    fn tok(&self, i: usize) -> Option<&Tok<'a>> {
        self.tokens.get(i)
    }

    /// The group the text is in before token `i`.
    fn group_before(&self, i: usize) -> usize {
        self.groups.before.get(i).copied().unwrap_or(0)
    }

    /// The tokens of group `g` itself (its parentheses' contents, not nested groups' contents),
    /// before token `end`.
    fn level(&self, g: usize, end: usize) -> Vec<usize> {
        let start = self.groups.open[g].map_or(0, |open| open + 1);
        let end = end.min(self.groups.close[g].unwrap_or(self.tokens.len()));
        (start..end).filter(|&i| self.groups.of[i] == g).collect()
    }

    /// The group that the `(` at `i` opens.
    fn group_opened_at(&self, i: usize) -> Option<usize> {
        self.groups.open.iter().position(|&open| open == Some(i))
    }

    /// The token after the `)` that closes the group opened at `i`, or the end.
    fn after_group(&self, i: usize) -> usize {
        self.group_opened_at(i)
            .and_then(|g| self.groups.close[g])
            .map_or(self.tokens.len(), |close| close + 1)
    }

    /// Whether group `g` holds a query, rather than an expression or a list.
    fn is_query(&self, g: usize) -> bool {
        g == 0
            || self
                .level(g, usize::MAX)
                .first()
                .is_some_and(|&i| self.tokens[i].is_any(&["select", "with", "values", "table"]))
    }

    /// The command of the statement: its first word that names one, past `WITH` and
    /// `EXPLAIN`.
    fn command(&self) -> Option<&'static str> {
        const COMMANDS: &[&str] = &[
            "select", "insert", "update", "delete", "merge", "create", "alter", "drop", "values",
        ];
        self.level(0, usize::MAX).into_iter().find_map(|i| {
            COMMANDS
                .iter()
                .copied()
                .find(|command| self.tokens[i].is(command))
        })
    }

    /// What can go at token `head`, which is in group `group`.
    fn position(&self, head: usize, group: usize) -> Position {
        let mut g = group;
        let mut end = head;
        loop {
            let level = self.level(g, end);
            if let Some(position) = self.clause_position(g, &level) {
                return position;
            }
            if g == 0 {
                return self.statement_start(&level);
            }
            let Some(open) = self.groups.open[g] else {
                return Position::Other;
            };
            let parent = self.groups.parent[g];
            let before = open.checked_sub(1).and_then(|i| self.tok(i));
            match before {
                Some(tok) if tok.is("using") => return Position::Expression,
                Some(tok) if tok.is_any(&["as", "exists", "from", "join", "lateral"]) => {
                    return if level.is_empty() {
                        Position::Statement
                    } else {
                        Position::Expression
                    };
                }
                Some(tok) if tok.is_any(&["in", "any", "all", "some", "values"]) => {
                    return Position::Expression;
                }
                Some(tok) if tok.is_name() => {
                    // A function call, a type modifier, or the column list of a table.
                    return match self.position(open, parent) {
                        Position::AfterRelation(RelationClause::Into) => Position::TargetColumn,
                        Position::NewName | Position::AfterRelation(RelationClause::Command) => {
                            Position::Other
                        }
                        _ => Position::Expression,
                    };
                }
                _ => {
                    // Plain parentheses in an expression: what counts is around them.
                    g = parent;
                    end = open;
                }
            }
        }
    }

    /// The position after the last clause key word among `level`, the tokens of group `g`
    /// before the cursor; `None` if there is none.
    fn clause_position(&self, g: usize, level: &[usize]) -> Option<Position> {
        for (n, &k) in level.iter().enumerate().rev() {
            let tok = self.tokens[k];
            if tok.kind != TokenKind::Word {
                continue;
            }
            let after = &level[n + 1..];
            let previous = n.checked_sub(1).map(|p| self.tokens[level[p]]);
            let word = tok.text.to_ascii_lowercase();
            let position = match word.as_str() {
                "select" | "where" | "having" | "on" | "returning" | "when" | "then" | "else"
                | "limit" | "offset" | "values" | "call" => Position::Expression,
                "by" => match previous {
                    Some(p) if p.is_any(&["group", "order", "partition"]) => Position::Expression,
                    _ => Position::Other,
                },
                "union" | "except" | "intersect" => Position::Statement,
                // `extract(x FROM y)`, `IS DISTINCT FROM`: not a list of tables.
                "from" | "join"
                    if !self.is_query(g) || previous.is_some_and(|p| p.is("distinct")) =>
                {
                    Position::Expression
                }
                "from" => self.after_relation_keyword(after, RelationClause::From, true),
                "join" => self.after_relation_keyword(after, RelationClause::Join, false),
                "update" => {
                    if previous.is_some_and(|p| p.is_any(&["for", "do", "key", "on"])) {
                        continue;
                    }
                    self.after_relation_keyword(after, RelationClause::Update, false)
                }
                "into" => self.after_relation_keyword(after, RelationClause::Into, false),
                "using" => match self.command() {
                    Some("delete" | "merge") => {
                        self.after_relation_keyword(after, RelationClause::From, true)
                    }
                    _ => Position::Expression,
                },
                "analyze" | "analyse" if previous.is_some_and(|p| p.is("explain")) => {
                    Position::Statement
                }
                _ if RELATION_COMMANDS.contains(&word.as_str()) => {
                    if self.command() == Some("create") {
                        Position::NewName
                    } else {
                        self.after_relation_keyword(after, RelationClause::Command, true)
                    }
                }
                "set" => match self.command() {
                    Some("update" | "insert") => {
                        // Left of `=` is a column of the target; right of it, an expression.
                        let since_comma = after
                            .iter()
                            .rev()
                            .take_while(|&&i| self.tokens[i].kind != TokenKind::Comma);
                        let assigned = since_comma
                            .clone()
                            .any(|&i| self.tokens[i].kind == TokenKind::Operator);
                        if assigned {
                            Position::Expression
                        } else {
                            Position::TargetColumn
                        }
                    }
                    _ => Position::Other,
                },
                "as" if after.is_empty() => Position::NewName,
                "with" => match after.last().map(|&i| self.tokens[i]) {
                    None => Position::NewName,
                    Some(last) if last.kind == TokenKind::Comma || last.is("recursive") => {
                        Position::NewName
                    }
                    Some(last) if last.kind == TokenKind::CloseParen => Position::Statement,
                    Some(_) => Position::Other,
                },
                _ => continue,
            };
            return Some(position);
        }
        None
    }

    /// The position after a key word that names a relation (`FROM`, `JOIN`, ...), with the
    /// tokens typed since it.
    fn after_relation_keyword(
        &self,
        after: &[usize],
        clause: RelationClause,
        lists: bool,
    ) -> Position {
        match after.last().map(|&i| self.tokens[i]) {
            None => Position::Relation,
            Some(last) if lists && last.kind == TokenKind::Comma => Position::Relation,
            Some(last) if last.is_any(&["only", "lateral", "table", "if", "exists"]) => {
                Position::Relation
            }
            Some(last) if last.is("as") => Position::NewName,
            Some(_) => Position::AfterRelation(clause),
        }
    }

    /// The position at the statement's own level when no clause key word comes before it.
    fn statement_start(&self, level: &[usize]) -> Position {
        let only_explain = level.iter().all(|&i| {
            let tok = self.tokens[i];
            tok.is_any(&["explain", "analyze", "analyse", "verbose"])
                || matches!(tok.kind, TokenKind::OpenParen | TokenKind::CloseParen)
        });
        if only_explain {
            Position::Statement
        } else {
            Position::Other
        }
    }

    /// The relations visible from group `group`, the statement's common table expressions, and
    /// the table it writes.
    fn scope(&self, group: usize) -> (Vec<RelationRef>, Vec<Cte>, Option<RelationRef>) {
        let ctes = self.ctes();
        // The groups the cursor is in, innermost first.
        let mut chain = vec![group];
        while let Some(&g) = chain.last() {
            if g == 0 {
                break;
            }
            chain.push(self.groups.parent[g]);
        }
        let mut found: Vec<(usize, RelationRef)> = Vec::new();
        let mut target = None;
        for (i, tok) in self.tokens.iter().enumerate() {
            if tok.kind != TokenKind::Word {
                continue;
            }
            let g = self.groups.of[i];
            let previous = i.checked_sub(1).map(|p| self.tokens[p]);
            let (lists, writes) = match tok.text.to_ascii_lowercase().as_str() {
                "from" if self.is_query(g) && !previous.is_some_and(|p| p.is("distinct")) => {
                    (true, false)
                }
                "join" => (false, false),
                "update" if !previous.is_some_and(|p| p.is_any(&["for", "do", "key", "on"])) => {
                    (false, true)
                }
                "into" if previous.is_some_and(|p| p.is_any(&["insert", "merge"])) => (false, true),
                "using" if matches!(self.command(), Some("delete" | "merge")) => (true, false),
                _ => continue,
            };
            let Some(depth) = chain.iter().position(|&c| c == g) else {
                continue;
            };
            for mut reference in self.relations(i + 1, lists, !writes) {
                resolve_cte(&mut reference, &ctes);
                if writes && target.is_none() {
                    target = Some(reference.clone());
                }
                found.push((depth, reference));
            }
        }
        // Innermost first; within a query, in the order they are written.
        found.sort_by_key(|(depth, _)| *depth);
        let scope = found.into_iter().map(|(_, reference)| reference).collect();
        (scope, ctes, target)
    }

    /// The relations named from token `i` on: one, or a comma-separated list if `lists`. A
    /// name followed by `(` is a function call where `functions`, and a table with a column
    /// list elsewhere (`INSERT INTO t (a, b)`).
    fn relations(&self, mut i: usize, lists: bool, functions: bool) -> Vec<RelationRef> {
        let mut found = Vec::new();
        loop {
            while self
                .tok(i)
                .is_some_and(|tok| tok.is_any(&["only", "lateral"]))
            {
                i += 1;
            }
            let Some(tok) = self.tok(i) else { break };
            let (relation, mut columns, default_name) = if tok.kind == TokenKind::OpenParen {
                let columns = self
                    .group_opened_at(i)
                    .map(|g| self.select_columns(g))
                    .unwrap_or_default();
                i = self.after_group(i);
                (None, columns, None)
            } else if tok.is_plain_name() {
                let mut parts = vec![tok.name().unwrap_or_default()];
                i += 1;
                while self.tok(i).is_some_and(|t| t.kind == TokenKind::Dot)
                    && self.tok(i + 1).is_some_and(Tok::is_name)
                {
                    parts.push(self.tokens[i + 1].name().unwrap_or_default());
                    i += 2;
                }
                let name = parts.pop().unwrap_or_default();
                if functions && self.tok(i).is_some_and(|t| t.kind == TokenKind::OpenParen) {
                    // A function in `FROM`.
                    i = self.after_group(i);
                    (None, Vec::new(), Some(name))
                } else {
                    let relation = RelationName {
                        schema: parts.pop(),
                        name: name.clone(),
                    };
                    (Some(relation), Vec::new(), Some(name))
                }
            } else {
                break;
            };
            if self.tok(i).is_some_and(|t| t.text == "*") {
                i += 1;
            }
            let mut alias = None;
            if self.tok(i).is_some_and(|t| t.is("as")) {
                i += 1;
                if let Some(name) = self.tok(i).filter(|t| t.is_name()) {
                    alias = name.name();
                    i += 1;
                }
            } else if let Some(name) = self.tok(i).filter(|t| t.is_plain_name()) {
                alias = name.name();
                i += 1;
            }
            if alias.is_some() && self.tok(i).is_some_and(|t| t.kind == TokenKind::OpenParen) {
                columns = self.column_list(i);
                i = self.after_group(i);
            }
            let aliased = alias.is_some();
            if let Some(reference) = alias.or(default_name) {
                found.push(RelationRef {
                    reference,
                    aliased,
                    relation,
                    columns,
                });
            }
            if lists && self.tok(i).is_some_and(|t| t.kind == TokenKind::Comma) {
                i += 1;
                continue;
            }
            break;
        }
        found
    }

    /// The names in a parenthesized list at `open`, such as column aliases: the first name of
    /// each comma-separated item.
    fn column_list(&self, open: usize) -> Vec<String> {
        let Some(g) = self.group_opened_at(open) else {
            return Vec::new();
        };
        self.level(g, usize::MAX)
            .split(|&i| self.tokens[i].kind == TokenKind::Comma)
            .filter_map(|item| item.first().and_then(|&i| self.tokens[i].name()))
            .collect()
    }

    /// The names of the columns the query in group `g` returns, as far as its select list
    /// tells: aliases, column names, and function names; nothing for `*` or other expressions.
    fn select_columns(&self, g: usize) -> Vec<String> {
        let level = self.level(g, usize::MAX);
        let Some(select) = level.iter().position(|&i| self.tokens[i].is("select")) else {
            return Vec::new();
        };
        let mut list = &level[select + 1..];
        while let Some(&first) = list.first() {
            let tok = self.tokens[first];
            if tok.is_any(&["distinct", "all"]) {
                list = &list[1..];
            } else if tok.is("on") && list.len() > 1 {
                // `DISTINCT ON (...)`: the group's parentheses are the next two level tokens.
                list = &list[3.min(list.len())..];
            } else {
                break;
            }
        }
        let end = list
            .iter()
            .position(|&i| self.tokens[i].is_any(SELECT_LIST_END))
            .unwrap_or(list.len());
        list[..end]
            .split(|&i| self.tokens[i].kind == TokenKind::Comma)
            .filter_map(|item| self.output_name(item))
            .collect()
    }

    /// The name PostgreSQL gives a select list item, when the item makes it clear.
    fn output_name(&self, item: &[usize]) -> Option<String> {
        let toks: Vec<Tok<'_>> = item.iter().map(|&i| self.tokens[i]).collect();
        let last = *toks.last()?;
        let before = toks.len().checked_sub(2).map(|i| toks[i]);
        if last.is_name() && before.is_some_and(|b| b.is("as")) {
            return last.name();
        }
        if last.is_plain_name() {
            return match before {
                None => last.name(),
                Some(b) if b.kind == TokenKind::Dot => last.name(),
                Some(b)
                    if matches!(
                        b.kind,
                        TokenKind::Word
                            | TokenKind::QuotedIdentifier
                            | TokenKind::CloseParen
                            | TokenKind::String
                            | TokenKind::Number
                            | TokenKind::CloseBracket
                    ) =>
                {
                    last.name()
                }
                _ => None,
            };
        }
        // `count(*)` is named after its function.
        match toks.as_slice() {
            [function, open, close]
                if function.is_name()
                    && open.kind == TokenKind::OpenParen
                    && close.kind == TokenKind::CloseParen =>
            {
                function.name()
            }
            _ => None,
        }
    }

    /// The common table expressions of every `WITH` in the statement.
    fn ctes(&self) -> Vec<Cte> {
        let mut ctes = Vec::new();
        for g in 0..self.groups.parent.len() {
            let level = self.level(g, usize::MAX);
            let Some(&first) = level.first() else {
                continue;
            };
            if !self.tokens[first].is("with") {
                continue;
            }
            let mut i = first + 1;
            if self.tok(i).is_some_and(|t| t.is("recursive")) {
                i += 1;
            }
            while let Some(name) = self.tok(i).filter(|t| t.is_name()).and_then(Tok::name) {
                i += 1;
                let mut columns = Vec::new();
                if self.tok(i).is_some_and(|t| t.kind == TokenKind::OpenParen) {
                    columns = self.column_list(i);
                    i = self.after_group(i);
                }
                if !self.tok(i).is_some_and(|t| t.is("as")) {
                    ctes.push(Cte { name, columns });
                    break;
                }
                i += 1;
                while self
                    .tok(i)
                    .is_some_and(|t| t.is_any(&["not", "materialized"]))
                {
                    i += 1;
                }
                if self.tok(i).is_some_and(|t| t.kind == TokenKind::OpenParen) {
                    if columns.is_empty() {
                        columns = self
                            .group_opened_at(i)
                            .map(|body| self.select_columns(body))
                            .unwrap_or_default();
                    }
                    i = self.after_group(i);
                }
                ctes.push(Cte { name, columns });
                if self.tok(i).is_some_and(|t| t.kind == TokenKind::Comma) {
                    i += 1;
                } else {
                    break;
                }
            }
        }
        ctes
    }
}

/// Makes an unqualified reference to a common table expression refer to it, rather than to a
/// table of the same name.
fn resolve_cte(reference: &mut RelationRef, ctes: &[Cte]) {
    let Some(relation) = &reference.relation else {
        return;
    };
    if relation.schema.is_some() {
        return;
    }
    if let Some(cte) = ctes.iter().find(|cte| cte.name == relation.name) {
        if reference.columns.is_empty() {
            reference.columns = cte.columns.clone();
        }
        reference.relation = None;
    }
}
