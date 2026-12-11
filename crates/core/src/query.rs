//! Query results: the columns a statement returns, its rows, and where things are in the SQL
//! text it came from.
//!
//! Running statements is the `pg` crate's job; this module only describes what comes back.

use crate::value::Value;

/// One column of a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    /// The column's name, as the server reports it (`?column?` for an unnamed expression).
    pub name: String,
    /// The OID of the column's type.
    pub type_oid: u32,
    /// The type's name as the server's catalog has it, such as `int4` or `_text` for `text[]`.
    pub type_name: String,
    /// The OID of the table the column comes from, when it is a plain table column.
    pub table_oid: Option<u32>,
    /// The column's attribute number in that table, when it is a plain table column.
    pub column_id: Option<i16>,
    /// The labels of the column's type, in their sort order, when it is an enum or a domain over
    /// one. `None` for every other type, arrays of enums included, and for a type the server's
    /// catalog wasn't asked about.
    pub enum_labels: Option<Vec<String>>,
}

/// One row of a result: a value for each column, in column order.
pub type Row = Vec<Value>;

/// A place in a text, such as an SQL script in the editor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextPosition {
    /// Byte offset from the start of the text. Always on a character boundary.
    pub offset: usize,
    /// Line number, counted from 0. Lines end with `\n`.
    pub line: usize,
    /// Column, counted from 0 in characters (Unicode scalar values) from the start of the line.
    pub column: usize,
}

/// Where each line of a text starts, to turn byte offsets into lines and columns quickly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineIndex {
    line_starts: Vec<usize>,
}

impl LineIndex {
    /// Indexes the lines of `text`.
    pub fn new(text: &str) -> LineIndex {
        let mut line_starts = vec![0];
        line_starts.extend(
            text.bytes()
                .enumerate()
                .filter(|&(_, byte)| byte == b'\n')
                .map(|(i, _)| i + 1),
        );
        LineIndex { line_starts }
    }

    /// The line and column of byte `offset` in `text`, which must be the text this index was
    /// made for. An offset past the end means the end of the text; an offset inside a character
    /// means the start of that character.
    pub fn position(&self, text: &str, offset: usize) -> TextPosition {
        let mut offset = offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        let line = self.line_starts.partition_point(|&start| start <= offset) - 1;
        let start = self.line_starts[line];
        TextPosition {
            offset,
            line,
            column: text[start..offset].chars().count(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn positions_count_lines_from_zero_and_columns_in_characters() {
        let text = "SELECT 1;\nSELECT 'äö', x;\r\n\nEND";
        let index = LineIndex::new(text);
        let at = |offset| {
            let p = index.position(text, offset);
            (p.line, p.column)
        };
        assert_eq!(at(0), (0, 0));
        assert_eq!(at(9), (0, 9));
        assert_eq!(at(10), (1, 0));
        let x = text.find('x').unwrap();
        assert_eq!(at(x), (1, 13), "ä and ö are one column each");
        assert_eq!(at(text.find("END").unwrap()), (3, 0));
        assert_eq!(at(text.len()), (3, 3));
        assert_eq!(at(text.len() + 10), (3, 3));
    }

    #[test]
    fn an_offset_inside_a_character_means_its_start() {
        let text = "a€b";
        let index = LineIndex::new(text);
        assert_eq!(
            index.position(text, 2),
            TextPosition {
                offset: 1,
                line: 0,
                column: 1
            }
        );
        assert_eq!(index.position("", 0), TextPosition::default());
    }

    proptest! {
        #[test]
        fn positions_match_a_naive_count(text in "[a-zé€\n\r ]{0,60}", offset in 0usize..80) {
            let index = LineIndex::new(&text);
            let position = index.position(&text, offset);
            let before = &text[..position.offset];
            prop_assert!(position.offset <= offset.min(text.len()));
            prop_assert_eq!(position.line, before.matches('\n').count());
            let line_start = before.rfind('\n').map_or(0, |i| i + 1);
            prop_assert_eq!(position.column, before[line_start..].chars().count());
        }
    }
}
