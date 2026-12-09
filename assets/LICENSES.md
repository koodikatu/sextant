# Licenses of bundled assets

Images, icons and fonts that ship inside Sextant, with their source and license
(`docs/development-rules.md` §7). Every license here must be compatible with MIT OR Apache-2.0.

| Asset | Source | License | Notice |
|---|---|---|---|
| Sextant app icon (`icons/sextant.svg`, and the PNGs rendered from it) | Original artwork made for this project | MIT OR Apache-2.0, like the project | The project's `LICENSE-MIT` and `LICENSE-APACHE` |
| Icon set (Lucide) | Embedded by the `gpui-kit-assets` crate, pulled in by `gpui-kit` | ISC; icons derived from Feather are MIT | Full text in `about.hbs`, which generates the third-party notices shipped with every release |

When an asset is added, add a row and keep its license text next to the file (the project's own
license files cover original artwork). The PNG icons are rendered from the SVG:
`magick -background none -density <dpi> icons/sextant.svg -resize <n>x<n> -depth 8 -strip
PNG32:icons/sextant-<n>.png`, with `<dpi>` set to `<n> * 3 / 4` (1024 px: 768).
