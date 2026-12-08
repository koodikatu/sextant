# ADR 0005: Build the UI on gpui-kit

- Status: accepted
- Date: 2026-12-08
- Supersedes: [ADR 0003](0003-gpui-pinning.md)

## Context

The v0.1 roadmap needs a results grid that stays smooth with 1M+ rows, a SQL editor with syntax
highlighting and completion, a schema tree, a command palette and the usual controls. Plain gpui
provides none of these: it is a rendering and layout framework. Building them ourselves would
take most of the effort of v0.1 and is not what makes Sextant different.

[gpui-kit](https://gpui-kit.com) is a component framework for gpui (Apache-2.0). It has two
layers: `gpui-base`, unstyled behavior, and `gpui-component`, a complete styled and themable
component set that includes a virtualized data table, a code editor and a tree. It depends on a
newer gpui than the `gpui 0.2.2` release we pinned in ADR 0003, published as `gpui-pre`, and it
re-exports that gpui, so an application depends on `gpui-kit` alone.

Options considered:

- **Plain gpui, own components.** Full control, no new dependency. Too much work for v0.1.
- **`gpui-base` only.** Reuse the behavior and style every control ourselves. Worth it for a
  product whose UI is the product; not for a database client.
- **gpui-kit with its styled layer.** Reuse behavior and visuals, and make it ours through the
  theme and our own layout.

A spike measured gpui-kit 0.13.0 against the performance budgets, in a release build on Linux
(Wayland, 60 Hz), with a table of 1,000,000 rows and 12 columns and a 5,000-line SQL script:

| Measurement | Result | Budget |
|---|---|---|
| Table: layout and paint of a frame after jumping to a distant row | median 3.3 ms, max 10.5 ms | 16 ms |
| Editor: layout and paint of a frame after typing a character | median 4.4 ms, max 7.9 ms | 16 ms |
| Process start to first frame | about 0.3 s | 1 s |

Presented frames followed the display's refresh rate, with occasional dropped frames. The layout
and paint times do not include GPU presentation, and macOS was not measured.

## Decision

- The UI is built on gpui-kit, including its styled `component` layer. Sextant's look comes from
  our own theme and layout on top of it, not from restyling every control.
- `gpui-kit` is the only gpui dependency. It is declared once in `[workspace.dependencies]` with
  an exact requirement (`gpui-kit = "=0.13.0"`), which also fixes the gpui release. Code imports
  gpui through it (`use gpui_kit::*`).
- Upgrading gpui-kit happens in its own PR, never mixed with feature work. The same PR updates
  the pinned commit of the agent skills in `.claude/settings.json`.
- Tests use the `test-support` feature (headless `TestAppContext`), enabled only in
  `dev-dependencies`.
- The Rust toolchain moves to 1.100.1, because gpui-kit 0.13.0 does not compile on 1.94.
- Text built into gpui-kit's components (for example the labels of its dialogs and menus) comes
  from gpui-kit's own catalog, not from Fluent. This is an exception to ADR 0004. All text Sextant
  itself shows still comes from Fluent, and only English ships.
- When gpui-kit or its dependency tree needs a fix that has not been released, we patch the
  smallest possible piece in `third_party/`.

## Consequences

- The results grid, the SQL editor and the schema tree start from existing, measured components.
- We follow gpui-kit's pace: it has released a minor version about once a week. Each upgrade is a
  deliberate, reviewed PR, and may need code changes.
- The dependency tree grows from 728 to 860 packages. Two more permissive licenses are allowed:
  0BSD and BSL-1.0.
- gpui-kit bundles the Lucide icon set (ISC). Its notice is recorded in `assets/LICENSES.md` and
  shipped with the third-party notices.
- The vendored `xattr` patch from ADR 0003 is no longer needed and is removed.
- The performance budgets must be measured again with the real grid and editor, and on macOS.
  The spike used synthetic data.
- If gpui-kit stops being maintained, `gpui-base` and `gpui-component` are Apache-2.0 and can be
  vendored. Moving back to plain gpui would mean replacing every component we use.
