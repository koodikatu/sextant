# ADR 0001: Workspace crate layout

- Status: accepted
- Date: 2026-12-08

## Context

Sextant needs a structure where database logic, persistence and UI can be tested independently,
and where the 80% per-crate coverage rule is meaningful. gpui views are hard to unit-test if
business logic lives in `render`.

## Decision

A Cargo workspace with five crates whose dependencies only point downward:

| Crate | Responsibility | May depend on |
|---|---|---|
| `sextant-core` | Domain types. No I/O, no UI. | – |
| `sextant-pg` | PostgreSQL connectivity, introspection, execution | `core` |
| `sextant-store` | Profiles, settings, history on disk; secrets in the OS keychain | `core` |
| `sextant-ui` | gpui views, components, theme, keymap | `core`, `pg`, `store` |
| `sextant` (`crates/app`) | Binary: bootstrap and wiring only | all |

A separate `xtask` crate holds developer tooling and is excluded from coverage.

## Consequences

- `core` can be tested without a database or a display.
- PostgreSQL specifics are contained in `pg`. A second engine would add a sibling crate. A shared
  abstraction is only extracted at that point, not before.
- Adding or reshaping crates requires a new ADR.
