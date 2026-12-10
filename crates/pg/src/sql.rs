//! SQL scripts: splitting them into statements the way `psql` does, and mapping positions in a
//! statement back to the script.
//!
//! The splitter reads the tokens of [`crate::lexer`], the lexer the editor highlights with, so
//! both always agree on where a string or comment ends. It knows PostgreSQL's lexical rules, not
//! its grammar. A `;` ends a statement unless
//! it is inside a string (`'...'`, `E'...'` with backslash escapes, `U&'...'`), a quoted
//! identifier, a dollar-quoted string (`$tag$...$tag$`), a comment (`-- ...`, and `/* ... */`,
//! which nest), parentheses, or the `BEGIN ... END` body of a `CREATE FUNCTION` or
//! `CREATE PROCEDURE` written in standard SQL. `COPY ... FROM STDIN` takes its data from the lines
//! that follow it, up to a line that is only `\.`, as in a `psql` script or a `pg_dump` file.
//!
//! Like `psql`, the lexer assumes `standard_conforming_strings` is on, the default since
//! PostgreSQL 9.1: a backslash only escapes inside `E'...'` strings.
//!
//! All offsets are byte offsets into the script's text, on character boundaries, so the editor
//! can map them to its own buffer; [`Script::position`] turns them into lines and columns.

use std::ops::Range;
use std::sync::Arc;

use sextant_core::query::{LineIndex, TextPosition};

use crate::lexer::{self, TokenKind};

pub(crate) mod autocommit;
pub mod changes;
pub mod safety;
mod words;

/// A script and the statements in it. Cheap to clone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Script {
    inner: Arc<ScriptInner>,
    batch_rows: usize,
}

/// The most rows a script returns in one [`Event::Rows`](crate::Event::Rows) unless it is
/// given another number with [`Script::with_batch_rows`].
pub const DEFAULT_BATCH_ROWS: usize = 1000;

#[derive(Debug, PartialEq, Eq)]
struct ScriptInner {
    text: Box<str>,
    statements: Vec<Statement>,
    lines: LineIndex,
}

/// One statement of a script.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Statement {
    /// Where the statement's SQL is in the script: from its first token to its last, without
    /// the comments and white space around it and without the `;` that ends it.
    pub range: Range<usize>,
    /// What kind of statement it is.
    pub kind: StatementKind,
}

/// The kinds of statement that run differently.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum StatementKind {
    /// Any statement that runs on its own.
    Sql,
    /// `COPY ... FROM STDIN`, with the data that follows it in the script.
    CopyFromStdin {
        /// Where the data is in the script: the lines after the statement up to the `\.` line,
        /// or to the end of the script. Empty when the script ends with the statement.
        data: Range<usize>,
    },
    /// `COPY ... TO STDOUT`, which returns its output as data rather than as a result.
    CopyToStdout,
}

impl Script {
    /// Splits all of `text` into statements.
    pub fn new(text: impl Into<Box<str>>) -> Script {
        let text = text.into();
        let range = 0..text.len();
        Script::build(text, range)
    }

    /// Splits only `selection` of `text`, such as the part of the editor's text the user
    /// selected. Statement ranges and positions still refer to all of `text`, so they map to the
    /// editor directly. The selection is clamped to the text and to character boundaries.
    pub fn selection(text: impl Into<Box<str>>, selection: Range<usize>) -> Script {
        let text = text.into();
        let end = floor_char_boundary(&text, selection.end.min(text.len()));
        let start = floor_char_boundary(&text, selection.start.min(end));
        Script::build(text, start..end)
    }

    /// The statement the cursor at byte `offset` of `text` is on, as a script of that one
    /// statement, or `None` when no statement is near the cursor. See [`statement_at`] for
    /// which statement that is. Offsets still refer to all of `text`, so the statement's
    /// range and error positions map to the editor directly.
    pub fn statement_at(text: impl Into<Box<str>>, offset: usize) -> Option<Script> {
        let text = text.into();
        let all = split(&text, 0..text.len());
        let index = statement_at(&text, &all, offset)?;
        let statement = all.into_iter().nth(index)?;
        Some(Script::from_parts(text, vec![statement]))
    }

    fn build(text: Box<str>, range: Range<usize>) -> Script {
        let statements = split(&text, range);
        Script::from_parts(text, statements)
    }

    fn from_parts(text: Box<str>, statements: Vec<Statement>) -> Script {
        let lines = LineIndex::new(&text);
        Script {
            inner: Arc::new(ScriptInner {
                text,
                statements,
                lines,
            }),
            batch_rows: DEFAULT_BATCH_ROWS,
        }
    }

    /// The script, returning at most `rows` rows in one [`Event::Rows`](crate::Event::Rows)
    /// (at least one). Smaller batches show the first rows sooner; larger ones finish big
    /// results sooner. A batch also ends when its data reaches 1 MiB.
    pub fn with_batch_rows(mut self, rows: usize) -> Script {
        self.batch_rows = rows.max(1);
        self
    }

    /// The most rows the script returns in one [`Event::Rows`](crate::Event::Rows).
    pub fn batch_rows(&self) -> usize {
        self.batch_rows
    }

    /// The whole text the script was made from.
    pub fn text(&self) -> &str {
        &self.inner.text
    }

    /// The statements, in order.
    pub fn statements(&self) -> &[Statement] {
        &self.inner.statements
    }

    /// The SQL of `statement`, as it is sent to the server.
    pub fn sql(&self, statement: &Statement) -> &str {
        self.slice(statement.range.clone())
    }

    /// The `COPY ... FROM STDIN` data of `statement`, or `None` for other kinds of statement.
    pub fn copy_data(&self, statement: &Statement) -> Option<&str> {
        match &statement.kind {
            StatementKind::CopyFromStdin { data } => Some(self.slice(data.clone())),
            StatementKind::Sql | StatementKind::CopyToStdout => None,
        }
    }

    /// The line and column of byte `offset` in the script.
    pub fn position(&self, offset: usize) -> TextPosition {
        self.inner.lines.position(&self.inner.text, offset)
    }

    /// Where a position the server reported is in the script. PostgreSQL counts error positions
    /// in characters from 1, from the start of the statement it was sent: `position` is that
    /// number, and `statement` is the statement it was reported for. A position past the end of
    /// the statement means its end.
    pub fn server_position(&self, statement: &Statement, position: u32) -> TextPosition {
        let sql = self.sql(statement);
        let index = usize::try_from(position.saturating_sub(1)).unwrap_or(usize::MAX);
        let within = sql
            .char_indices()
            .nth(index)
            .map_or(sql.len(), |(offset, _)| offset);
        self.position(statement.range.start + within)
    }

    fn slice(&self, range: Range<usize>) -> &str {
        self.inner.text.get(range).unwrap_or_default()
    }
}

/// Which of `statements`, split from `text`, the cursor at byte `offset` is on: the index of the
/// statement to run when the user runs "the statement at the cursor".
///
/// - A cursor anywhere from a statement's first character to the `;` that ends it is on that
///   statement. For `COPY ... FROM STDIN`, its data lines count too.
/// - A cursor between two statements is on the one whose line it shares: after `SELECT 1;` on
///   the same line, that statement; before `SELECT 2` on the same line, that one.
/// - Otherwise, a cursor on the line right after a statement is on that statement (the usual
///   place after typing a statement and pressing Enter), and a cursor on the line right
///   before one is on the next statement (a comment line above it, say).
/// - Anywhere else, such as on a blank line between two blank lines, the cursor is on no
///   statement: guessing could run the wrong one.
///
/// `offset` is clamped to the text.
pub fn statement_at(text: &str, statements: &[Statement], offset: usize) -> Option<usize> {
    let offset = floor_char_boundary(text, offset.min(text.len()));
    // The first statement that ends at or after the cursor.
    let next = statements.partition_point(|statement| statement.range.end < offset);
    if let Some(statement) = statements.get(next)
        && statement.range.start <= offset
    {
        return Some(next);
    }
    let previous = next.checked_sub(1);
    let previous_end = previous.map(|index| extent_end(text, &statements[index]));
    if let (Some(index), Some(end)) = (previous, previous_end)
        && offset <= end
    {
        return Some(index);
    }
    let before = previous.zip(previous_end).map(|(index, end)| {
        let gap = &text[end..offset];
        (index, line_breaks(gap))
    });
    let after = statements.get(next).map(|statement| {
        let gap = &text[offset..statement.range.start];
        (next, line_breaks(gap))
    });
    [0, 1].into_iter().find_map(|distance| {
        [before, after]
            .into_iter()
            .flatten()
            .find(|&(_, breaks)| breaks == distance)
            .map(|(index, _)| index)
    })
}

/// Where a statement ends for the cursor: after the `;` that ends it, if one follows after
/// white space, and after its data for `COPY ... FROM STDIN`.
fn extent_end(text: &str, statement: &Statement) -> usize {
    let end = match &statement.kind {
        StatementKind::CopyFromStdin { data } => data.end.max(statement.range.end),
        StatementKind::Sql | StatementKind::CopyToStdout => statement.range.end,
    };
    let rest = &text[end..];
    let trimmed = rest.trim_start_matches([' ', '\t']);
    if trimmed.starts_with(';') {
        end + (rest.len() - trimmed.len()) + 1
    } else {
        end
    }
}

/// How many line breaks `text` has.
fn line_breaks(text: &str) -> usize {
    text.bytes().filter(|&byte| byte == b'\n').count()
}

fn floor_char_boundary(text: &str, mut offset: usize) -> usize {
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Splits `text[range]` into statements, with offsets into all of `text`. A `range` that is
/// out of bounds or not on character boundaries is clamped to the text and its characters.
///
/// The `COPY ... FROM STDIN` data after a statement is not SQL: lexing starts again after it.
pub fn split(text: &str, range: Range<usize>) -> Vec<Statement> {
    let end = floor_char_boundary(text, range.end.min(text.len()));
    let mut from = Some(floor_char_boundary(text, range.start.min(end)));
    let mut statements = Vec::new();
    while let Some(start) = from {
        from = split_until_copy_data(text, start..end, &mut statements);
    }
    statements
}

/// Splits `text[range]` into `statements`, up to the end of the range or to the data of a
/// `COPY ... FROM STDIN` statement. Returns where the text after that data starts, or `None`
/// at the end of the range. `range` is on character boundaries.
fn split_until_copy_data(
    text: &str,
    range: Range<usize>,
    statements: &mut Vec<Statement>,
) -> Option<usize> {
    let offset = range.start;
    let no_data = range.end..range.end;
    let mut current = Pending::default();
    for token in lexer::tokenize(text.get(range.clone()).unwrap_or_default()) {
        let kind = token.kind();
        if kind.is_trivia() {
            continue;
        }
        let span = token.start() + offset..token.end() + offset;
        if kind != TokenKind::Semicolon || !current.splits() {
            current.push(kind, span, text);
            continue;
        }
        let finished = std::mem::take(&mut current);
        if finished.copy == Some(CopyDirection::FromStdin) {
            let (data, next) = copy_data(text, span.end..range.end);
            statements.extend(finished.finish(data));
            return Some(next);
        }
        statements.extend(finished.finish(no_data.clone()));
    }
    statements.extend(current.finish(no_data));
    None
}

/// After a `COPY ... FROM STDIN;`, the data in `text[range]`, which starts after the `;`: the
/// data starts on the next line and ends before a line that is only `\.` (with an optional
/// `\r`). The rest of the line with the `;` is not part of anything. Returns the data and where
/// the text after it starts: after the `\.` line, or at the end of `range`.
fn copy_data(text: &str, range: Range<usize>) -> (Range<usize>, usize) {
    let bytes = text.as_bytes();
    let line_end = |from: usize| {
        bytes
            .get(from..range.end)
            .and_then(|rest| rest.iter().position(|&byte| byte == b'\n'))
            .map_or(range.end, |at| from + at)
    };
    let mut line = (line_end(range.start) + 1).min(range.end);
    let data_start = line;
    while line < range.end {
        let end = line_end(line);
        let content = bytes.get(line..end).unwrap_or_default();
        if content == b"\\." || content == b"\\.\r" {
            return (data_start..line, (end + 1).min(range.end));
        }
        line = end + 1;
    }
    (data_start..range.end, range.end)
}

/// The statement being read: where it is, and what the splitter needs to know about it.
#[derive(Default)]
struct Pending {
    range: Option<Range<usize>>,
    paren_depth: usize,
    /// How deep inside `BEGIN ... END` of a standard-SQL function body.
    begin_depth: usize,
    /// How many unquoted words the statement has had so far.
    words: usize,
    /// The first four words, if they are keywords; how `psql` recognizes a function
    /// definition.
    leading: [Option<Keyword>; 4],
    /// Whether the statement starts with the word `COPY`.
    is_copy: bool,
    /// The previous token, if it was a keyword outside parentheses.
    previous: Option<Keyword>,
    /// What a `COPY` statement copies from or to, once seen.
    copy: Option<CopyDirection>,
}

/// The words the splitter looks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keyword {
    Begin,
    Case,
    Copy,
    Create,
    End,
    From,
    Function,
    Or,
    Procedure,
    Replace,
    Stdin,
    Stdout,
    To,
}

impl Keyword {
    /// The keyword `word` is, in any case.
    fn of(word: &str) -> Option<Keyword> {
        const ALL: [(&str, Keyword); 13] = [
            ("begin", Keyword::Begin),
            ("case", Keyword::Case),
            ("copy", Keyword::Copy),
            ("create", Keyword::Create),
            ("end", Keyword::End),
            ("from", Keyword::From),
            ("function", Keyword::Function),
            ("or", Keyword::Or),
            ("procedure", Keyword::Procedure),
            ("replace", Keyword::Replace),
            ("stdin", Keyword::Stdin),
            ("stdout", Keyword::Stdout),
            ("to", Keyword::To),
        ];
        ALL.iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(word))
            .map(|&(_, keyword)| keyword)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyDirection {
    FromStdin,
    ToStdout,
}

impl Pending {
    /// Whether a `;` here ends the statement.
    fn splits(&self) -> bool {
        self.paren_depth == 0 && self.begin_depth == 0
    }

    fn push(&mut self, kind: TokenKind, span: Range<usize>, text: &str) {
        match &mut self.range {
            Some(range) => range.end = span.end,
            None => self.range = Some(span.clone()),
        }
        let mut keyword = None;
        match kind {
            TokenKind::OpenParen => self.paren_depth += 1,
            TokenKind::CloseParen => self.paren_depth = self.paren_depth.saturating_sub(1),
            TokenKind::Word => {
                keyword = text.get(span).and_then(Keyword::of);
                self.on_word(keyword);
            }
            _ => {}
        }
        self.previous = keyword.filter(|_| self.paren_depth == 0);
    }

    fn on_word(&mut self, keyword: Option<Keyword>) {
        use Keyword::{Begin, Case, Copy, End, From, Stdin, Stdout, To};
        if self.words == 0 {
            self.is_copy = keyword == Some(Copy);
        }
        if let Some(slot) = self.leading.get_mut(self.words) {
            *slot = keyword;
        }
        self.words += 1;
        if self.is_copy && self.paren_depth == 0 && self.copy.is_none() {
            self.copy = match (self.previous, keyword) {
                (Some(From), Some(Stdin)) => Some(CopyDirection::FromStdin),
                (Some(To), Some(Stdout)) => Some(CopyDirection::ToStdout),
                _ => None,
            };
        }
        if self.defines_routine() && self.paren_depth == 0 {
            match keyword {
                Some(Begin) => self.begin_depth += 1,
                // `CASE` also ends with `END`; it only matters inside a body.
                Some(Case) if self.begin_depth > 0 => self.begin_depth += 1,
                Some(End) => self.begin_depth = self.begin_depth.saturating_sub(1),
                _ => {}
            }
        }
    }

    /// `CREATE [OR REPLACE] FUNCTION` or `PROCEDURE`.
    fn defines_routine(&self) -> bool {
        use Keyword::{Create, Function, Or, Procedure, Replace};
        matches!(
            self.leading,
            [Some(Create), Some(Function | Procedure), ..]
                | [
                    Some(Create),
                    Some(Or),
                    Some(Replace),
                    Some(Function | Procedure)
                ]
        )
    }

    /// The finished statement, if it had any tokens. After a `COPY ... FROM STDIN` that ended
    /// The finished statement, if it had any tokens. `data` is where the data of a
    /// `COPY ... FROM STDIN` is.
    fn finish(self, data: Range<usize>) -> Option<Statement> {
        let range = self.range?;
        let kind = match self.copy {
            Some(CopyDirection::FromStdin) => StatementKind::CopyFromStdin { data },
            Some(CopyDirection::ToStdout) => StatementKind::CopyToStdout,
            None => StatementKind::Sql,
        };
        Some(Statement { range, kind })
    }
}

#[cfg(test)]
mod tests;
