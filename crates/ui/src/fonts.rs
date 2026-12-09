//! Fonts bundled as the last fallback, so Sextant starts and shows readable text on a system that
//! has none of the fonts gpui falls back to.
//!
//! gpui resolves a family it cannot find through a fixed fallback stack, and panics when no
//! family of that stack is installed. A desktop always has one of them, but a minimal system, a
//! container or a system whose fonts were removed may not. For that case the binary carries two
//! open-licensed fonts (`assets/fonts/`, recorded in `assets/LICENSES.md`): IBM Plex Sans for the
//! interface and Lilex for monospace text. They are the families gpui's stack starts with on
//! Linux (its `.ZedSans` and `.ZedMono`), so once registered every missing family resolves to
//! them.
//!
//! They are registered only when no family of the stack is installed. Registered always, Lilex
//! would become the first fallback for every missing family, and IBM Plex Sans the interface font
//! of every Linux desktop, replacing the fonts users have today. macOS always has Helvetica and
//! Arial, so the check is skipped there: listing its fonts would cost time on the start-up path.

use std::borrow::Cow;
use std::time::Instant;

use gpui_kit::{App, Global, SharedString};

/// A font file embedded in the binary.
#[derive(Debug, Clone, Copy)]
pub struct BundledFont {
    /// The family the font file declares, which is the name it resolves under.
    pub family: &'static str,
    /// The file name under `assets/fonts/`.
    pub file: &'static str,
    /// The font file itself (TrueType).
    pub data: &'static [u8],
}

/// The bundled interface font family.
pub const UI_FAMILY: &str = "IBM Plex Sans";

/// The bundled monospace font family.
pub const MONO_FAMILY: &str = "Lilex";

/// Every bundled font file: a regular and a bold face of each family. Other weights resolve to
/// the nearest of these.
pub const BUNDLED: [BundledFont; 4] = [
    BundledFont {
        family: UI_FAMILY,
        file: "ibm-plex-sans/IBMPlexSans-Regular.ttf",
        data: include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf"),
    },
    BundledFont {
        family: UI_FAMILY,
        file: "ibm-plex-sans/IBMPlexSans-Bold.ttf",
        data: include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Bold.ttf"),
    },
    BundledFont {
        family: MONO_FAMILY,
        file: "lilex/Lilex-Regular.ttf",
        data: include_bytes!("../../../assets/fonts/lilex/Lilex-Regular.ttf"),
    },
    BundledFont {
        family: MONO_FAMILY,
        file: "lilex/Lilex-Bold.ttf",
        data: include_bytes!("../../../assets/fonts/lilex/Lilex-Bold.ttf"),
    },
];

/// The families of gpui's fallback stack, by the names they are installed under, in the order
/// gpui tries them. gpui keeps the stack private, so this copies it from the release gpui-kit
/// 0.13.0 pins (`TextSystem::new` in gpui-pre 0.3.16, with `.ZedMono` and `.ZedSans` mapped to
/// the families they stand for on Linux). Check it again when gpui-kit is upgraded (ADR 0005).
const GPUI_FALLBACK_FAMILIES: [&str; 10] = [
    MONO_FAMILY,
    UI_FAMILY,
    "Helvetica",
    "Segoe UI",
    "Ubuntu",
    "Adwaita Sans",
    "Cantarell",
    "Noto Sans",
    "DejaVu Sans",
    "Arial",
];

/// Marks that the bundled fonts were registered, so the theme names them.
struct BundledFontsInUse;

impl Global for BundledFontsInUse {}

/// Whether gpui needs the bundled fonts to resolve anything: true when none of the `installed`
/// families is one of its fallback stack.
pub fn fallback_needed(installed: &[String]) -> bool {
    !installed
        .iter()
        .any(|family| GPUI_FALLBACK_FAMILIES.contains(&family.as_str()))
}

/// Registers the bundled fonts when the system has none of gpui's fallback families. Call before
/// anything lays out text, which includes initializing gpui-kit: its theme resolves fonts.
pub(crate) fn init(cx: &mut App) {
    if cfg!(target_os = "macos") {
        return;
    }
    let started = Instant::now();
    let installed = cx.text_system().all_font_names();
    let registered = register_if_needed(cx, &installed);
    tracing::debug!(
        families = installed.len(),
        registered,
        elapsed = ?started.elapsed(),
        "checked the installed fonts"
    );
}

/// Registers the bundled fonts when [`fallback_needed`] says so, and returns whether they are in
/// use.
pub(crate) fn register_if_needed(cx: &mut App, installed: &[String]) -> bool {
    if !fallback_needed(installed) {
        return false;
    }
    let fonts = BUNDLED
        .iter()
        .map(|font| Cow::Borrowed(font.data))
        .collect();
    match cx.text_system().add_fonts(fonts) {
        Ok(()) => {
            tracing::warn!(
                "none of gpui's fallback fonts is installed; using the bundled {UI_FAMILY} and \
                 {MONO_FAMILY}"
            );
            cx.set_global(BundledFontsInUse);
            true
        }
        Err(err) => {
            tracing::error!("failed to register the bundled fonts: {err:#}");
            false
        }
    }
}

/// The interface and monospace families the theme should name: the bundled ones when they are in
/// use, `None` to keep gpui-kit's platform defaults.
pub(crate) fn theme_families(cx: &App) -> Option<(SharedString, SharedString)> {
    cx.has_global::<BundledFontsInUse>()
        .then(|| (UI_FAMILY.into(), MONO_FAMILY.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use skrifa::prelude::{FontRef, LocationRef, MetadataProvider as _, Size};
    use skrifa::string::StringId;

    fn names(families: &[&str]) -> Vec<String> {
        families.iter().map(|family| family.to_string()).collect()
    }

    fn parse(font: &BundledFont) -> FontRef<'static> {
        FontRef::new(font.data).unwrap()
    }

    /// The family a font file declares: its typographic family, which the font database matches
    /// against, else its legacy family.
    fn declared_family(face: &FontRef) -> Option<String> {
        let name = |id| {
            face.localized_strings(id)
                .english_or_first()
                .map(|name| name.to_string())
        };
        name(StringId::TYPOGRAPHIC_FAMILY_NAME).or_else(|| name(StringId::FAMILY_NAME))
    }

    #[test]
    fn fallback_is_needed_only_without_any_family_of_gpuis_stack() {
        assert!(fallback_needed(&[]));
        assert!(fallback_needed(&names(&[
            "Liberation Serif",
            "Source Code Pro"
        ])));
        // Matching is exact, as the font database matches families.
        assert!(fallback_needed(&names(&[
            "DejaVu Sans Mono",
            "dejavu sans"
        ])));
        for family in GPUI_FALLBACK_FAMILIES {
            assert!(
                !fallback_needed(&names(&["Liberation Serif", family])),
                "{family}"
            );
        }
    }

    #[test]
    fn bundled_fonts_declare_the_families_gpui_falls_back_to() {
        for font in &BUNDLED {
            let face = parse(font);
            assert_eq!(
                declared_family(&face).as_deref(),
                Some(font.family),
                "{}",
                font.file
            );
            assert!(
                GPUI_FALLBACK_FAMILIES.contains(&font.family),
                "{}",
                font.file
            );
            let metrics = face.metrics(Size::unscaled(), LocationRef::default());
            assert_eq!(
                metrics.is_monospace,
                font.family == MONO_FAMILY,
                "{}",
                font.file
            );
            // Readable text needs at least the Latin letters and digits.
            let charmap = face.charmap();
            for ch in ('a'..='z').chain('A'..='Z').chain('0'..='9') {
                assert!(charmap.map(ch).is_some(), "{} lacks {ch:?}", font.file);
            }
        }
    }

    #[test]
    fn each_family_has_a_regular_and_a_bold_face() {
        for family in [UI_FAMILY, MONO_FAMILY] {
            let mut weights: Vec<f32> = BUNDLED
                .iter()
                .filter(|font| font.family == family)
                .map(|font| parse(font).attributes().weight.value())
                .collect();
            weights.sort_by(f32::total_cmp);
            assert_eq!(weights, [400.0, 700.0], "{family}");
        }
    }

    #[gpui_kit::test]
    fn registers_the_bundled_fonts_when_no_fallback_is_installed(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(register_if_needed(cx, &names(&["Liberation Serif"])));
            assert_eq!(
                theme_families(cx),
                Some((UI_FAMILY.into(), MONO_FAMILY.into()))
            );
        });
    }

    #[gpui_kit::test]
    fn keeps_the_system_fonts_when_a_fallback_is_installed(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(!register_if_needed(
                cx,
                &names(&["Cantarell", "Liberation Serif"])
            ));
            assert_eq!(theme_families(cx), None);
        });
    }
}
