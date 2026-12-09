//! Fuzzy matching of what was typed against a name.
//!
//! A name matches when it contains the typed characters in order, in any letter case. How well
//! it matches decides the order of the suggestions, best first: the whole name, a prefix, a run
//! that starts a word of the name (after `_`, a space or a dot), a run anywhere, and finally
//! characters spread over the name, fewer and longer runs first. Spread characters only match
//! when the first one starts a word, so `cid` finds `customer_id` but `tot` doesn't find
//! `stdout`.

use std::ops::Range;

/// How well a name matches, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Tier {
    /// Nothing was typed: every name matches equally.
    Any,
    /// The whole name.
    Exact,
    /// The start of the name.
    Prefix,
    /// A run at the start of a word inside the name: `id` in `customer_id`.
    WordStart,
    /// A run anywhere in the name.
    Substring,
    /// The characters in order, with gaps, the first one starting a word.
    Scattered,
}

impl Tier {
    /// How the tier ranks: the whole name ranks like a prefix, so that among the names that
    /// start with what was typed, other things (such as what kind of name it is) decide first.
    pub(crate) fn rank(self) -> u8 {
        match self {
            Tier::Any => 0,
            Tier::Exact | Tier::Prefix => 1,
            Tier::WordStart => 2,
            Tier::Substring => 3,
            Tier::Scattered => 4,
        }
    }
}

/// A name that matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Match {
    /// How well it matches.
    pub(crate) tier: Tier,
    /// The number of runs the typed characters form in the name: 1 unless scattered.
    pub(crate) runs: usize,
    /// The bytes of the name that match, in order and not overlapping.
    pub(crate) ranges: Vec<Range<usize>>,
}

/// How `name` matches `query`, or `None` if it doesn't contain the characters of `query` in
/// order. Letter case is ignored.
#[cfg(test)]
pub(crate) fn fuzzy_match(query: &str, name: &str) -> Option<Match> {
    Pattern::new(query).matches(name)
}

/// What was typed, prepared for matching many names.
#[derive(Clone, Debug)]
pub(crate) struct Pattern {
    /// The typed characters, folded to lowercase.
    chars: Vec<char>,
}

impl Pattern {
    pub(crate) fn new(query: &str) -> Self {
        Self {
            chars: query.chars().flat_map(char::to_lowercase).collect(),
        }
    }

    /// How `name` matches, or `None` if it doesn't contain the typed characters in order.
    /// Letter case is ignored.
    pub(crate) fn matches(&self, name: &str) -> Option<Match> {
        if self.chars.is_empty() {
            return Some(Match {
                tier: Tier::Any,
                runs: 0,
                ranges: Vec::new(),
            });
        }
        // Most names don't match at all: reject them without allocating.
        let mut wanted = self.chars.iter().peekable();
        for c in name.chars().flat_map(char::to_lowercase) {
            if wanted.next_if_eq(&&c).is_some() && wanted.peek().is_none() {
                break;
            }
        }
        if wanted.peek().is_some() {
            return None;
        }
        best_match(&self.chars, name)
    }
}

/// How `name` matches the folded `query`, which it contains in order.
fn best_match(query: &[char], name: &str) -> Option<Match> {
    // The name's characters folded to lowercase, each with the byte range of the character it
    // comes from.
    let folded: Vec<(char, Range<usize>)> = name
        .char_indices()
        .flat_map(|(at, c)| {
            let range = at..at + c.len_utf8();
            c.to_lowercase().map(move |lower| (lower, range.clone()))
        })
        .collect();
    if query.len() > folded.len() {
        return None;
    }
    let run_at = |start: usize| {
        folded[start..]
            .iter()
            .zip(query)
            .all(|((c, _), q)| c == q)
            .then(|| folded[start].1.start..folded[start + query.len() - 1].1.end)
    };
    if let Some(range) = run_at(0) {
        let tier = if folded.len() == query.len() {
            Tier::Exact
        } else {
            Tier::Prefix
        };
        return Some(single(tier, range));
    }
    let last_start = folded.len() - query.len();
    let mut substring = None;
    for start in 1..=last_start {
        if let Some(range) = run_at(start) {
            if is_word_start(&folded, start) {
                return Some(single(Tier::WordStart, range));
            }
            substring.get_or_insert(range);
        }
    }
    if let Some(range) = substring {
        return Some(single(Tier::Substring, range));
    }
    scattered(query, &folded)
}

fn single(tier: Tier, range: Range<usize>) -> Match {
    Match {
        tier,
        runs: 1,
        ranges: vec![range],
    }
}

/// Whether the character at `index` starts a word: it follows a separator.
fn is_word_start(folded: &[(char, Range<usize>)], index: usize) -> bool {
    index == 0
        || folded
            .get(index - 1)
            .is_some_and(|(c, _)| matches!(c, '_' | ' ' | '.' | '-' | '$'))
}

/// The query's characters spread over the name. Each character goes to the next word start
/// that has it if there is one before the next plain occurrence would leave too little name for
/// the rest; otherwise to its next occurrence.
fn scattered(query: &[char], folded: &[(char, Range<usize>)]) -> Option<Match> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    for (qi, q) in query.iter().enumerate() {
        let remaining = query.len() - qi - 1;
        let limit = folded.len().saturating_sub(remaining);
        let candidates = || (at..limit).filter(|&i| folded[i].0 == *q);
        // Continuing the current run is best, then a word start, then anything.
        let continues = ranges
            .last()
            .is_some_and(|last| at < folded.len() && folded[at].1.start == last.end)
            && folded.get(at).is_some_and(|(c, _)| c == q);
        let rest = &query[qi + 1..];
        let index = if continues && can_follow(rest, folded, at + 1) {
            at
        } else {
            let word_start =
                candidates().find(|&i| is_word_start(folded, i) && can_follow(rest, folded, i + 1));
            if qi == 0 {
                // The first character must start a word.
                word_start?
            } else {
                word_start.or_else(|| candidates().next())?
            }
        };
        let range = folded[index].1.clone();
        match ranges.last_mut() {
            Some(last) if last.end == range.start => last.end = range.end,
            // A character folded from the same one (rare) shares its range.
            Some(last) if last.end >= range.end => {}
            _ => ranges.push(range),
        }
        at = index + 1;
    }
    Some(Match {
        tier: Tier::Scattered,
        runs: ranges.len(),
        ranges,
    })
}

/// Whether `rest` occurs in order in the name from `from` on.
fn can_follow(rest: &[char], folded: &[(char, Range<usize>)], from: usize) -> bool {
    let mut name = folded.iter().skip(from).map(|(c, _)| c);
    rest.iter().all(|q| name.any(|c| c == q))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn tier(query: &str, name: &str) -> Option<Tier> {
        fuzzy_match(query, name).map(|m| m.tier)
    }

    #[test]
    fn tiers_order_the_kinds_of_match() {
        assert_eq!(tier("", "orders"), Some(Tier::Any));
        assert_eq!(tier("orders", "Orders"), Some(Tier::Exact));
        assert_eq!(tier("ord", "orders"), Some(Tier::Prefix));
        assert_eq!(tier("ORD", "orders"), Some(Tier::Prefix));
        assert_eq!(tier("id", "customer_id"), Some(Tier::WordStart));
        assert_eq!(tier("tom", "customer_id"), Some(Tier::Substring));
        assert_eq!(tier("cid", "customer_id"), Some(Tier::Scattered));
        assert_eq!(tier("xyz", "customer_id"), None);
        assert_eq!(tier("tot", "stdout"), None);
        assert_eq!(tier("ot", "customer_id"), None);
        assert_eq!(tier("orderss", "orders"), None);
        assert!(Tier::Exact < Tier::Prefix && Tier::Substring < Tier::Scattered);
        assert_eq!(Tier::Exact.rank(), Tier::Prefix.rank());
        assert!(Tier::Any.rank() < Tier::Prefix.rank());
        assert!(Tier::WordStart.rank() < Tier::Substring.rank());
        assert!(Tier::Substring.rank() < Tier::Scattered.rank());
    }

    #[test]
    fn ranges_mark_the_matched_bytes() {
        let m = fuzzy_match("cid", "customer_id").unwrap();
        // `c`, then `id` at the word start rather than the `i` in nothing before it.
        assert_eq!(m.ranges, vec![0..1, 9..11]);
        assert_eq!(m.runs, 2);
        let m = fuzzy_match("ci", "created_at_id").unwrap();
        assert_eq!(m.ranges, vec![0..1, 11..12]);
        let m = fuzzy_match("ord", "my_orders").unwrap();
        assert_eq!(m.ranges, vec![3..6]);
        // A word start is skipped when the rest of the query wouldn't fit after it.
        let m = fuzzy_match("abc", "axbc_b").unwrap();
        assert_eq!(m.ranges, vec![0..1, 2..4]);
    }

    #[test]
    fn non_ascii_names_match_on_character_boundaries() {
        let m = fuzzy_match("é", "café").unwrap();
        assert_eq!(m.tier, Tier::Substring);
        assert_eq!(m.ranges, vec![3..5]);
        let m = fuzzy_match("CAFÉ", "café").unwrap();
        assert_eq!(m.tier, Tier::Exact);
        assert_eq!(m.ranges, vec![0..5]);
    }

    proptest! {
        #[test]
        fn matches_are_ordered_in_bounds_and_cover_the_query(
            name in "[a-zA-Z_é ]{0,16}",
            picks in proptest::collection::vec(any::<bool>(), 0..16),
        ) {
            // A query made of the name's first character and some of the others, in order,
            // always matches.
            let query: String = name
                .chars()
                .zip(std::iter::once(&true).chain(&picks).chain(std::iter::repeat(&false)))
                .filter(|(_, keep)| **keep)
                .map(|(c, _)| c)
                .collect();
            let m = fuzzy_match(&query, &name).expect("a subsequence matches");
            let mut end = 0;
            let mut matched = String::new();
            for range in &m.ranges {
                prop_assert!(range.start >= end && range.start < range.end);
                prop_assert!(name.is_char_boundary(range.start) && name.is_char_boundary(range.end));
                end = range.end;
                matched.push_str(&name[range.clone()]);
            }
            prop_assert!(end <= name.len());
            prop_assert_eq!(matched.to_lowercase(), query.to_lowercase());
        }
    }
}
