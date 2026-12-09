//! SQL scripts: splitting them into statements the way `psql` does, and mapping positions in a
//! statement back to the script.
//!
//! The splitter knows PostgreSQL's lexical rules, not its grammar. A `;` ends a statement unless
//! it is inside a string (`'...'`, `E'...'` with backslash escapes, `U&'...'`), a quoted
//! identifier, a dollar-quoted string (`$tag$...$tag$`), a comment (`-- ...`, and `/* ... */`,
//! which nest), parentheses, or the `BEGIN ... END` body of a `CREATE FUNCTION` or
//! `CREATE PROCEDURE` written in standard SQL. `COPY ... FROM STDIN` takes its data from the lines
//! that follow it, up to a line that is only `\.`, as in a `psql` script or a `pg_dump` file.
//!
//! Like `psql`, it assumes `standard_conforming_strings` is on, the default since PostgreSQL 9.1:
//! a backslash only escapes inside `E'...'` strings.
//!
//! All offsets are byte offsets into the script's text, on character boundaries, so the editor
//! can map them to its own buffer; [`Script::position`] turns them into lines and columns.

use std::ops::Range;
use std::sync::Arc;

use sextant_core::query::{LineIndex, TextPosition};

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

/// Splits `text[range]` into statements, with offsets into all of `text`. `range` must be on
/// character boundaries.
pub fn split(text: &str, range: Range<usize>) -> Vec<Statement> {
    let mut lexer = Lexer {
        bytes: text.as_bytes(),
        pos: range.start,
        end: range.end.min(text.len()),
    };
    let mut statements = Vec::new();
    let mut current = Pending::default();
    while let Some(token) = lexer.next_token() {
        match token.kind {
            Token::Semicolon if current.splits() => {
                if let Some(statement) = current.finish(&mut lexer, true) {
                    statements.push(statement);
                }
                current = Pending::default();
            }
            _ => current.push(&token, text),
        }
    }
    if let Some(statement) = current.finish(&mut lexer, false) {
        statements.push(statement);
    }
    statements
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

    fn push(&mut self, token: &Lexeme, text: &str) {
        let span = token.start..token.end;
        match &mut self.range {
            Some(range) => range.end = span.end,
            None => self.range = Some(span.clone()),
        }
        let mut keyword = None;
        match token.kind {
            Token::OpenParen => self.paren_depth += 1,
            Token::CloseParen => self.paren_depth = self.paren_depth.saturating_sub(1),
            Token::Word => {
                keyword = Keyword::of(&text[span]);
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
    /// with a `;`, its data is taken from the lexer's input.
    fn finish(self, lexer: &mut Lexer<'_>, terminated: bool) -> Option<Statement> {
        let range = self.range?;
        let kind = match self.copy {
            Some(CopyDirection::FromStdin) => StatementKind::CopyFromStdin {
                data: if terminated {
                    lexer.copy_data()
                } else {
                    lexer.end..lexer.end
                },
            },
            Some(CopyDirection::ToStdout) => StatementKind::CopyToStdout,
            None => StatementKind::Sql,
        };
        Some(Statement { range, kind })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Token {
    /// An unquoted identifier or keyword.
    Word,
    OpenParen,
    CloseParen,
    Semicolon,
    /// Anything else that isn't white space or a comment: literals, quoted identifiers,
    /// operators, parameters.
    Other,
}

/// A token and where it is in the text.
pub(crate) struct Lexeme {
    pub(crate) kind: Token,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// The tokens of `text`, without white space and comments.
pub(crate) fn tokens(text: &str) -> impl Iterator<Item = Lexeme> + '_ {
    let mut lexer = Lexer {
        bytes: text.as_bytes(),
        pos: 0,
        end: text.len(),
    };
    std::iter::from_fn(move || lexer.next_token())
}

struct Lexer<'a> {
    bytes: &'a [u8],
    pos: usize,
    end: usize,
}

impl Lexer<'_> {
    fn peek(&self, ahead: usize) -> Option<u8> {
        let at = self.pos + ahead;
        (at < self.end).then(|| self.bytes[at])
    }

    /// The next token, skipping white space and comments.
    fn next_token(&mut self) -> Option<Lexeme> {
        loop {
            let byte = self.peek(0)?;
            let start = self.pos;
            let kind = match byte {
                b' ' | b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c' => {
                    self.pos += 1;
                    continue;
                }
                b'-' if self.peek(1) == Some(b'-') => {
                    self.skip_line_comment();
                    continue;
                }
                b'/' if self.peek(1) == Some(b'*') => {
                    self.skip_block_comment();
                    continue;
                }
                b'\'' => {
                    self.pos += 1;
                    self.skip_quoted(b'\'', false);
                    Token::Other
                }
                b'"' => {
                    self.pos += 1;
                    self.skip_quoted(b'"', false);
                    Token::Other
                }
                b'$' => {
                    self.dollar();
                    Token::Other
                }
                b'(' => {
                    self.pos += 1;
                    Token::OpenParen
                }
                b')' => {
                    self.pos += 1;
                    Token::CloseParen
                }
                b';' => {
                    self.pos += 1;
                    Token::Semicolon
                }
                b'0'..=b'9' => {
                    self.skip_while(|b| is_ident_cont(b) && b != b'$');
                    Token::Other
                }
                b if is_ident_start(b) => self.word(),
                _ => {
                    self.pos += 1;
                    Token::Other
                }
            };
            return Some(Lexeme {
                kind,
                start,
                end: self.pos,
            });
        }
    }

    fn skip_while(&mut self, keep: impl Fn(u8) -> bool) {
        while self.peek(0).is_some_and(&keep) {
            self.pos += 1;
        }
    }

    fn skip_line_comment(&mut self) {
        self.skip_while(|b| b != b'\n');
    }

    /// A `/* ... */` comment; they nest. Unterminated, it runs to the end.
    fn skip_block_comment(&mut self) {
        self.pos += 2;
        let mut depth = 1_usize;
        while let Some(byte) = self.peek(0) {
            match (byte, self.peek(1)) {
                (b'/', Some(b'*')) => {
                    depth += 1;
                    self.pos += 2;
                }
                (b'*', Some(b'/')) => {
                    depth -= 1;
                    self.pos += 2;
                    if depth == 0 {
                        return;
                    }
                }
                _ => self.pos += 1,
            }
        }
    }

    /// The rest of a quoted string or identifier, after its opening quote. A doubled quote is
    /// part of it; with `backslash_escapes`, so is any character after a backslash.
    /// Unterminated, it runs to the end.
    fn skip_quoted(&mut self, quote: u8, backslash_escapes: bool) {
        while let Some(byte) = self.peek(0) {
            if byte == quote {
                if self.peek(1) == Some(quote) {
                    self.pos += 2;
                    continue;
                }
                self.pos += 1;
                return;
            }
            if backslash_escapes && byte == b'\\' && self.peek(1).is_some() {
                self.pos += 2;
                continue;
            }
            self.pos += 1;
        }
    }

    /// A word, or a string with a prefix: `E'...'`, `B'...'`, `X'...'`, `N'...'`, `U&'...'` or
    /// the identifier `U&"..."`.
    fn word(&mut self) -> Token {
        let start = self.pos;
        self.skip_while(is_ident_cont);
        let word = &self.bytes[start..self.pos];
        match (word, self.peek(0), self.peek(1)) {
            ([b'e' | b'E'], Some(b'\''), _) => {
                self.pos += 1;
                self.skip_quoted(b'\'', true);
                Token::Other
            }
            ([b'b' | b'B' | b'x' | b'X' | b'n' | b'N'], Some(b'\''), _) => {
                self.pos += 1;
                self.skip_quoted(b'\'', false);
                Token::Other
            }
            ([b'u' | b'U'], Some(b'&'), Some(quote @ (b'\'' | b'"'))) => {
                self.pos += 2;
                self.skip_quoted(quote, false);
                Token::Other
            }
            _ => Token::Word,
        }
    }

    /// At a `$`: a parameter (`$1`), a dollar-quoted string (`$tag$...$tag$`, the tag may be
    /// empty), or a lone `$`. An unterminated dollar-quoted string runs to the end.
    fn dollar(&mut self) {
        let start = self.pos;
        self.pos += 1;
        match self.peek(0) {
            Some(b'0'..=b'9') => {
                self.skip_while(|b| b.is_ascii_digit());
                return;
            }
            Some(b) if is_ident_start(b) => {
                self.skip_while(|b| is_ident_cont(b) && b != b'$');
            }
            _ => {}
        }
        if self.peek(0) != Some(b'$') {
            // Not a delimiter: only the `$` itself is a token.
            self.pos = start + 1;
            return;
        }
        self.pos += 1;
        let delimiter = &self.bytes[start..self.pos];
        let body = &self.bytes[self.pos..self.end];
        self.pos = match find(body, delimiter) {
            Some(at) => self.pos + at + delimiter.len(),
            None => self.end,
        };
    }

    /// After a `COPY ... FROM STDIN;`, at the `;`: the data, which starts on the next line
    /// and ends before a line that is only `\.` (with an optional `\r`). The rest of the line
    /// with the `;` is not part of anything. Moves past the `\.` line.
    fn copy_data(&mut self) -> Range<usize> {
        let line_end =
            |from: usize| find(&self.bytes[from..self.end], b"\n").map_or(self.end, |at| from + at);
        let mut line = (line_end(self.pos) + 1).min(self.end);
        let data_start = line;
        while line < self.end {
            let end = line_end(line);
            let content = &self.bytes[line..end];
            if content == b"\\." || content == b"\\.\r" {
                self.pos = (end + 1).min(self.end);
                return data_start..line;
            }
            line = end + 1;
        }
        self.pos = self.end;
        data_start..self.end
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Letters, `_` and any byte of a non-ASCII character can start an identifier.
fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

/// Digits and `$` can follow.
fn is_ident_cont(byte: u8) -> bool {
    is_ident_start(byte) || byte.is_ascii_digit() || byte == b'$'
}

#[cfg(test)]
mod tests;
