//! Fuzzy matching for the command palette: the query's characters must appear in the candidate
//! in order, and matches that start words and run together rank first.
//!
//! "tgsb" matches "Toggle sidebar"; "sidebar" ranks "Focus the sidebar" above
//! "Show or hide the sidebar results" only by how the letters line up, never by length alone.

use std::ops::Range;

/// Points for each matched character.
const MATCH: i32 = 16;
/// Extra points for a character that starts a word.
const WORD_START: i32 = 24;
/// Extra points for matching the candidate's first character.
const FIRST_CHAR: i32 = 8;
/// Extra points for a character right after the previous match.
const CONSECUTIVE: i32 = 20;
/// Points lost for each candidate character skipped between two matches, up to [`MAX_GAP`].
const GAP: i32 = 2;
/// The most points one gap can cost.
const MAX_GAP: i32 = 12;
/// Points lost for each character skipped before the first match, up to [`MAX_GAP`].
const LEADING_GAP: i32 = 1;

/// How well a query matches a candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzyMatch {
    score: i32,
    ranges: Vec<Range<usize>>,
}

impl FuzzyMatch {
    /// Higher is better. Only comparable between matches of the same query.
    pub fn score(&self) -> i32 {
        self.score
    }

    /// The byte ranges of the candidate's matched characters, merged where they touch, in order.
    pub fn ranges(&self) -> &[Range<usize>] {
        &self.ranges
    }
}

/// Matches `query` against `candidate`, ignoring case and the spaces in the query. `None` when
/// some query character doesn't appear in order. An empty query matches everything with a
/// score of 0.
///
/// To match one query against many candidates, prepare it once with [`FuzzyQuery`] and reuse a
/// [`FuzzyMatcher`]: the result is the same, without allocating for each candidate.
pub fn fuzzy_match(query: &str, candidate: &str) -> Option<FuzzyMatch> {
    FuzzyMatcher::default().find(&FuzzyQuery::new(query), candidate)
}

/// A query prepared for matching: lowercase, without its spaces.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FuzzyQuery {
    chars: Vec<char>,
}

impl FuzzyQuery {
    /// Prepares `query`.
    pub fn new(query: &str) -> Self {
        Self {
            chars: query
                .chars()
                .filter(|c| !c.is_whitespace())
                .flat_map(char::to_lowercase)
                .collect(),
        }
    }

    /// Whether the query matches everything: it has no characters but spaces.
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    /// Whether every candidate this query matches is also matched by `earlier`: true when the
    /// characters of `earlier` appear in this query in order, as when more is typed. Then only
    /// the matches of `earlier` need to be tried.
    pub fn narrows(&self, earlier: &FuzzyQuery) -> bool {
        let mut mine = self.chars.iter();
        earlier.chars.iter().all(|c| mine.any(|m| m == c))
    }
}

/// Matches prepared queries against candidates, reusing its buffers from one candidate to the
/// next. Gives the same results as [`fuzzy_match`].
#[derive(Debug, Default)]
pub struct FuzzyMatcher {
    /// (byte offset, lowercase char, original char) for each candidate character.
    chars: Vec<(usize, char, char)>,
    /// The word-start bonus of each candidate character.
    boundary: Vec<i32>,
    /// `best[i * n + j]`: the best score matching `query[..=i]` with `query[i]` at candidate
    /// position `j`, for a candidate of `n` characters.
    best: Vec<Option<i32>>,
    /// `run[i * n + j]`: the boundary bonus of the run of consecutive matches that position
    /// ends, which every character of the run earns, so a whole word matched in one piece beats
    /// letters picked from several words. Only read where `best` is set.
    run: Vec<i32>,
    /// `from[i * n + j]`: the candidate position of `query[i - 1]`. Only read where `best` is
    /// set.
    from: Vec<usize>,
}

impl FuzzyMatcher {
    /// The score of `candidate` for `query`, as [`FuzzyMatch::score`] gives it, without
    /// working out what to highlight. `None` when it doesn't match.
    pub fn score(&mut self, query: &FuzzyQuery, candidate: &str) -> Option<i32> {
        if query.is_empty() {
            return Some(0);
        }
        self.fill(query, candidate).map(|(_, score)| score)
    }

    /// Matches `query` against `candidate`, as [`fuzzy_match`] does.
    pub fn find(&mut self, query: &FuzzyQuery, candidate: &str) -> Option<FuzzyMatch> {
        if query.is_empty() {
            return Some(FuzzyMatch {
                score: 0,
                ranges: Vec::new(),
            });
        }
        let (end, score) = self.fill(query, candidate)?;
        let n = self.chars.len();
        let last = query.chars.len() - 1;
        let mut positions = vec![end];
        let mut j = end;
        for i in (1..=last).rev() {
            j = self.from[i * n + j];
            positions.push(j);
        }
        positions.reverse();

        let mut ranges: Vec<Range<usize>> = Vec::new();
        for position in positions {
            let (offset, _, original) = self.chars[position];
            let range = offset..offset + original.len_utf8();
            match ranges.last_mut() {
                Some(last) if last.end == range.start => last.end = range.end,
                _ => ranges.push(range),
            }
        }
        Some(FuzzyMatch { score, ranges })
    }

    /// Scores every way `query` (not empty) can match `candidate`, and returns the candidate
    /// position of the last query character in the best one, with its score.
    fn fill(&mut self, query: &FuzzyQuery, candidate: &str) -> Option<(usize, i32)> {
        let query = &query.chars;
        // Most candidates don't match at all: find that out before building anything.
        if !contains_in_order(query, candidate) {
            return None;
        }
        let chars = &mut self.chars;
        chars.clear();
        chars.extend(
            candidate
                .char_indices()
                .map(|(offset, c)| (offset, lowercase(c), c)),
        );
        let chars = &*chars;
        let n = chars.len();

        let boundary = &mut self.boundary;
        boundary.clear();
        boundary.extend((0..n).map(|j| {
            let current = chars[j].2;
            let starts_word = match j.checked_sub(1).map(|i| chars[i].2) {
                None => true,
                Some(previous) => {
                    !previous.is_alphanumeric()
                        || (previous.is_lowercase() && current.is_uppercase())
                }
            };
            let mut bonus = if starts_word { WORD_START } else { 0 };
            if j == 0 {
                bonus += FIRST_CHAR;
            }
            bonus
        }));
        let boundary = &*boundary;

        let cells = query.len() * n;
        let best = &mut self.best;
        best.clear();
        best.resize(cells, None);
        let run = &mut self.run;
        run.resize(cells, 0);
        let from = &mut self.from;
        from.resize(cells, 0);
        for (i, &q) in query.iter().enumerate() {
            for j in i..n {
                if chars[j].1 != q {
                    continue;
                }
                let cell = i * n + j;
                if i == 0 {
                    let leading = (j as i32 * LEADING_GAP).min(MAX_GAP);
                    best[cell] = Some(MATCH + boundary[j] - leading);
                    run[cell] = boundary[j];
                    continue;
                }
                let row = (i - 1) * n;
                let mut choice: Option<(i32, usize, i32)> = None;
                for k in (i - 1)..j {
                    let Some(previous) = best[row + k] else {
                        continue;
                    };
                    let gap = j - k - 1;
                    let (step, bonus) = if gap == 0 {
                        (CONSECUTIVE, boundary[j].max(run[row + k]))
                    } else {
                        (-((gap as i32 * GAP).min(MAX_GAP)), boundary[j])
                    };
                    let score = previous + step + MATCH + bonus;
                    if choice.is_none_or(|(best_score, _, _)| score > best_score) {
                        choice = Some((score, k, bonus));
                    }
                }
                if let Some((score, k, bonus)) = choice {
                    best[cell] = Some(score);
                    run[cell] = bonus;
                    from[cell] = k;
                }
            }
        }

        let last = (query.len() - 1) * n;
        best[last..last + n]
            .iter()
            .enumerate()
            .filter_map(|(j, score)| score.map(|score| (j, score)))
            // The earliest end wins a tie, so highlights stay to the left.
            .fold(None, |acc: Option<(usize, i32)>, (j, score)| match acc {
                Some((_, best)) if best >= score => acc,
                _ => Some((j, score)),
            })
    }
}

/// How a candidate character compares with the query's: its first lowercase character.
fn lowercase(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

/// Whether the characters of `query` all appear in `candidate`, in order.
fn contains_in_order(query: &[char], candidate: &str) -> bool {
    let mut wanted = query.iter();
    let mut next = wanted.next();
    for c in candidate.chars() {
        let Some(&q) = next else {
            break;
        };
        if lowercase(c) == q {
            next = wanted.next();
        }
    }
    next.is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The matcher as it was before [`FuzzyMatcher`]: matches `query` against `candidate`, ignoring case and the spaces in the query. `None` when
    /// some query character doesn't appear in order. An empty query matches everything with a
    /// score of 0.
    fn reference(query: &str, candidate: &str) -> Option<FuzzyMatch> {
        let query: Vec<char> = query
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect();
        if query.is_empty() {
            return Some(FuzzyMatch {
                score: 0,
                ranges: Vec::new(),
            });
        }
        // (byte offset, lowercase char, original char) for each candidate character.
        let chars: Vec<(usize, char, char)> = candidate
            .char_indices()
            .map(|(offset, c)| (offset, c.to_lowercase().next().unwrap_or(c), c))
            .collect();
        if chars.len() < query.len() {
            return None;
        }

        // The word-start bonus of each candidate character.
        let boundary: Vec<i32> = (0..chars.len())
            .map(|j| {
                let current = chars[j].2;
                let starts_word = match j.checked_sub(1).map(|i| chars[i].2) {
                    None => true,
                    Some(previous) => {
                        !previous.is_alphanumeric()
                            || (previous.is_lowercase() && current.is_uppercase())
                    }
                };
                let mut bonus = if starts_word { WORD_START } else { 0 };
                if j == 0 {
                    bonus += FIRST_CHAR;
                }
                bonus
            })
            .collect();

        // best[i][j]: the best score matching query[..=i] with query[i] at candidate position j;
        // run[i][j]: the boundary bonus of the run of consecutive matches that position ends, which
        // every character of the run earns, so a whole word matched in one piece beats letters
        // picked from several words; from[i][j]: the candidate position of query[i - 1].
        let n = chars.len();
        let mut best = vec![vec![None::<i32>; n]; query.len()];
        let mut run = vec![vec![0i32; n]; query.len()];
        let mut from = vec![vec![0usize; n]; query.len()];
        for (i, &q) in query.iter().enumerate() {
            for j in i..n {
                if chars[j].1 != q {
                    continue;
                }
                if i == 0 {
                    let leading = (j as i32 * LEADING_GAP).min(MAX_GAP);
                    best[0][j] = Some(MATCH + boundary[j] - leading);
                    run[0][j] = boundary[j];
                    continue;
                }
                let mut choice: Option<(i32, usize, i32)> = None;
                for k in (i - 1)..j {
                    let Some(previous) = best[i - 1][k] else {
                        continue;
                    };
                    let gap = j - k - 1;
                    let (step, bonus) = if gap == 0 {
                        (CONSECUTIVE, boundary[j].max(run[i - 1][k]))
                    } else {
                        (-((gap as i32 * GAP).min(MAX_GAP)), boundary[j])
                    };
                    let score = previous + step + MATCH + bonus;
                    if choice.is_none_or(|(best_score, _, _)| score > best_score) {
                        choice = Some((score, k, bonus));
                    }
                }
                if let Some((score, k, bonus)) = choice {
                    best[i][j] = Some(score);
                    run[i][j] = bonus;
                    from[i][j] = k;
                }
            }
        }

        let last = query.len() - 1;
        let (end, score) = best[last]
            .iter()
            .enumerate()
            .filter_map(|(j, score)| score.map(|score| (j, score)))
            // The earliest end wins a tie, so highlights stay to the left.
            .fold(None, |acc: Option<(usize, i32)>, (j, score)| match acc {
                Some((_, best)) if best >= score => acc,
                _ => Some((j, score)),
            })?;

        let mut positions = vec![end];
        let mut j = end;
        for i in (1..=last).rev() {
            j = from[i][j];
            positions.push(j);
        }
        positions.reverse();

        let mut ranges: Vec<Range<usize>> = Vec::new();
        for position in positions {
            let (offset, _, original) = chars[position];
            let range = offset..offset + original.len_utf8();
            match ranges.last_mut() {
                Some(last) if last.end == range.start => last.end = range.end,
                _ => ranges.push(range),
            }
        }
        Some(FuzzyMatch { score, ranges })
    }

    fn highlighted(query: &str, candidate: &str) -> Vec<String> {
        fuzzy_match(query, candidate)
            .unwrap()
            .ranges()
            .iter()
            .map(|range| candidate[range.clone()].to_owned())
            .collect()
    }

    fn score(query: &str, candidate: &str) -> i32 {
        fuzzy_match(query, candidate).unwrap().score()
    }

    #[test]
    fn matches_characters_in_order_ignoring_case() {
        assert!(fuzzy_match("tgsb", "Toggle sidebar").is_some());
        assert!(fuzzy_match("SIDE", "Toggle sidebar").is_some());
        assert!(fuzzy_match("bs", "Toggle sidebar").is_none());
        assert!(fuzzy_match("xyz", "Toggle sidebar").is_none());
        assert!(fuzzy_match("rabedis", "Toggle sidebar").is_none());
        assert!(fuzzy_match("toggle sidebar!", "Toggle sidebar").is_none());
    }

    #[test]
    fn an_empty_query_matches_everything() {
        let m = fuzzy_match("", "Anything").unwrap();
        assert_eq!(m.score(), 0);
        assert!(m.ranges().is_empty());
        assert_eq!(fuzzy_match("   ", "").map(|m| m.score()), Some(0));
        assert!(fuzzy_match("a", "").is_none());
    }

    #[test]
    fn a_query_narrows_the_queries_it_extends() {
        let query = |text| FuzzyQuery::new(text);
        assert!(query("ord").narrows(&query("or")), "a character typed");
        assert!(
            query("shop.ord").narrows(&query("shop ord")),
            "spaces ignored"
        );
        assert!(
            query("Orders").narrows(&query("ors")),
            "in order, ignoring case"
        );
        assert!(query("abc").narrows(&query("")));
        assert!(!query("or").narrows(&query("ord")), "a character deleted");
        assert!(!query("ord").narrows(&query("do")), "out of order");
        assert!(query("   ").is_empty());
    }

    #[test]
    fn spaces_in_the_query_are_ignored() {
        assert_eq!(
            highlighted("next tab", "Next tab"),
            ["Next", "tab"],
            "the space in the candidate is not highlighted"
        );
    }

    #[test]
    fn highlights_prefer_word_starts() {
        assert_eq!(highlighted("ts", "Toggle sidebar"), ["T", "s"]);
        assert_eq!(highlighted("res", "Focus the results"), ["res"]);
        assert_eq!(highlighted("cw", "Close window"), ["C", "w"]);
        assert_eq!(highlighted("fs", "FocusSidebar"), ["F", "S"]);
    }

    #[test]
    fn ranges_are_byte_ranges() {
        assert_eq!(highlighted("üb", "Über büro"), ["Üb"]);
        assert_eq!(highlighted("ür", "Über büro"), ["Ü", "r"]);
    }

    #[test]
    fn word_starts_and_runs_rank_above_scattered_letters() {
        // Initials beat letters scattered inside words.
        assert!(score("ct", "Close tab") > score("ct", "Select text"));
        // A prefix beats the same letters later on.
        assert!(score("tab", "Tab bar") > score("tab", "Close tab"));
        // A run beats the same letters spread out.
        assert!(score("side", "Toggle sidebar") > score("side", "Show identifiers"));
        // A word start beats a match inside a word.
        assert!(score("res", "Focus results") > score("res", "Press here"));
    }

    proptest! {
        /// Every candidate matches itself, and its own characters are all highlighted.
        #[test]
        fn a_candidate_matches_itself(candidate in "[a-zA-Z ]{1,30}") {
            let m = fuzzy_match(&candidate, &candidate).unwrap();
            let highlighted: String = m
                .ranges()
                .iter()
                .map(|range| &candidate[range.clone()])
                .collect();
            prop_assert_eq!(highlighted, candidate.replace(' ', ""));
        }

        /// Highlights are in order, inside the candidate, on character boundaries, and cover
        /// exactly the query's characters.
        #[test]
        fn highlights_are_well_formed(query in "[a-zé ]{0,6}", candidate in "[a-zA-Zé _-]{0,40}") {
            if let Some(m) = fuzzy_match(&query, &candidate) {
                let mut end = 0;
                let mut text = String::new();
                for range in m.ranges() {
                    prop_assert!(range.start >= end && range.start < range.end);
                    prop_assert!(candidate.is_char_boundary(range.start));
                    prop_assert!(candidate.is_char_boundary(range.end));
                    text.push_str(&candidate[range.clone()]);
                    end = range.end;
                }
                prop_assert!(end <= candidate.len());
                prop_assert_eq!(text.to_lowercase(), query.replace(' ', ""));
            }
        }

        /// The reusable matcher gives exactly what the matcher it replaced gave, for queries and
        /// candidates in any case and script, one matcher reused for every candidate.
        #[test]
        fn the_matcher_matches_as_before(
            query in "[a-zA-Zé İß_. ]{0,6}",
            candidates in prop::collection::vec("[a-zA-Zé İßẞ_.0-9-]{0,30}", 1..8),
        ) {
            let prepared = FuzzyQuery::new(&query);
            let mut matcher = FuzzyMatcher::default();
            for candidate in &candidates {
                let before = reference(&query, candidate);
                prop_assert_eq!(
                    matcher.score(&prepared, candidate),
                    before.as_ref().map(FuzzyMatch::score)
                );
                prop_assert_eq!(matcher.find(&prepared, candidate), before.clone());
                prop_assert_eq!(fuzzy_match(&query, candidate), before);
            }
        }

        /// A query that narrows an earlier one matches nothing the earlier one didn't.
        #[test]
        fn a_narrowing_query_matches_a_subset(
            earlier in "[a-c ]{0,4}",
            later in "[a-cA-C ]{0,6}",
            candidate in "[a-dA-D _]{0,12}",
        ) {
            let (earlier, later) = (FuzzyQuery::new(&earlier), FuzzyQuery::new(&later));
            let mut matcher = FuzzyMatcher::default();
            if later.narrows(&earlier) && matcher.score(&later, &candidate).is_some() {
                prop_assert!(matcher.score(&earlier, &candidate).is_some());
            }
        }

        /// Adding a character to the query never turns a non-match into a match.
        #[test]
        fn longer_queries_match_less(query in "[a-z]{0,5}", extra in "[a-z]", candidate in "[a-z ]{0,20}") {
            let longer = format!("{query}{extra}");
            if fuzzy_match(&query, &candidate).is_none() {
                prop_assert!(fuzzy_match(&longer, &candidate).is_none());
            }
        }
    }
}
