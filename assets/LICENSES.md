# Licenses of bundled assets

Images, icons and fonts that ship inside Sextant, with their source and license
(`docs/development-rules.md` §7). Every license here must be compatible with MIT OR Apache-2.0.

| Asset | Source | License | Notice |
|---|---|---|---|
| Sextant app icon (`icons/sextant.svg`, and the PNGs rendered from it) | Original artwork made for this project | MIT OR Apache-2.0, like the project | The project's `LICENSE-MIT` and `LICENSE-APACHE` |
| Sextant logo (`logo/sextant-logo.svg`, `logo/sextant-logo-dark.svg`, `logo/sextant-mark.svg`) | Original artwork made for this project; the wordmark is IBM Plex Sans Bold (the bundled font below) converted to paths, which the SIL OFL 1.1 allows | MIT OR Apache-2.0, like the project | The project's `LICENSE-MIT` and `LICENSE-APACHE` |
| Icon set (Lucide) | Embedded by the `gpui-kit-assets` crate, pulled in by `gpui-kit` | ISC; icons derived from Feather are MIT | Full text in `about.hbs`, which generates the third-party notices shipped with every release |
| IBM Plex Sans 1.3.6, Regular and Bold (`fonts/ibm-plex-sans/`) | [IBM/plex](https://github.com/IBM/plex), release `@ibm/plex-sans@1.3.6` | SIL OFL 1.1 | `fonts/ibm-plex-sans/OFL.txt`, and in `about.hbs` |
| Lilex 2.630, Regular and Bold (`fonts/lilex/`) | [mishamyrt/Lilex](https://github.com/mishamyrt/Lilex), release `2.630` | SIL OFL 1.1 | `fonts/lilex/OFL.txt`, and in `about.hbs` |

When an asset is added, add a row and keep its license text next to the file (the project's own
license files cover original artwork). The PNG icons are rendered from the SVG:
`magick -background none -density <dpi> icons/sextant.svg -resize <n>x<n> -depth 8 -strip
PNG32:icons/sextant-<n>.png`, with `<dpi>` set to `<n> * 3 / 4` (1024 px: 768).

The fonts are embedded in the binary as the last fallback (`crates/ui/src/fonts.rs`) and used only
when the system has none of the fonts gpui falls back to. The SIL Open Font License 1.1 lets them
be bundled with software under any license; it applies to the font files alone, which are shipped
unmodified, and the license text travels with every package through the third-party notices. The
TTF files are copied unchanged from the upstream releases (`fonts/complete/ttf/` and `ttf/`).
