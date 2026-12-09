//! JSON text: writing values as JSON, and re-indenting JSON for reading.

use std::fmt::{self, Write};

/// Writes `text` as a JSON string, with quotes and the escapes RFC 8259 requires.
pub(super) fn write_string<W: Write>(out: &mut W, text: &str) -> fmt::Result {
    out.write_char('"')?;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        let escape = match c {
            '"' => "\\\"",
            '\\' => "\\\\",
            '\n' => "\\n",
            '\r' => "\\r",
            '\t' => "\\t",
            '\u{8}' => "\\b",
            '\u{c}' => "\\f",
            c if c < ' ' => "",
            _ => continue,
        };
        out.write_str(&text[start..i])?;
        if escape.is_empty() {
            write!(out, "\\u{:04x}", u32::from(c))?;
        } else {
            out.write_str(escape)?;
        }
        start = i + c.len_utf8();
    }
    out.write_str(&text[start..])?;
    out.write_char('"')
}

/// JSON text re-indented for reading: one member or element per line, two spaces per level,
/// a space after each `:`. Strings, numbers and the order of keys stay exactly as they are,
/// and empty objects and arrays stay on one line.
///
/// The input is not validated; text that isn't JSON comes out re-indented as far as its
/// brackets go, with nothing lost but whitespace outside strings.
pub fn pretty_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    let mut depth = 0usize;
    let mut chars = text.chars().peekable();
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        for _ in 0..depth {
            out.push_str("  ");
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push('"');
                let mut escaped = false;
                for c in chars.by_ref() {
                    out.push(c);
                    match c {
                        _ if escaped => escaped = false,
                        '\\' => escaped = true,
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '{' | '[' => {
                out.push(c);
                while chars.next_if(|c| c.is_whitespace()).is_some() {}
                let close = if c == '{' { '}' } else { ']' };
                if chars.next_if_eq(&close).is_some() {
                    out.push(close);
                } else {
                    depth += 1;
                    newline(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(',');
                newline(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn string(text: &str) -> String {
        let mut out = String::new();
        write_string(&mut out, text).unwrap();
        out
    }

    #[test]
    fn strings_are_escaped() {
        assert_eq!(string("plain"), "\"plain\"");
        assert_eq!(
            string("q\"b\\n\nr\rt\tb\u{8}f\u{c}z\u{1}é"),
            "\"q\\\"b\\\\n\\nr\\rt\\tb\\bf\\fz\\u0001é\""
        );
    }

    #[test]
    fn json_is_indented_two_spaces_per_level() {
        let pretty = pretty_json(r#"{"a": [1, 2, {"b": "x, {y}: \"z\""}], "c": {}, "d": [ ]}"#);
        assert_eq!(
            pretty,
            r#"{
  "a": [
    1,
    2,
    {
      "b": "x, {y}: \"z\""
    }
  ],
  "c": {},
  "d": []
}"#
        );
        assert_eq!(pretty_json("42"), "42");
        assert_eq!(pretty_json("  \"s\"  "), "\"s\"");
        // Unbalanced input loses nothing but whitespace.
        assert_eq!(pretty_json("]]{"), "\n]\n]{\n  ");
    }

    /// Any JSON-like text built from objects, arrays, strings and numbers.
    fn json() -> impl Strategy<Value = String> {
        let leaf = prop_oneof![
            "-?[0-9]{1,5}(\\.[0-9]{1,3})?",
            "\"([a-z ,:{}\\[\\]]|\\\\\"|\\\\\\\\){0,8}\"",
            Just("null".to_owned()),
            Just("true".to_owned()),
        ];
        leaf.prop_recursive(4, 32, 4, |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 0..4)
                    .prop_map(|items| format!("[{}]", items.join(" , "))),
                proptest::collection::vec(("[a-z]{1,3}", inner), 0..4).prop_map(|members| {
                    let members: Vec<_> = members
                        .into_iter()
                        .map(|(key, value)| format!("\"{key}\" :{value}"))
                        .collect();
                    format!("{{ {} }}", members.join(","))
                }),
            ]
        })
    }

    /// The text without whitespace outside strings.
    fn squeeze(text: &str) -> String {
        let mut out = String::new();
        let mut in_string = false;
        let mut escaped = false;
        for c in text.chars() {
            if in_string {
                out.push(c);
                match c {
                    _ if escaped => escaped = false,
                    '\\' => escaped = true,
                    '"' => in_string = false,
                    _ => {}
                }
            } else if c == '"' {
                in_string = true;
                out.push(c);
            } else if !c.is_whitespace() {
                out.push(c);
            }
        }
        out
    }

    proptest! {
        #[test]
        fn pretty_printing_changes_only_whitespace_outside_strings(text in json()) {
            let pretty = pretty_json(&text);
            prop_assert_eq!(squeeze(&pretty), squeeze(&text));
            prop_assert_eq!(pretty_json(&pretty), pretty.clone(), "pretty printing is stable");
        }
    }
}
