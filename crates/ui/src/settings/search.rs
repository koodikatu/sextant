//! Finding settings by what the user types: every typed word must start a word of the setting's
//! name, description, keywords or key in the file.
//!
//! "font" finds "Editor font size"; "res he" finds "Results panel height"; "fetch_size" finds
//! `results.fetch_size`. Case and punctuation don't matter.

/// Whether `query` finds a setting described by `texts`: each word of the query starts some word
/// of the texts. An empty query finds everything.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let haystack: Vec<String> = texts.iter().flat_map(|text| words(text)).collect();
    words(query).all(|wanted| haystack.iter().any(|word| word.starts_with(&wanted)))
}

/// The words of `text`, lowercase: runs of letters and digits.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const FONT: &[&str] = &[
        "Editor font size",
        "The size of text in SQL editors, in pixels.",
        "text zoom typeface",
        "editor.font_size",
    ];

    #[test]
    fn finds_by_any_word_of_the_name_or_description() {
        for query in ["font", "Editor", "SIZE", "pixels", "sql", "zoom", "editors"] {
            assert!(matches(query, FONT), "{query}");
        }
    }

    #[test]
    fn words_match_by_their_start() {
        assert!(matches("fo", FONT));
        assert!(matches("pix", FONT));
        assert!(!matches("ont", FONT), "the middle of a word doesn't match");
        assert!(!matches("fonts", FONT));
    }

    #[test]
    fn every_word_of_the_query_must_match() {
        assert!(matches("editor size", FONT));
        assert!(matches("  size   ed ", FONT));
        assert!(!matches("editor theme", FONT));
    }

    #[test]
    fn punctuation_and_the_file_key_are_ignored_as_separators() {
        assert!(matches("font_size", FONT));
        assert!(matches("editor.font", FONT));
        assert!(matches("text,", FONT));
    }

    #[test]
    fn an_empty_query_finds_everything() {
        assert!(matches("", FONT));
        assert!(matches("  ", FONT));
        assert!(matches("", &[]));
        assert!(!matches("a", &[]));
    }

    #[test]
    fn matching_ignores_case_beyond_ascii() {
        assert!(matches("ÉDI", &["édition"]));
    }

    proptest! {
        /// Any word taken from the texts, in any case, finds them.
        #[test]
        fn every_word_of_the_texts_finds_them(
            texts in proptest::collection::vec("[A-Za-z0-9 ,._-]{0,30}", 1..4),
            pick in any::<proptest::sample::Index>(),
            upper in any::<bool>(),
        ) {
            let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
            let all: Vec<String> = refs.iter().flat_map(|text| words(text)).collect();
            prop_assume!(!all.is_empty());
            let word = pick.get(&all);
            let query = if upper { word.to_uppercase() } else { word.clone() };
            prop_assert!(matches(&query, &refs));
        }
    }
}
