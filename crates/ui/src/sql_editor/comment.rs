//! Toggling `--` line comments on the lines the selections touch.

use std::ops::Range;

/// The comment marker, and what is inserted to comment a line out.
const MARKER: &str = "--";
const INSERT: &str = "-- ";

/// What toggling comments does to the text: replace `range` with `text`, then select
/// `selections`, given as the editor gives them (byte ranges and whether each is reversed),
/// in the new text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommentEdit {
    pub range: Range<usize>,
    pub text: String,
    pub selections: Vec<(Range<usize>, bool)>,
}

/// One change to one line: at `at`, remove `removed` bytes and insert `inserted`.
#[derive(Clone, Copy, Debug)]
struct LineChange {
    at: usize,
    removed: usize,
    inserted: &'static str,
}

/// Comments out the lines that `selections` touch, or, when every one of them that isn't blank
/// is already a comment, uncomments them.
///
/// A selection that ends at the very start of a line doesn't touch that line. Lines are
/// commented at the indentation of the least indented of them, so the comment markers line up;
/// blank lines are left alone unless all the lines are blank. Uncommenting removes the `--`
/// and one space after it.
pub fn toggle_line_comments(text: &str, selections: &[(Range<usize>, bool)]) -> CommentEdit {
    let starts = line_starts(text);
    let line_of = |offset: usize| starts.partition_point(|&start| start <= offset) - 1;
    let mut lines: Vec<usize> = Vec::new();
    for (range, _) in selections {
        let first = line_of(range.start);
        let mut last = line_of(range.end);
        if last > first && starts[last] == range.end {
            last -= 1;
        }
        lines.extend(first..=last);
    }
    lines.sort_unstable();
    lines.dedup();

    let line_text = |line: usize| {
        let start = starts[line];
        let end = starts.get(line + 1).map_or(text.len(), |&next| next - 1);
        &text[start..end]
    };
    let indent = |line: &str| line.len() - line.trim_start_matches([' ', '\t']).len();
    let blank = |line: usize| line_text(line).trim().is_empty();
    let filled: Vec<usize> = lines.iter().copied().filter(|&line| !blank(line)).collect();
    let uncomment = !filled.is_empty()
        && filled.iter().all(|&line| {
            let content = line_text(line);
            content[indent(content)..].starts_with(MARKER)
        });

    let changes: Vec<LineChange> = if uncomment {
        filled
            .iter()
            .map(|&line| {
                let content = line_text(line);
                let at = starts[line] + indent(content);
                let after = &text[at + MARKER.len()..];
                let space = usize::from(after.starts_with(' '));
                LineChange {
                    at,
                    removed: MARKER.len() + space,
                    inserted: "",
                }
            })
            .collect()
    } else {
        let targets = if filled.is_empty() { &lines } else { &filled };
        let column = targets
            .iter()
            .map(|&line| indent(line_text(line)))
            .min()
            .unwrap_or(0);
        targets
            .iter()
            .map(|&line| LineChange {
                at: starts[line] + column.min(line_text(line).len()),
                removed: 0,
                inserted: INSERT,
            })
            .collect()
    };

    let range = lines.first().map_or(0, |&line| starts[line])
        ..lines
            .last()
            .map_or(0, |&line| starts[line] + line_text(line).len());
    let mut replacement = String::with_capacity(range.len() + changes.len() * INSERT.len());
    let mut at = range.start;
    for change in &changes {
        replacement.push_str(&text[at..change.at]);
        replacement.push_str(change.inserted);
        at = change.at + change.removed;
    }
    replacement.push_str(&text[at..range.end]);

    let selections = selections
        .iter()
        .map(|(selection, reversed)| {
            let collapsed = selection.is_empty();
            let start = map_offset(&changes, selection.start, collapsed);
            let end = map_offset(&changes, selection.end, true);
            (start..end.max(start), *reversed)
        })
        .collect();
    CommentEdit {
        range,
        text: replacement,
        selections,
    }
}

/// Where `offset` of the old text is after `changes`. An offset right where text is inserted
/// stays before it, unless `after_insertion`; one inside removed text moves to where it was.
fn map_offset(changes: &[LineChange], offset: usize, after_insertion: bool) -> usize {
    let mut mapped = offset;
    for change in changes {
        if change.at > offset || (change.at == offset && !after_insertion) {
            break;
        }
        let removed_before = (offset - change.at).min(change.removed);
        mapped = mapped - removed_before + change.inserted.len();
    }
    mapped
}

/// The byte offset where each line starts. The first line starts at 0.
fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Applies `edit` to `text`.
    fn apply(text: &str, edit: &CommentEdit) -> String {
        let mut out = text.to_owned();
        out.replace_range(edit.range.clone(), &edit.text);
        out
    }

    fn toggle(text: &str, selection: Range<usize>) -> (String, Range<usize>) {
        let edit = toggle_line_comments(text, &[(selection, false)]);
        let toggled = apply(text, &edit);
        (toggled, edit.selections[0].0.clone())
    }

    #[test]
    fn comments_out_the_caret_line() {
        let (text, caret) = toggle("SELECT 1;\nSELECT 2;", 12..12);
        assert_eq!(text, "SELECT 1;\n-- SELECT 2;");
        assert_eq!(caret, 15..15);
        let (text, caret) = toggle(&text, caret);
        assert_eq!(text, "SELECT 1;\nSELECT 2;");
        assert_eq!(caret, 12..12);
    }

    #[test]
    fn comments_out_selected_lines_at_their_common_indentation() {
        let text = "  a\n\n    b\nc";
        let (toggled, selection) = toggle(text, 0..11);
        assert_eq!(toggled, "  -- a\n\n  --   b\nc");
        // The selection keeps the lines whole: it starts before the inserted marker.
        assert_eq!(selection, 0..17);
        let (back, _) = toggle(&toggled, selection);
        assert_eq!(back, text);
    }

    #[test]
    fn a_selection_ending_at_a_line_start_leaves_that_line() {
        let (text, _) = toggle("a\nb\nc", 0..2);
        assert_eq!(text, "-- a\nb\nc");
    }

    #[test]
    fn mixed_lines_are_commented_out() {
        let (text, _) = toggle("-- a\nb", 0..6);
        assert_eq!(text, "-- -- a\n-- b");
    }

    #[test]
    fn uncommenting_removes_one_space_only() {
        let (text, _) = toggle("--  a\n--b\n  --\n", 0..15);
        assert_eq!(text, " a\nb\n  \n");
    }

    #[test]
    fn blank_lines_are_commented_when_nothing_else_is_selected() {
        let (text, caret) = toggle("a\n\nb", 2..2);
        assert_eq!(text, "a\n-- \nb");
        assert_eq!(caret, 5..5);
    }

    #[test]
    fn every_cursor_toggles_its_own_line() {
        let text = "a\nb\nc";
        let edit = toggle_line_comments(text, &[(4..4, false), (0..1, true)]);
        assert_eq!(apply(text, &edit), "-- a\nb\n-- c");
        assert_eq!(edit.selections, [(10..10, false), (0..4, true)]);
        assert_eq!(edit.range, 0..5);
    }

    proptest! {
        #[test]
        fn toggling_twice_restores_the_text(
            lines in prop::collection::vec("[ a-c-]{0,6}", 1..6),
            a in 0usize..60,
            b in 0usize..60,
        ) {
            let text = lines.join("\n");
            let a = a.min(text.len());
            let b = b.min(text.len());
            let (once, selection) = toggle(&text, a.min(b)..a.max(b));
            prop_assert!(selection.end <= once.len());
            // Lines that were already comments may be uncommented: only check texts where
            // toggling commented them out.
            let toggled = toggle_line_comments(&text, &[(a.min(b)..a.max(b), false)]);
            prop_assume!(toggled.text.len() > toggled.range.len());
            let (twice, _) = toggle(&once, selection);
            prop_assert_eq!(twice, text);
        }
    }
}
