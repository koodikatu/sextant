//! Syntax highlighting for the SQL editor, from PostgreSQL's own lexical rules
//! ([`sextant_pg::lexer`], ADR 0015).
//!
//! [`SqlHighlighter`] keeps the tokens of the whole text. After an edit it lexes again only from
//! the first token the edit can have changed, the first whose [`reach`](lexer::Token::reach)
//! is past the edit's start, and stops as soon as the new tokens line up with the old ones again,
//! so typing costs the same in a 10-line script and a 10,000-line one. The editor then asks for
//! the styles of the lines it draws.
//!
//! Words are told apart by where they stand, as PostgreSQL would read them: a key word right
//! before or after a `.` is a name (`t.name`), and the name after `::` is a type. The body of a
//! function or `DO` block in dollar quotes (`AS $$ ... $$`) is highlighted as code, unless its
//! `LANGUAGE` is neither `sql` nor `plpgsql`; any other dollar-quoted text is a string. In a
//! PL/pgSQL body (`LANGUAGE plpgsql`, or a `DO` block that names no language) PL/pgSQL's key
//! words (`RAISE`, `PERFORM`, `ELSIF`) are key words too.

use std::ops::Range;

use gpui_kit::base::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, Rope,
};
use gpui_kit::{Context, HighlightStyle, SharedString, Window};
use sextant_pg::lexer::{self, TokenKind};

/// The language name the editor knows SQL by.
pub const LANGUAGE: &str = "sql";

/// What a token is, as the editor colors it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Highlight {
    /// A key word, such as `SELECT`.
    Keyword,
    /// A string, or the delimiters of a dollar-quoted body.
    String,
    /// A number.
    Number,
    /// A comment.
    Comment,
    /// An operator, or the `::` cast.
    Operator,
    /// A type name after `::`.
    Type,
    /// A positional parameter such as `$1`.
    Parameter,
}

impl Highlight {
    /// The highlight name the theme styles it by (see `theme::highlight_style`).
    pub fn name(self) -> &'static str {
        match self {
            Highlight::Keyword => "keyword",
            Highlight::String => "string",
            Highlight::Number => "number",
            Highlight::Comment => "comment",
            Highlight::Operator => "operator",
            Highlight::Type => "type",
            Highlight::Parameter => "variable.special",
        }
    }
}

/// What the highlighter needs to know about a word or a literal, beyond its kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tag {
    None,
    Keyword,
    /// The key word `AS`, which may come before a routine's body.
    As,
    /// The key word `DO`, which comes before an anonymous code block.
    Do,
    /// The key word `LANGUAGE`.
    Language,
    /// `sql` or `plpgsql` in any case or quoting: a language the body is highlighted in.
    /// `keyword` tells whether it is also a key word: the bare word `sql` is one.
    CodeLanguage {
        language: Language,
        keyword: bool,
    },
    /// A key word of PL/pgSQL that isn't one of SQL, such as `raise`: a key word only in
    /// PL/pgSQL code.
    PlPgSqlKeyword,
}

/// A language whose code the highlighter knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Language {
    Sql,
    PlPgSql,
}

/// One token that isn't white space. Offsets are relative to the text it was lexed from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Lexeme {
    start: usize,
    end: usize,
    /// How far the text had been read to lex this token and the ones before it
    /// ([`lexer::Token::reach`]): an edit from here on leaves them as they are.
    reach: usize,
    kind: TokenKind,
    tag: Tag,
    /// For a dollar-quoted string: where its body is, and the body's tokens, relative to the
    /// body's start.
    body: Option<Body>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Body {
    range: Range<usize>,
    tokens: Box<[Lexeme]>,
}

impl Lexeme {
    /// The token `kind` with text `text`, at `start` in the text it came from, lexed by reading
    /// that text up to `reach`.
    fn new(kind: TokenKind, text: &str, start: usize, reach: usize) -> Self {
        let tag = match kind {
            TokenKind::Word if text.eq_ignore_ascii_case("as") => Tag::As,
            TokenKind::Word if text.eq_ignore_ascii_case("do") => Tag::Do,
            TokenKind::Word if text.eq_ignore_ascii_case("language") => Tag::Language,
            TokenKind::Word | TokenKind::String | TokenKind::QuotedIdentifier => {
                match code_language(text) {
                    Some(language) => Tag::CodeLanguage {
                        language,
                        keyword: kind == TokenKind::Word && lexer::is_keyword(text),
                    },
                    None if kind != TokenKind::Word => Tag::None,
                    None if lexer::is_keyword(text) => Tag::Keyword,
                    None if lexer::is_plpgsql_keyword(text) => Tag::PlPgSqlKeyword,
                    None => Tag::None,
                }
            }
            _ => Tag::None,
        };
        let body = (kind == TokenKind::DollarString)
            .then(|| lexer::dollar_quote_body(text))
            .flatten()
            .map(|range| Body {
                tokens: lex(&text[range.clone()], 0).into_boxed_slice(),
                range,
            });
        Self {
            start,
            end: start + text.len(),
            reach,
            kind,
            tag,
            body,
        }
    }

    fn shift(&mut self, delta: isize) {
        self.start = self.start.saturating_add_signed(delta);
        self.end = self.end.saturating_add_signed(delta);
        self.reach = self.reach.saturating_add_signed(delta);
    }
}

/// The language `text`, a word, string or quoted identifier, names, if it is `sql` or
/// `plpgsql`.
fn code_language(text: &str) -> Option<Language> {
    let name = text.trim_matches(|c| c == '\'' || c == '"');
    if name.eq_ignore_ascii_case("sql") {
        Some(Language::Sql)
    } else if name.eq_ignore_ascii_case("plpgsql") {
        Some(Language::PlPgSql)
    } else {
        None
    }
}

/// The tokens of `text` that aren't white space, at `offset` plus their place in `text`.
fn lex(text: &str, offset: usize) -> Vec<Lexeme> {
    lexer::tokenize(text)
        .filter(|token| token.kind() != TokenKind::Whitespace)
        .map(|token| {
            Lexeme::new(
                token.kind(),
                &text[token.range()],
                offset + token.start(),
                offset + token.reach(),
            )
        })
        .collect()
}

/// Highlights SQL for gpui-kit's editor. Create one per editor with [`factory`].
#[derive(Debug, Default)]
pub struct SqlHighlighter {
    tokens: Vec<Lexeme>,
    /// Whether `tokens` describe the editor's text yet.
    lexed: bool,
}

impl SqlHighlighter {
    /// A highlighter that hasn't seen any text yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes in the editor's text after `edit`, or all of it when `edit` is `None` or nothing
    /// was lexed yet.
    pub fn apply(&mut self, edit: Option<&InputEdit>, text: &Rope) {
        match edit {
            Some(edit) if self.lexed => self.relex(edit, text),
            _ => {
                self.tokens = lex(&text.to_string(), 0);
                self.lexed = true;
            }
        }
    }

    /// Lexes again around `edit`, which turned the old text into `text`.
    fn relex(&mut self, edit: &InputEdit, text: &Rope) {
        let delta = edit.new_end_byte as isize - edit.old_end_byte as isize;
        // Tokens lexed without reading the edited text can't have changed; lexing starts right
        // after the last of them, where a new token starts. Their reach never decreases, so they
        // are a prefix of the tokens.
        let first = self
            .tokens
            .partition_point(|token| token.reach <= edit.start_byte);
        let (restart, kept_reach) = first.checked_sub(1).map_or((0, 0), |index| {
            (self.tokens[index].end, self.tokens[index].reach)
        });
        let tail = text.slice(restart..).to_string();

        let mut fresh = Vec::new();
        let mut resume = self.tokens.len();
        for token in lexer::tokenize(&tail) {
            if token.kind() == TokenKind::Whitespace {
                continue;
            }
            let span = restart + token.start()..restart + token.end();
            let reach = kept_reach.max(restart + token.reach());
            if span.start >= edit.new_end_byte
                && let Some(old) =
                    self.matching_old_token(first, &span, reach, token.kind(), edit, delta)
            {
                resume = old;
                break;
            }
            fresh.push(Lexeme::new(
                token.kind(),
                &tail[token.range()],
                span.start,
                reach,
            ));
        }
        for token in &mut self.tokens[resume..] {
            token.shift(delta);
        }
        self.tokens.splice(first..resume, fresh);
    }

    /// The index of the old token, past the edit, that the new token at `span` with `reach` is,
    /// moved by `delta`. From there on, the old tokens are still right.
    fn matching_old_token(
        &self,
        from: usize,
        span: &Range<usize>,
        reach: usize,
        kind: TokenKind,
        edit: &InputEdit,
        delta: isize,
    ) -> Option<usize> {
        let old_start = span.start.checked_add_signed(-delta)?;
        if old_start < edit.old_end_byte {
            return None;
        }
        let index = from
            + self.tokens[from..]
                .binary_search_by_key(&old_start, |token| token.start)
                .ok()?;
        let old = &self.tokens[index];
        let moved = |at: usize| at.checked_add_signed(delta);
        (old.kind == kind && moved(old.end) == Some(span.end) && moved(old.reach) == Some(reach))
            .then_some(index)
    }

    /// The highlighted parts of `range` of the text, in order and not overlapping. Text that is
    /// not listed has no highlight: names, punctuation and white space.
    pub fn highlights(&self, range: &Range<usize>) -> Vec<(Range<usize>, Highlight)> {
        let mut out = Vec::new();
        collect(&self.tokens, 0, Language::Sql, range, &mut out);
        out
    }
}

/// Adds the highlights of `tokens`, code in `language` that starts at `base`, that overlap
/// `range` to `out`.
fn collect(
    tokens: &[Lexeme],
    base: usize,
    language: Language,
    range: &Range<usize>,
    out: &mut Vec<(Range<usize>, Highlight)>,
) {
    let first = tokens.partition_point(|token| base + token.end <= range.start);
    for index in first..tokens.len() {
        let token = &tokens[index];
        let start = base + token.start;
        if start >= range.end {
            break;
        }
        let end = base + token.end;
        match (&token.body, body_language(tokens, index)) {
            (Some(body), Some(body_language)) => {
                let body_start = start + body.range.start;
                let body_end = start + body.range.end;
                push(out, range, start..body_start, Highlight::String);
                collect(&body.tokens, body_start, body_language, range, out);
                push(out, range, body_end..end, Highlight::String);
            }
            _ => {
                if let Some(highlight) = classify(tokens, index, language) {
                    push(out, range, start..end, highlight);
                }
            }
        }
    }
}

/// Adds the part of `span` inside `range` to `out`, if there is one.
fn push(
    out: &mut Vec<(Range<usize>, Highlight)>,
    range: &Range<usize>,
    span: Range<usize>,
    highlight: Highlight,
) {
    let span = span.start.max(range.start)..span.end.min(range.end);
    if !span.is_empty() {
        out.push((span, highlight));
    }
}

/// The index of the token before `index` that isn't a comment.
fn previous(tokens: &[Lexeme], index: usize) -> Option<usize> {
    tokens[..index]
        .iter()
        .rposition(|token| !token.kind.is_comment())
}

/// The index of the token after `index` that isn't a comment.
fn next(tokens: &[Lexeme], index: usize) -> Option<usize> {
    tokens[index + 1..]
        .iter()
        .position(|token| !token.kind.is_comment())
        .map(|offset| index + 1 + offset)
}

/// How the token at `index`, in code in `language`, is highlighted, if at all.
fn classify(tokens: &[Lexeme], index: usize, language: Language) -> Option<Highlight> {
    let token = &tokens[index];
    match token.kind {
        TokenKind::Word | TokenKind::QuotedIdentifier => {
            if is_type_name(tokens, index) {
                return Some(Highlight::Type);
            }
            let keyword = match token.tag {
                Tag::None => false,
                Tag::CodeLanguage { keyword, .. } => keyword,
                Tag::PlPgSqlKeyword => language == Language::PlPgSql,
                Tag::Keyword | Tag::As | Tag::Do | Tag::Language => true,
            };
            let qualified = |other: Option<usize>| {
                other.is_some_and(|other| tokens[other].kind == TokenKind::Dot)
            };
            (token.kind == TokenKind::Word
                && keyword
                && !qualified(previous(tokens, index))
                && !qualified(next(tokens, index)))
            .then_some(Highlight::Keyword)
        }
        TokenKind::String | TokenKind::DollarString => Some(Highlight::String),
        TokenKind::Number => Some(Highlight::Number),
        TokenKind::LineComment | TokenKind::BlockComment => Some(Highlight::Comment),
        TokenKind::Operator | TokenKind::DoubleColon => Some(Highlight::Operator),
        TokenKind::Parameter => Some(Highlight::Parameter),
        _ => None,
    }
}

/// Whether the name at `index` is the type of a cast: right after `::`, or a later part of a
/// qualified name that starts there (`::pg_catalog.text`).
fn is_type_name(tokens: &[Lexeme], mut index: usize) -> bool {
    loop {
        let Some(before) = previous(tokens, index) else {
            return false;
        };
        match tokens[before].kind {
            TokenKind::DoubleColon => return true,
            TokenKind::Dot => match previous(tokens, before) {
                Some(name)
                    if matches!(
                        tokens[name].kind,
                        TokenKind::Word | TokenKind::QuotedIdentifier
                    ) =>
                {
                    index = name;
                }
                _ => return false,
            },
            _ => return false,
        }
    }
}

/// The language of the dollar-quoted string at `index`, if it is the body of SQL or PL/pgSQL
/// code: it follows `AS` or `DO` (possibly `DO LANGUAGE x`), and its statement names no other
/// language. A routine that names no language is highlighted as SQL; a `DO` block's language is
/// PL/pgSQL unless it names another.
fn body_language(tokens: &[Lexeme], index: usize) -> Option<Language> {
    let tag = |index: Option<usize>| index.map(|index| tokens[index].tag);
    let before = previous(tokens, index);
    let default = match tag(before) {
        Some(Tag::As) => Language::Sql,
        Some(Tag::Do) => Language::PlPgSql,
        // `DO LANGUAGE plpgsql $$ ... $$`
        _ => {
            let language = before.and_then(|name| previous(tokens, name));
            let follows_do = tag(language) == Some(Tag::Language)
                && tag(language.and_then(|language| previous(tokens, language))) == Some(Tag::Do);
            if !follows_do {
                return None;
            }
            Language::PlPgSql
        }
    };
    statement_language(tokens, index).map(|named| named.unwrap_or(default))
}

/// The language the statement around `index` names: `Some(None)` when it names none, `None`
/// when it names one other than `sql` or `plpgsql`. When it names several, the last counts.
fn statement_language(tokens: &[Lexeme], index: usize) -> Option<Option<Language>> {
    let start = tokens[..index]
        .iter()
        .rposition(|token| token.kind == TokenKind::Semicolon)
        .map_or(0, |semicolon| semicolon + 1);
    let end = tokens[index..]
        .iter()
        .position(|token| token.kind == TokenKind::Semicolon)
        .map_or(tokens.len(), |offset| index + offset);
    let mut named = None;
    for at in (start..end).filter(|&at| tokens[at].tag == Tag::Language) {
        // `LANGUAGE` at the end of the text names nothing yet.
        let Some(name) = next(tokens, at) else {
            continue;
        };
        match tokens[name].tag {
            Tag::CodeLanguage { language, .. } => named = Some(language),
            _ => return None,
        }
    }
    Some(named)
}

impl InputHighlighter for SqlHighlighter {
    fn language(&self) -> SharedString {
        LANGUAGE.into()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<EditorState>,
    ) {
        self.apply(edit.as_ref(), text);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut styles = Vec::new();
        let mut at = range.start;
        for (span, highlight) in self.highlights(range) {
            if span.start > at {
                styles.push((at..span.start, HighlightStyle::default()));
            }
            let style = resolver.style(highlight.name()).unwrap_or_default();
            at = span.end;
            styles.push((span, style));
        }
        if at < range.end {
            styles.push((at..range.end, HighlightStyle::default()));
        }
        styles
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests;
