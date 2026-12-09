# ADR 0017: The keyboard shortcuts view edits the keymap file in place

- Status: accepted
- Date: 2026-12-09

## Context

Every command's shortcut can be rebound in `keymap.toml` (#8). The keyboard shortcuts view (#45)
changes the same shortcuts from the app. The file has to stay the source of truth: a change made
in a text editor must still apply without a restart, and saving from the app must not destroy
what the user wrote there, including their comments. The settings file (ADR 0014) is regenerated
from its typed model on every save, which works because the app owns its layout; a keymap file is
mostly written by hand.

## Decision

- **One entry changes per save, and only its text.** `sextant_store::keymap::edit` takes the
  file's text, an action and a change (set its key combinations, or reset it by removing its
  entry), and returns the new text. An existing entry is changed by replacing the text of its
  value, or by removing the lines of the entry, using the positions `toml_edit` reports. Every
  other byte stays as it was: comments, blank lines, the order of entries, keys and values the
  app doesn't understand. A new entry, or an entry in an inline table, is written through
  `toml_edit`'s document model, which keeps comments too. The result is parsed again and must hold
  exactly the expected bindings before the in-place edit is used.
- **Read, change, write, on a background executor.** The UI reads the file again right before a
  change, so a hand edit made since the last poll is kept, then writes it atomically
  (`fs::write_atomic`). Changes are written one after another in the order they were made, and a
  poll of the file that raced a write is ignored, as for the settings file. A missing file is
  created from the commented template that "Open keymap file" writes.
- **A file the app can't understand is never overwritten.** If it isn't valid TOML, or
  `bindings` isn't a table, the change is refused and the error is shown; the user fixes the file
  first.
- **The view checks a change with the keymap file's own rules.** Conflicts and invalid keys are
  found by merging the proposed keymap with `keymap::resolve` and comparing its problems with
  those in effect, so the view and the file's warnings never disagree.
- **Recorded keys are written portably.** The platform's main modifier is written as
  `secondary`, so a keymap file can move between macOS and Linux. Recording the defaults again
  resets the entry instead of pinning them.

## Consequences

- `sextant-store` depends on `toml_edit` (already in the dependency tree through other crates).
- The app and a text editor can both change the file; the app never rewrites what it didn't
  change. A removed entry's own line goes, comments above it stay.
- New entries are appended to `[bindings]` rather than placed next to their commented-out
  template line.
