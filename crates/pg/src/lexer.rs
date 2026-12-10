//! PostgreSQL's lexical rules: how SQL text breaks into tokens.
//!
//! [`tokenize`] splits text into [`Token`]s that cover it completely, white space included, the
//! way PostgreSQL's own scanner (`scan.l`) does. It knows the lexical rules, not the grammar:
//! strings (`'...'`, `E'...'` with backslash escapes, `B'...'`, `X'...'`, `N'...'`, `U&'...'`),
//! dollar-quoted strings (`$tag$...$tag$`), quoted identifiers (`"..."`, `U&"..."`), comments
//! (`-- ...`, and `/* ... */`, which nest), numbers (with `_` separators and `0x`, `0o`, `0b`
//! prefixes), positional parameters (`$1`), operators and punctuation.
//!
//! Like `psql`, it assumes `standard_conforming_strings` is on, the default since PostgreSQL
//! 9.1: a backslash only escapes inside `E'...'` strings.
//!
//! Lexing never fails. Text PostgreSQL would reject still gets tokens: an unterminated string,
//! quoted identifier or comment runs to the end of the text and is marked as such, and a
//! character that starts no token is [`TokenKind::Unknown`]. Every token starts and ends on a
//! character boundary, and lexing from the start of any token gives the same tokens from there
//! on. Together with [`Token::reach`], which says how much of the text decided a token, this is
//! what lets an editor lex again only around an edit.

mod keywords;

use std::ops::Range;

/// What a token is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    /// Spaces, tabs, line breaks and form feeds.
    Whitespace,
    /// `-- ...`, up to the end of the line. The line break is not part of it.
    LineComment,
    /// `/* ... */`, including the comments nested inside it.
    BlockComment,
    /// An unquoted word: a key word or an identifier. [`is_keyword`] tells them apart, and
    /// [`is_plpgsql_keyword`] in PL/pgSQL code.
    Word,
    /// `"..."` or `U&"..."`.
    QuotedIdentifier,
    /// `'...'`, or one with a prefix: `E'...'`, `B'...'`, `X'...'`, `N'...'`, `U&'...'`.
    String,
    /// `$tag$...$tag$`; the tag may be empty. [`dollar_quote_body`] finds the text inside.
    DollarString,
    /// An integer or a decimal number, such as `42`, `1_000`, `0xFF`, `3.14` or `1e-3`.
    Number,
    /// A positional parameter such as `$1`.
    Parameter,
    /// An operator, such as `=`, `<>`, `||`, `->>` or `@>`, and `:=`, `=>` and `..`.
    Operator,
    /// `::`, the type cast.
    DoubleColon,
    /// `.`
    Dot,
    /// `,`
    Comma,
    /// `;`
    Semicolon,
    /// `:`
    Colon,
    /// `(`
    OpenParen,
    /// `)`
    CloseParen,
    /// `[`
    OpenBracket,
    /// `]`
    CloseBracket,
    /// A character that starts no token, such as `\` or a lone `$`.
    Unknown,
}

impl TokenKind {
    /// Whether the token is white space or a comment, which the grammar ignores.
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            TokenKind::Whitespace | TokenKind::LineComment | TokenKind::BlockComment
        )
    }

    /// Whether the token is a comment.
    pub fn is_comment(self) -> bool {
        matches!(self, TokenKind::LineComment | TokenKind::BlockComment)
    }
}

/// One token: what it is and where it is in the text.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Token {
    kind: TokenKind,
    range: Range<usize>,
    terminated: bool,
    reach: usize,
}

impl Token {
    /// What the token is.
    pub fn kind(&self) -> TokenKind {
        self.kind
    }

    /// Where the token is: a byte range of the text, on character boundaries.
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    /// The token's first byte.
    pub fn start(&self) -> usize {
        self.range.start
    }

    /// The byte after the token's last.
    pub fn end(&self) -> usize {
        self.range.end
    }

    /// Whether the token is complete. Only strings, quoted identifiers and block comments can
    /// be unterminated, when the text ends before their closing delimiter.
    pub fn is_terminated(&self) -> bool {
        self.terminated
    }

    /// How far into the text the lexer had looked when it made this token: one past the last
    /// byte it read for this token or any token before it. This token and every one before it
    /// stay the same whatever text replaces the bytes from `reach` on.
    ///
    /// It never decreases from one token to the next. It is at least [`end`](Self::end), and
    /// it can be far past it: whether a lone `$` starts a dollar-quoted string depends on
    /// whether a `$` ends the tag after it (`$tag$`). It is one past the end of the text when
    /// the lexer looked for more: adding text at the end could then change the token, such as
    /// `1e` followed by `5`.
    pub fn reach(&self) -> usize {
        self.reach
    }
}

/// The tokens of `text`, in order. Together they cover the whole text.
pub fn tokenize(text: &str) -> Tokens<'_> {
    Tokens {
        text,
        bytes: text.as_bytes(),
        pos: 0,
        reach: 0,
    }
}

/// Whether `word` is a PostgreSQL key word, in any letter case. Covers every key word of every
/// supported major version, reserved or not.
pub fn is_keyword(word: &str) -> bool {
    contains(keywords::KEYWORDS, word)
}

/// Every PostgreSQL key word, in lowercase and in byte order.
pub fn keywords() -> &'static [&'static str] {
    keywords::KEYWORDS
}

/// Whether `word` is a key word of PL/pgSQL, in any letter case, such as `raise`, `elsif` or
/// `begin`. Covers every key word of every supported major version, reserved or not. Many are
/// also SQL key words ([`is_keyword`]).
pub fn is_plpgsql_keyword(word: &str) -> bool {
    contains(keywords::PLPGSQL_KEYWORDS, word)
}

/// Every PL/pgSQL key word, in lowercase and in byte order.
pub fn plpgsql_keywords() -> &'static [&'static str] {
    keywords::PLPGSQL_KEYWORDS
}

/// Whether `list`, lowercase and in byte order, holds `word` in any letter case.
fn contains(list: &[&str], word: &str) -> bool {
    if word.is_empty() || !word.is_ascii() {
        return false;
    }
    list.binary_search_by(|keyword| {
        keyword
            .bytes()
            .cmp(word.bytes().map(|byte| byte.to_ascii_lowercase()))
    })
    .is_ok()
}

/// The text between the delimiters of a dollar-quoted string, given the whole token, such as
/// `SELECT 1` for `$fn$SELECT 1$fn$`: a byte range of `token`. For an unterminated string it runs
/// to the end. `None` when `token` doesn't start with a dollar-quote delimiter.
pub fn dollar_quote_body(token: &str) -> Option<Range<usize>> {
    let bytes = token.as_bytes();
    if bytes.first() != Some(&b'$') {
        return None;
    }
    let tag_end = dollar_tag_end(bytes, 0);
    if bytes.get(tag_end) != Some(&b'$') {
        return None;
    }
    let delimiter = tag_end + 1;
    let rest = &bytes[delimiter..];
    let closing = &bytes[..delimiter];
    let end = if rest.len() >= delimiter && rest.ends_with(closing) {
        bytes.len() - delimiter
    } else {
        bytes.len()
    };
    Some(delimiter..end.max(delimiter))
}

/// Where the tag of a dollar-quote delimiter would end, after the `$` at `at`: at the first byte
/// that can't be part of the tag. The delimiter is `bytes[at..=end]` if that byte is a `$`.
fn dollar_tag_end(bytes: &[u8], at: usize) -> usize {
    let mut pos = at + 1;
    if bytes.get(pos).is_some_and(|&b| is_ident_start(b)) {
        pos += 1;
        while bytes
            .get(pos)
            .is_some_and(|&b| is_ident_cont(b) && b != b'$')
        {
            pos += 1;
        }
    }
    pos
}

/// The iterator [`tokenize`] returns.
#[derive(Clone, Debug)]
pub struct Tokens<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    /// One past the last position read so far, including positions past the end.
    reach: usize,
}

impl Tokens<'_> {
    /// The text being lexed.
    pub fn text(&self) -> &str {
        self.text
    }

    /// The byte `ahead` bytes past the current position, if there is one.
    fn peek(&mut self, ahead: usize) -> Option<u8> {
        self.look(self.pos + ahead)
    }

    /// The byte at `at`, if there is one. Every byte the lexer reads goes through here, so
    /// that it knows how far it has looked.
    fn look(&mut self, at: usize) -> Option<u8> {
        self.reach = self.reach.max(at + 1);
        self.bytes.get(at).copied()
    }

    fn skip_while(&mut self, keep: impl Fn(u8) -> bool) {
        while self.peek(0).is_some_and(&keep) {
            self.pos += 1;
        }
    }

    /// Lexes the token at the current position and moves past it.
    fn lex(&mut self) -> (TokenKind, bool) {
        let Some(byte) = self.peek(0) else {
            return (TokenKind::Unknown, true);
        };
        match byte {
            b' ' | b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c' => {
                self.skip_while(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c'));
                (TokenKind::Whitespace, true)
            }
            b'-' if self.peek(1) == Some(b'-') => {
                self.skip_while(|b| b != b'\n' && b != b'\r');
                (TokenKind::LineComment, true)
            }
            b'/' if self.peek(1) == Some(b'*') => (TokenKind::BlockComment, self.block_comment()),
            b'\'' => {
                self.pos += 1;
                (TokenKind::String, self.quoted(b'\'', false))
            }
            b'"' => {
                self.pos += 1;
                (TokenKind::QuotedIdentifier, self.quoted(b'"', false))
            }
            b'$' => self.dollar(),
            b'0'..=b'9' => {
                self.number();
                (TokenKind::Number, true)
            }
            // `..`, a range in PL/pgSQL.
            b'.' if self.peek(1) == Some(b'.') => {
                self.pos += 2;
                (TokenKind::Operator, true)
            }
            b'.' if self.peek(1).is_some_and(|b| b.is_ascii_digit()) => {
                self.number();
                (TokenKind::Number, true)
            }
            b'.' => self.single(TokenKind::Dot),
            b',' => self.single(TokenKind::Comma),
            b';' => self.single(TokenKind::Semicolon),
            b'(' => self.single(TokenKind::OpenParen),
            b')' => self.single(TokenKind::CloseParen),
            b'[' => self.single(TokenKind::OpenBracket),
            b']' => self.single(TokenKind::CloseBracket),
            b':' => match self.peek(1) {
                Some(b':') => {
                    self.pos += 2;
                    (TokenKind::DoubleColon, true)
                }
                Some(b'=') => {
                    self.pos += 2;
                    (TokenKind::Operator, true)
                }
                _ => self.single(TokenKind::Colon),
            },
            b if is_operator_char(b) => {
                self.operator();
                (TokenKind::Operator, true)
            }
            b if is_ident_start(b) => self.word(),
            _ => self.single(TokenKind::Unknown),
        }
    }

    fn single(&mut self, kind: TokenKind) -> (TokenKind, bool) {
        self.pos += 1;
        (kind, true)
    }

    /// A `/* ... */` comment; they nest. Returns whether it is terminated.
    fn block_comment(&mut self) -> bool {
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
                        return true;
                    }
                }
                _ => self.pos += 1,
            }
        }
        false
    }

    /// The rest of a quoted string or identifier, after its opening quote. A doubled quote is
    /// part of it; with `backslash_escapes`, so is any character after a backslash. Returns
    /// whether it is terminated.
    fn quoted(&mut self, quote: u8, backslash_escapes: bool) -> bool {
        while let Some(byte) = self.peek(0) {
            if byte == quote {
                if self.peek(1) == Some(quote) {
                    self.pos += 2;
                    continue;
                }
                self.pos += 1;
                return true;
            }
            if backslash_escapes && byte == b'\\' {
                // Skip the escaped character whole, so a token never ends inside one.
                self.pos += 1;
                if let Some(next) = self.peek(0) {
                    self.pos += utf8_len(next);
                }
                continue;
            }
            self.pos += 1;
        }
        false
    }

    /// A word, or a string or quoted identifier with a prefix: `E'...'`, `B'...'`, `X'...'`,
    /// `N'...'`, `U&'...'` or `U&"..."`.
    fn word(&mut self) -> (TokenKind, bool) {
        let start = self.pos;
        self.skip_while(is_ident_cont);
        let bytes = self.bytes;
        let word = &bytes[start..self.pos];
        match (word, self.peek(0), self.peek(1)) {
            ([b'e' | b'E'], Some(b'\''), _) => {
                self.pos += 1;
                (TokenKind::String, self.quoted(b'\'', true))
            }
            ([b'b' | b'B' | b'x' | b'X' | b'n' | b'N'], Some(b'\''), _) => {
                self.pos += 1;
                (TokenKind::String, self.quoted(b'\'', false))
            }
            ([b'u' | b'U'], Some(b'&'), Some(b'\'')) => {
                self.pos += 2;
                (TokenKind::String, self.quoted(b'\'', false))
            }
            ([b'u' | b'U'], Some(b'&'), Some(b'"')) => {
                self.pos += 2;
                (TokenKind::QuotedIdentifier, self.quoted(b'"', false))
            }
            _ => (TokenKind::Word, true),
        }
    }

    /// At a `$`: a parameter (`$1`), a dollar-quoted string, or a lone `$`. A dollar-quoted
    /// string ends at the first occurrence of its delimiter, whatever is inside, as in
    /// PostgreSQL.
    fn dollar(&mut self) -> (TokenKind, bool) {
        if self.peek(1).is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
            self.skip_while(|b| b.is_ascii_digit());
            return (TokenKind::Parameter, true);
        }
        // The tag can be any length, so this can look far ahead: `$abc def` is a lone `$`,
        // while `$abc$` opens a string.
        let tag_end = dollar_tag_end(self.bytes, self.pos);
        if self.look(tag_end) != Some(b'$') {
            return self.single(TokenKind::Unknown);
        }
        let bytes = self.bytes;
        let needle = &bytes[self.pos..=tag_end];
        self.pos = tag_end + 1;
        match find(&bytes[self.pos..], needle) {
            Some(at) => {
                self.pos += at + needle.len();
                (TokenKind::DollarString, true)
            }
            None => {
                // It looked for its closing delimiter up to the end of the text, and more text
                // could hold it.
                self.pos = bytes.len();
                self.look(self.pos);
                (TokenKind::DollarString, false)
            }
        }
    }

    /// A number, as PostgreSQL 16 reads it. Older servers reject `_` separators and the `0x`,
    /// `0o` and `0b` prefixes, but read the same characters as one token.
    fn number(&mut self) {
        let radix = match (self.peek(0), self.peek(1)) {
            (Some(b'0'), Some(b'x' | b'X')) => Some(16),
            (Some(b'0'), Some(b'o' | b'O')) => Some(8),
            (Some(b'0'), Some(b'b' | b'B')) => Some(2),
            _ => None,
        };
        if let Some(radix) = radix
            && self
                .peek(2)
                .is_some_and(|b| b == b'_' || char::from(b).is_digit(radix))
        {
            self.pos += 2;
            self.skip_while(|b| b == b'_' || char::from(b).is_digit(radix));
            return;
        }
        self.digits();
        // A fraction, unless the dot starts `..`, a range in PL/pgSQL.
        if self.peek(0) == Some(b'.') && self.peek(1) != Some(b'.') {
            self.pos += 1;
            self.digits();
        }
        let exponent_digits = match self.peek(1) {
            Some(b'+' | b'-') => 2,
            _ => 1,
        };
        if matches!(self.peek(0), Some(b'e' | b'E'))
            && self
                .peek(exponent_digits)
                .is_some_and(|b| b.is_ascii_digit())
        {
            self.pos += exponent_digits;
            self.digits();
        }
    }

    /// Decimal digits with `_` between them.
    fn digits(&mut self) {
        while let Some(byte) = self.peek(0) {
            let separator = byte == b'_' && self.peek(1).is_some_and(|b| b.is_ascii_digit());
            if byte.is_ascii_digit() || separator {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    /// A run of operator characters. It stops before `--` or `/*`, which start a comment.
    ///
    /// Like PostgreSQL, and for SQL compatibility, an operator of more than one character can
    /// only end in `+` or `-` if it also contains `~`, `!`, `@`, `#`, `^`, `&`, `|`, `` ` ``,
    /// `?` or `%`. Otherwise its trailing `+` and `-` characters are left for the next tokens:
    /// `=-1` is `=`, `-`, `1`, and `=+-` is `=`, `+`, `-`, while `@-` stays one operator.
    fn operator(&mut self) {
        let start = self.pos;
        self.pos += 1;
        while let Some(byte) = self.peek(0).filter(|&byte| is_operator_char(byte)) {
            let comment = matches!(
                (byte, self.peek(1)),
                (b'-', Some(b'-')) | (b'/', Some(b'*'))
            );
            if comment {
                break;
            }
            self.pos += 1;
        }
        let run = &self.bytes[start..self.pos];
        let sign = |byte: &u8| matches!(byte, b'+' | b'-');
        if run.len() > 1
            && run.last().is_some_and(sign)
            && !run.iter().any(is_non_sql_operator_char)
        {
            let kept = run.iter().rposition(|byte| !sign(byte)).unwrap_or(0);
            self.pos = start + kept + 1;
        }
    }
}

impl Iterator for Tokens<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        if self.pos >= self.bytes.len() {
            return None;
        }
        let start = self.pos;
        let (kind, terminated) = self.lex();
        self.reach = self.reach.max(self.pos);
        Some(Token {
            kind,
            range: start..self.pos,
            terminated,
            reach: self.reach,
        })
    }
}

/// The length of the UTF-8 character whose first byte is `first`.
fn utf8_len(first: u8) -> usize {
    match first {
        0xF0..=0xFF => 4,
        0xE0..=0xEF => 3,
        0xC0..=0xDF => 2,
        _ => 1,
    }
}

/// Where `needle` first occurs in `haystack`. Delimiters are short, so a plain scan is enough.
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

/// The characters operators are made of.
fn is_operator_char(byte: u8) -> bool {
    matches!(
        byte,
        b'~' | b'!'
            | b'@'
            | b'#'
            | b'^'
            | b'&'
            | b'|'
            | b'`'
            | b'?'
            | b'+'
            | b'-'
            | b'*'
            | b'/'
            | b'%'
            | b'<'
            | b'>'
            | b'='
    )
}

/// The operator characters that can't occur in an operator of the SQL standard. An operator
/// that contains one of them may end in `+` or `-`.
fn is_non_sql_operator_char(byte: &u8) -> bool {
    matches!(
        byte,
        b'~' | b'!' | b'@' | b'#' | b'^' | b'&' | b'|' | b'`' | b'?' | b'%'
    )
}

#[cfg(test)]
mod tests;
