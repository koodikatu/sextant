# ADR 0004: Translatable UI text from day one

- Status: accepted
- Date: 2026-12-08

## Context

Sextant will be open source and may attract contributors who want it in their language.
Retrofitting translation support after hundreds of strings are hardcoded in views is expensive and
error-prone. Only English is planned for v0.1.

Options considered:

- **Project Fluent** (`fluent-bundle`): Mozilla's localization system. It handles plurals,
  gender and grammatical cases in the translation files, so code never builds sentences. Messages
  are plain `.ftl` text files that translators can edit.
- **gettext**: mature tooling, but it needs a system library or a C port, and plural handling is
  weaker.
- **Hardcoded English**: the fastest start, and the most expensive to change later.

## Decision

- All user-visible text comes from Fluent message files in `crates/ui/locales/<lang>/*.ftl`.
  `en-US` is the source language and the fallback.
- UI code refers to messages by ID through one helper in `sextant-ui`. It never contains
  user-facing string literals. Exceptions: the product name (`APP_NAME`), SQL, and data from the
  database. Text built into gpui-kit's components is a further exception, added by
  [ADR 0005](0005-gpui-kit.md).
- A test checks that every message ID used in code exists in `en-US`, and that `en-US` has no
  unused messages.
- Only `en-US` ships until there is a contributor to maintain another language.

## Consequences

- Every new view adds its messages to `en-US` in the same PR.
- The helper and the test land with the first UI feature that shows text other than the app name.
- Adding a language means adding a directory of `.ftl` files, with no code changes.
