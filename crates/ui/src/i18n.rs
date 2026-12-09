//! Translatable UI text (ADR 0004).
//!
//! Every piece of text Sextant shows comes from the Fluent message catalog in
//! `crates/ui/locales/<locale>/*.ftl`, which is embedded in the binary. Views look messages up
//! by ID with the [`t!`](crate::t) macro:
//!
//! ```text
//! let title = t!(cx, "main-window-title", app = APP_NAME);
//! ```
//!
//! [`init`] picks the locale from the system's preferred languages, falling back to `en-US`, the
//! source language. A message missing from the selected locale falls back to `en-US`; a message
//! missing everywhere is a bug: it shows a visible placeholder in debug builds, the bare ID in
//! release builds, and logs a warning once.

use std::cell::RefCell;
use std::collections::HashSet;

use fluent_bundle::{FluentBundle, FluentResource};
use fluent_langneg::{NegotiationStrategy, negotiate_languages};
use gpui_kit::{App, Global, SharedString};
use unic_langid::LanguageIdentifier;

#[doc(hidden)]
pub use fluent_bundle::FluentArgs;

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/locales.rs"));
}

/// The source language: every message is defined here first, and every other locale falls back
/// to it.
pub const SOURCE_LOCALE: &str = "en-US";

/// The embedded `.ftl` files of each locale: `(locale, [(file name, FTL source)])`.
type Sources<'a> = &'a [(&'a str, &'a [(&'a str, &'a str)])];

/// Looks up a translated message by ID, with optional named arguments.
///
/// The ID must be a string literal, so the catalog consistency test can find every message the
/// code uses. Arguments are `name = value` pairs; the value can be anything Fluent accepts
/// (strings, numbers).
///
/// ```text
/// t!(cx, "main-window-title", app = APP_NAME)
/// ```
///
/// Returns a `SharedString`. `cx` is anything that dereferences to `&App`, such as a view's
/// `Context`.
#[macro_export]
macro_rules! t {
    ($cx:expr, $id:literal $(,)?) => {
        $crate::i18n::text($cx, $id, None)
    };
    ($cx:expr, $id:literal, $($name:ident = $value:expr),+ $(,)?) => {{
        let mut args = $crate::i18n::FluentArgs::new();
        $( args.set(stringify!($name), $value); )+
        $crate::i18n::text($cx, $id, Some(&args))
    }};
}

/// Installs the message catalog for the system's preferred locales. Called by [`crate::init`].
pub fn init(cx: &mut App) {
    cx.set_global(Catalog::for_system_locale());
}

/// Formats message `id` from the installed catalog. Use the [`t!`](crate::t) macro instead of
/// calling this directly.
#[doc(hidden)]
pub fn text(cx: &App, id: &str, args: Option<&FluentArgs>) -> SharedString {
    match cx.try_global::<Catalog>() {
        Some(catalog) => catalog.format(id, args).into(),
        None => {
            tracing::warn!(message_id = id, "message catalog not initialized");
            missing_text(id, cfg!(debug_assertions)).into()
        }
    }
}

/// The text shown for a message that exists in no locale: an obvious placeholder in debug builds,
/// so it is caught during development, and the bare ID in release builds.
fn missing_text(id: &str, debug: bool) -> String {
    if debug {
        format!("⟦missing message: {id}⟧")
    } else {
        id.to_owned()
    }
}

/// The message catalog: one Fluent bundle per locale, in fallback order.
pub struct Catalog {
    /// The negotiated locales, most preferred first; the source locale is always last.
    bundles: Vec<FluentBundle<FluentResource>>,
    /// Message IDs already reported as missing or broken, so each is logged once.
    warned: RefCell<HashSet<String>>,
}

impl Global for Catalog {}

impl Catalog {
    /// The embedded catalog, for the system's preferred locales.
    pub fn for_system_locale() -> Self {
        Self::for_locales(&parse_locales(sys_locale::get_locales()))
    }

    /// The embedded catalog, for the given preferred locales (most preferred first).
    pub fn for_locales(requested: &[LanguageIdentifier]) -> Self {
        Self::from_sources(embedded::LOCALES, requested)
    }

    fn from_sources(sources: Sources<'_>, requested: &[LanguageIdentifier]) -> Self {
        let available: Vec<LanguageIdentifier> = sources
            .iter()
            .filter_map(|(name, _)| match name.parse() {
                Ok(locale) => Some(locale),
                Err(err) => {
                    tracing::warn!(locale = name, %err, "ignoring invalid locale directory");
                    None
                }
            })
            .collect();
        let source: LanguageIdentifier = SOURCE_LOCALE.parse().unwrap_or_default();
        let default = available.iter().find(|locale| **locale == source);
        let chosen = negotiate_languages(
            requested,
            &available,
            default,
            NegotiationStrategy::Filtering,
        );
        let bundles = chosen
            .into_iter()
            .map(|locale| {
                let files = sources
                    .iter()
                    .find(|(name, _)| {
                        name.parse::<LanguageIdentifier>().ok().as_ref() == Some(locale)
                    })
                    .map_or(&[][..], |(_, files)| *files);
                bundle(locale, files)
            })
            .collect();
        Self {
            bundles,
            warned: RefCell::default(),
        }
    }

    /// The locales messages are taken from, in fallback order.
    pub fn locales(&self) -> impl Iterator<Item = &LanguageIdentifier> {
        self.bundles.iter().filter_map(|b| b.locales.first())
    }

    /// Formats message `id` with `args`, from the first locale that defines it.
    pub fn format(&self, id: &str, args: Option<&FluentArgs>) -> String {
        for bundle in &self.bundles {
            if let Some(pattern) = bundle.get_message(id).and_then(|m| m.value()) {
                let mut errors = Vec::new();
                let text = bundle.format_pattern(pattern, args, &mut errors);
                if !errors.is_empty() && self.first_warning(id) {
                    // The errors name variables and messages, never argument values.
                    tracing::warn!(message_id = id, ?errors, "message formatted with errors");
                }
                return text.into_owned();
            }
        }
        if self.first_warning(id) {
            tracing::warn!(message_id = id, "missing message");
        }
        missing_text(id, cfg!(debug_assertions))
    }

    /// Records a warning about `id`; true the first time only.
    fn first_warning(&self, id: &str) -> bool {
        self.warned.borrow_mut().insert(id.to_owned())
    }
}

/// A bundle for `locale` with the given `.ftl` files. Broken files are logged and loaded as far
/// as they parse; the catalog test keeps the embedded ones clean.
fn bundle(locale: &LanguageIdentifier, files: &[(&str, &str)]) -> FluentBundle<FluentResource> {
    let mut bundle = FluentBundle::new(vec![locale.clone()]);
    // Unicode isolation marks around arguments only matter for right-to-left languages, none of
    // which ships yet, and gpui would render them as visible glyphs in some fonts.
    bundle.set_use_isolating(false);
    for (file, source) in files {
        let resource =
            FluentResource::try_new((*source).to_owned()).unwrap_or_else(|(resource, errors)| {
                tracing::warn!(%locale, file, ?errors, "syntax errors in message file");
                resource
            });
        if let Err(errors) = bundle.add_resource(resource) {
            tracing::warn!(%locale, file, ?errors, "conflicting messages in message file");
        }
    }
    bundle
}

/// Parses BCP 47 locale names, skipping those that aren't valid (such as `C` or `POSIX`).
fn parse_locales(names: impl IntoIterator<Item = String>) -> Vec<LanguageIdentifier> {
    names
        .into_iter()
        .filter_map(|name| name.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::{Path, PathBuf};

    use fluent_syntax::ast::Entry;
    use gpui_kit::TestAppContext;

    use super::*;

    fn locales(names: &[&str]) -> Vec<LanguageIdentifier> {
        names.iter().map(|name| name.parse().unwrap()).collect()
    }

    fn names(catalog: &Catalog) -> Vec<String> {
        catalog.locales().map(ToString::to_string).collect()
    }

    const TEST_SOURCES: Sources<'static> = &[
        (
            "de",
            &[(
                "main.ftl",
                "greeting = Hallo, { $name }!\nonly-de = Nur Deutsch\n",
            )],
        ),
        (
            "en-US",
            &[
                (
                    "a.ftl",
                    "greeting = Hello, { $name }!\nplain = Plain text\n",
                ),
                (
                    "b.ftl",
                    "items = { $count ->\n    [one] One item\n   *[other] { $count } items\n}\n",
                ),
            ],
        ),
        ("not a locale", &[("x.ftl", "plain = ignored\n")]),
    ];

    fn test_catalog(requested: &[&str]) -> Catalog {
        Catalog::from_sources(TEST_SOURCES, &locales(requested))
    }

    // Locale selection

    #[test]
    fn the_system_locale_is_preferred_and_falls_back_to_en_us() {
        assert_eq!(names(&test_catalog(&["de-AT"])), ["de", "en-US"]);
        assert_eq!(names(&test_catalog(&["fr-FR", "de"])), ["de", "en-US"]);
    }

    #[test]
    fn an_unavailable_locale_uses_en_us() {
        assert_eq!(names(&test_catalog(&["fr-FR"])), ["en-US"]);
        assert_eq!(names(&test_catalog(&[])), ["en-US"]);
        assert_eq!(names(&test_catalog(&["en-GB"])), ["en-US"]);
    }

    #[test]
    fn invalid_system_locale_names_are_skipped() {
        let parsed = parse_locales(["C".to_owned(), "de-AT".to_owned(), String::new()]);
        assert_eq!(parsed, locales(&["de-AT"]));
    }

    #[test]
    fn only_en_us_ships_and_any_system_locale_resolves_to_it() {
        for requested in [&["en-US"][..], &["de-DE", "fr"], &[]] {
            let catalog = Catalog::for_locales(&locales(requested));
            assert_eq!(names(&catalog), ["en-US"]);
        }
        assert_eq!(names(&Catalog::for_system_locale()), ["en-US"]);
    }

    // Lookup and arguments

    #[test]
    fn looks_up_a_message_without_arguments() {
        assert_eq!(test_catalog(&["en-US"]).format("plain", None), "Plain text");
    }

    #[test]
    fn formats_arguments_without_isolation_marks() {
        let mut args = FluentArgs::new();
        args.set("name", "Ada");
        let catalog = test_catalog(&["en-US"]);
        assert_eq!(catalog.format("greeting", Some(&args)), "Hello, Ada!");
        let catalog = test_catalog(&["de"]);
        assert_eq!(catalog.format("greeting", Some(&args)), "Hallo, Ada!");
    }

    #[test]
    fn selects_plural_forms_from_numbers() {
        let catalog = test_catalog(&["en-US"]);
        let count = |n: i64| {
            let mut args = FluentArgs::new();
            args.set("count", n);
            catalog.format("items", Some(&args))
        };
        assert_eq!(count(1), "One item");
        assert_eq!(count(3), "3 items");
    }

    #[test]
    fn a_message_missing_from_the_locale_falls_back_to_en_us() {
        let catalog = test_catalog(&["de"]);
        assert_eq!(catalog.format("plain", None), "Plain text");
        assert_eq!(catalog.format("only-de", None), "Nur Deutsch");
    }

    #[test]
    fn a_missing_argument_stays_visible_in_the_text() {
        let catalog = test_catalog(&["en-US"]);
        assert_eq!(catalog.format("greeting", None), "Hello, {$name}!");
        assert!(!catalog.first_warning("greeting"), "the error was logged");
    }

    // Fallback for missing messages

    #[test]
    fn a_missing_message_shows_a_visible_fallback() {
        let catalog = test_catalog(&["en-US"]);
        let text = catalog.format("no-such-message", None);
        assert_eq!(
            text,
            missing_text("no-such-message", cfg!(debug_assertions))
        );
        assert_eq!(
            missing_text("no-such-message", true),
            "⟦missing message: no-such-message⟧"
        );
        assert_eq!(missing_text("no-such-message", false), "no-such-message");
    }

    #[test]
    fn a_missing_message_is_logged_once() {
        let catalog = test_catalog(&["en-US"]);
        assert!(catalog.first_warning("other-message"));
        assert!(!catalog.first_warning("other-message"));
        catalog.format("no-such-message", None);
        assert!(!catalog.first_warning("no-such-message"), "already warned");
    }

    #[test]
    fn broken_files_load_as_far_as_they_parse() {
        let sources: Sources<'_> = &[(
            "en-US",
            &[
                (
                    "a.ftl",
                    "good = Good\nbroken without a value\nafter = After\n",
                ),
                ("b.ftl", "good = Duplicate\n"),
            ],
        )];
        let catalog = Catalog::from_sources(sources, &[]);
        assert_eq!(catalog.format("good", None), "Good");
        assert_eq!(catalog.format("after", None), "After");
    }

    // The helper and the installed catalog

    #[gpui_kit::test]
    fn the_helper_formats_from_the_installed_catalog(cx: &mut TestAppContext) {
        cx.update(init);
        let title = cx.update(|cx| crate::t!(cx, "main-window-title", app = "Sextant"));
        assert_eq!(title.as_ref(), "Sextant");
    }

    #[gpui_kit::test]
    fn the_helper_without_a_catalog_shows_the_fallback(cx: &mut TestAppContext) {
        let text = cx.update(|cx| text(cx, "main-window-title", None));
        assert_eq!(
            text.as_ref(),
            missing_text("main-window-title", cfg!(debug_assertions))
        );
    }

    // Catalog consistency: every message the code uses exists, and every message is used.

    /// The message IDs defined in one locale's embedded files, with any syntax errors.
    fn defined_ids(locale: &str) -> BTreeSet<String> {
        let (_, files) = embedded::LOCALES
            .iter()
            .find(|(name, _)| *name == locale)
            .unwrap_or_else(|| panic!("locale {locale} is not embedded"));
        let mut ids = BTreeSet::new();
        for (file, source) in *files {
            let resource = fluent_syntax::parser::parse(*source)
                .unwrap_or_else(|(_, errors)| panic!("{locale}/{file}: {errors:?}"));
            for entry in resource.body {
                if let Entry::Message(message) = entry {
                    let id = message.id.name.to_owned();
                    assert!(
                        ids.insert(id.clone()),
                        "{locale}/{file}: {id} defined twice"
                    );
                }
            }
        }
        ids
    }

    /// The message IDs passed to `macro_name!(cx, "id", ...)` in Rust `source`. Comment lines are
    /// skipped. Calls whose ID can't be read are returned as errors.
    fn used_ids(source: &str, macro_name: &str) -> (Vec<String>, Vec<String>) {
        let code: String = source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let call = format!("{macro_name}!(");
        let (mut ids, mut errors) = (Vec::new(), Vec::new());
        for (start, _) in code.match_indices(&call) {
            let preceded_by_ident = code[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
            if preceded_by_ident {
                continue;
            }
            let rest = &code[start + call.len()..];
            match message_id_argument(rest) {
                Some(id) => ids.push(id.to_owned()),
                None => errors.push(rest.lines().next().unwrap_or_default().to_owned()),
            }
        }
        (ids, errors)
    }

    /// The string literal after the first top-level comma of a macro's arguments.
    fn message_id_argument(args: &str) -> Option<&str> {
        let mut depth = 0usize;
        for (i, c) in args.char_indices() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' if depth == 0 => return None,
                ')' | ']' | '}' => depth -= 1,
                '"' => return None,
                ',' if depth == 0 => {
                    let literal = args[i + 1..].trim_start().strip_prefix('"')?;
                    return literal.find('"').map(|end| &literal[..end]);
                }
                _ => {}
            }
        }
        None
    }

    fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, files);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }

    /// Every message ID used in the workspace's crates.
    fn ids_used_in_code() -> BTreeSet<String> {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files = Vec::new();
        for krate in fs::read_dir(&crates).unwrap() {
            let src = krate.unwrap().path().join("src");
            if src.is_dir() {
                rust_files(&src, &mut files);
            }
        }
        assert!(!files.is_empty(), "no sources found under {crates:?}");
        let mut used = BTreeSet::new();
        for file in files {
            let (ids, errors) = used_ids(&fs::read_to_string(&file).unwrap(), "t");
            assert!(
                errors.is_empty(),
                "{}: t! calls without a literal message ID: {errors:?}",
                file.display()
            );
            used.extend(ids);
        }
        used
    }

    #[test]
    fn every_message_used_in_code_exists_and_every_message_is_used() {
        let defined = defined_ids(SOURCE_LOCALE);
        let used = ids_used_in_code();
        let missing: Vec<_> = used.difference(&defined).collect();
        let unused: Vec<_> = defined.difference(&used).collect();
        assert!(
            missing.is_empty(),
            "used in code but not defined in {SOURCE_LOCALE}: {missing:?}"
        );
        assert!(
            unused.is_empty(),
            "defined in {SOURCE_LOCALE} but never used: {unused:?}"
        );
    }

    #[test]
    fn every_locale_is_valid_and_defines_only_source_messages() {
        let source = defined_ids(SOURCE_LOCALE);
        for (locale, _) in embedded::LOCALES {
            locale
                .parse::<LanguageIdentifier>()
                .unwrap_or_else(|err| panic!("locale directory {locale}: {err}"));
            let extra: Vec<_> = defined_ids(locale).difference(&source).cloned().collect();
            assert!(
                extra.is_empty(),
                "{locale} defines unknown messages: {extra:?}"
            );
        }
    }

    #[test]
    fn the_scanner_finds_literal_ids_and_rejects_others() {
        let source = r#"
            let a = msg!(cx, "first-message");
            let b = crate::msg!(
                cx,
                "second-message",
                count = items.len(),
            );
            // msg!(cx, "commented-out")
            let c = remsg!(cx, "other-macro");
            let d = msg!(f(cx, y), "nested-commas");
            let e = msg!(cx, id);
            let f = msg!(cx);
        "#;
        let (ids, errors) = used_ids(source, "msg");
        assert_eq!(ids, ["first-message", "second-message", "nested-commas"]);
        assert_eq!(errors, ["cx, id);", "cx);"]);
    }

    #[test]
    fn the_scanner_detects_missing_and_unused_messages() {
        let defined: BTreeSet<String> = ["a", "b"].map(String::from).into();
        let (ids, _) = used_ids(r#"msg!(cx, "a"); msg!(cx, "c");"#, "msg");
        let used: BTreeSet<String> = ids.into_iter().collect();
        assert_eq!(used.difference(&defined).collect::<Vec<_>>(), ["c"]);
        assert_eq!(defined.difference(&used).collect::<Vec<_>>(), ["b"]);
    }
}
