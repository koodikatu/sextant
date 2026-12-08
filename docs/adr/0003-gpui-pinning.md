# ADR 0003: How gpui is pinned

- Status: superseded by [ADR 0005](0005-gpui-kit.md)
- Date: 2026-12-08

## Context

gpui is developed inside the Zed monorepo, and its API changes often. A floating version would
break builds without any change on our side.

## Decision

- Depend on the crates.io release with an exact requirement (`gpui = "=0.2.2"`), declared once in
  `[workspace.dependencies]`.
- Upgrading gpui happens in its own PR, never mixed with feature work.
- Tests use gpui's `test-support` feature (headless `TestAppContext`), enabled only in
  `dev-dependencies`.
- When gpui's dependency tree breaks against current crates.io releases, we patch the smallest
  possible piece in `third_party/` (see its README) rather than pinning large parts of the
  dependency graph.

## Consequences

- Builds are reproducible. Upgrades are deliberate and reviewed.
- We may lag behind Zed's main branch. If a needed fix exists only upstream, switching to a pinned
  git revision requires amending this ADR.
