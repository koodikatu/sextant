---
name: new-feature
description: Workflow for building a user-facing Sextant feature end to end, from scope check and UX note to tests and the PR. Use when starting any new feature or user-visible change.
---

# Build a feature

Follow `docs/development-rules.md`. This is the order of work.

1. **Scope.** Check `ROADMAP.md`. If the feature isn't in the current milestone, stop and ask the
   maintainer before writing code.
2. **UX note first.** Write it before coding: what DBeaver (and psql or other clients) do, what is
   painful about it, and what Sextant does instead and why. Cover the keyboard path, and how the
   feature shows up in the command palette. Share it with the maintainer if the design is not
   obvious.
3. **Branch:** `feat/<short-name>` from an up-to-date `main`.
4. **Design the model before the view.** Put state and behavior in a gpui entity or a plain
   struct that can be tested headlessly. `render` only maps state to elements. Database work runs
   off the UI thread and can be cancelled. For views and components, load the `gpui-kit`
   skills if they are installed (see `CONTRIBUTING.md`), and check APIs against the pinned
   gpui-kit source, not from memory.
5. **Tests with the code:**
   - unit tests next to the code
   - UI behavior through `TestAppContext`: actions, keybindings, focus
   - PostgreSQL behavior in a `crates/<crate>/tests/pg_*.rs` integration test against a real
     server
   - snapshot tests for generated SQL
6. **Text:** every user-visible string goes into the `en-US` Fluent catalog (ADR 0004).
7. **Check:** `cargo xtask ci` must pass. Use the `run` skill to launch the app and check it
   starts.
8. **PR:** fill in `.github/pull_request_template.md`, including the UX note, how it was tested,
   and what the maintainer should check by eye. Don't merge it yourself.
