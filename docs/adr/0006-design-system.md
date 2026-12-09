# ADR 0006: A design system built on derived theme tokens

- Status: accepted
- Date: 2026-12-08

## Context

The rules ask for light and dark themes that follow the system, environment tags shown in color,
transaction state that is always visible, and a UI that stays calm and readable (rules §2). Until
now the window painted two hardcoded colors, and nothing said where a new view should take its
colors, spacing or sizes from. Without a shared source, each view would pick its own values, the
two themes would drift apart, and contrast would be checked by eye or not at all.

gpui-kit (ADR 0005) gives us themable components, but its theme only covers its own components.
It has no place for what is specific to a database client: environments, transaction state, SQL
syntax and the results grid.

## Decision

Sextant has one design system, implemented in `crates/ui/src/theme/`.

- **A theme is a small palette.** A `Palette` holds a background, a foreground and eight hues.
  There are two: Night (dark) and Day (light).
- **Every other color is derived.** `Tokens::derive` turns a palette into the full set of tokens
  with fixed mixing amounts: three surface levels (chrome, canvas, pane) plus popovers and raised
  fills, three text strengths, borders, translucent overlays for hover and selection, and soft
  tints for status. A new theme is therefore a new palette, not a new list of fifty colors.
- **Tokens are named by role, not by appearance:** `surface_pane`, `text_muted`, `border_focus`,
  `status_danger`, `env_prod`, `txn_dirty`, `syntax_keyword`, `grid_null`. Views read them with
  `cx.tokens()`. Spacing, radii and fixed sizes are constants in `theme::scale`.
- **gpui-kit is themed from the same tokens.** At startup both themes are installed as gpui-kit's
  light and dark theme configurations, so its components and our own views always agree.
- **The theme follows the system.** Each window applies the theme matching its appearance and
  switches when the system does. The user can override this with a preference (follow the
  system, always light, always dark), chosen from the command palette. The preference type lives
  in `sextant-core` so the settings store can save it; the UI applies it, and on macOS also
  forces the native window frame to match.
- **Contrast is tested.** Tests check, for both themes, that text reaches WCAG 2 AA (4.5:1) on
  every ground its token may be used on, including hovered, selected and tinted grounds, and
  that control outlines and the focus color reach 3:1 on every surface.
- **Raw colors are rejected.** Clippy's `disallowed-methods` refuses gpui's color constructors
  (`rgb`, `rgba`, `hsla` and the named colors) everywhere. The theme module does not need them:
  it builds colors through its own `Color` type.
- **Meaning never rests on color alone.** Status, environment and transaction state always come
  with a word or an icon. The success hue is a bluish green so that it stays apart from the
  error red for people with red-green color blindness. A test checks that the environment colors
  stay apart from each other in both themes, for typical vision and for simulated protanopia,
  deuteranopia and tritanopia.

## Consequences

- Views cannot introduce one-off colors. A view that needs a color the tokens lack adds a token,
  with its contrast test, in the same PR.
- Changing the look of the whole app is a palette or recipe change in one module, and the tests
  say at once whether it is still readable.
- gpui-kit colors we do not set keep gpui-kit's defaults for the mode. They are mapped as the
  components that use them are adopted.
- User-defined themes are possible later by loading a palette from a file. v0.1 ships only Night
  and Day.
- Fonts are not decided here. The app uses gpui-kit's default interface and monospace fonts at
  13px until fonts are bundled, which needs their licenses recorded in `assets/LICENSES.md`.
- The mapping of the syntax tokens onto the editor's highlighter comes with the SQL editor.
