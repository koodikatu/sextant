//! A statement as a list of tokens with their text and nesting depth, for the checks that look
//! at a statement's words: [`super::safety`] and [`super::autocommit`].

use super::{Token, tokens};

/// One token of a statement.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Word<'a> {
    pub(crate) kind: Token,
    pub(crate) text: &'a str,
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// How many parentheses are open around the token. A parenthesis has the depth of what is
    /// around it, so a matching pair has the same depth.
    pub(crate) depth: usize,
}

impl Word<'_> {
    /// Whether the token is the unquoted word `keyword`, in any case.
    pub(crate) fn is(&self, keyword: &str) -> bool {
        self.kind == Token::Word && self.text.eq_ignore_ascii_case(keyword)
    }

    /// Whether the token is one of the unquoted words `keywords`.
    pub(crate) fn is_any(&self, keywords: &[&str]) -> bool {
        keywords.iter().any(|keyword| self.is(keyword))
    }

    /// Whether the token is the punctuation `text`, such as `,` or `(`.
    pub(crate) fn is_punct(&self, text: &str) -> bool {
        self.kind != Token::Word && self.text == text
    }

    /// Whether the token can name something: a word or a quoted identifier.
    pub(crate) fn is_name(&self) -> bool {
        match self.kind {
            Token::Word => true,
            Token::Other => {
                self.text.starts_with('"')
                    || self.text.starts_with("U&\"")
                    || self.text.starts_with("u&\"")
            }
            _ => false,
        }
    }
}

/// The tokens of `sql`, with their depth.
pub(crate) fn words(sql: &str) -> Vec<Word<'_>> {
    let mut depth = 0_usize;
    tokens(sql)
        .map(|lexeme| {
            let kind = lexeme.kind;
            let at = match kind {
                Token::OpenParen => {
                    depth += 1;
                    depth - 1
                }
                Token::CloseParen => {
                    depth = depth.saturating_sub(1);
                    depth
                }
                _ => depth,
            };
            Word {
                kind,
                text: &sql[lexeme.start..lexeme.end],
                start: lexeme.start,
                end: lexeme.end,
                depth: at,
            }
        })
        .collect()
}

/// A possibly qualified name starting at `words[at]`, such as `public."Orders"`: where it ends
/// in the text, and the index of the token after it.
pub(crate) fn qualified_name(words: &[Word<'_>], at: usize) -> Option<(usize, usize)> {
    let first = words.get(at).filter(|word| word.is_name())?;
    let mut end = first.end;
    let mut next = at + 1;
    while let (Some(dot), Some(part)) = (words.get(next), words.get(next + 1)) {
        if !dot.is_punct(".") || !part.is_name() {
            break;
        }
        end = part.end;
        next += 2;
    }
    Some((end, next))
}

/// The text from the start of `words[from]` to the end of `words[to - 1]`, as written.
pub(crate) fn text_of<'a>(sql: &'a str, words: &[Word<'_>]) -> &'a str {
    match (words.first(), words.last()) {
        (Some(first), Some(last)) => &sql[first.start..last.end],
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_know_their_depth_and_skip_comments() {
        let sql = "a /* x */ (b (c), d) -- e\n f";
        let found: Vec<_> = words(sql).iter().map(|w| (w.text, w.depth)).collect();
        assert_eq!(
            found,
            [
                ("a", 0),
                ("(", 0),
                ("b", 1),
                ("(", 1),
                ("c", 2),
                (")", 1),
                (",", 1),
                ("d", 1),
                (")", 0),
                ("f", 0)
            ]
        );
    }

    #[test]
    fn qualified_names_take_their_dots_and_quotes() {
        let sql = r#"x public."Order Items" , z.*"#;
        let found = words(sql);
        assert_eq!(qualified_name(&found, 0), Some((1, 1)));
        let (end, next) = qualified_name(&found, 1).unwrap();
        assert_eq!(&sql[found[1].start..end], r#"public."Order Items""#);
        assert!(found[next].is_punct(","));
        // `z.*` is a name followed by `.` and `*`.
        let (end, next) = qualified_name(&found, 5).unwrap();
        assert_eq!(&sql[found[5].start..end], "z");
        assert!(found[next].is_punct("."));
        assert_eq!(qualified_name(&found, 4), None, "a comma names nothing");
        assert_eq!(qualified_name(&found, 99), None);
        assert!(words("U&\"d\\0061t\"")[0].is_name());
        assert!(!words("'text'")[0].is_name());
        assert!(!words("(")[0].is_name());
        assert_eq!(text_of(sql, &[]), "");
    }
}
