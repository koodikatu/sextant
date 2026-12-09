# ADR 0014: Settings in a versioned TOML file that the app never overwrites when in doubt

- Status: accepted
- Date: 2026-12-09

## Context

Sextant needs persistent user settings (theme, editor font size, result fetch size, confirmation
of destructive statements, panel sizes) and one searchable view to change them (rules §2:
"Settings are searchable"). The same settings should be readable and editable by hand, and an
edit by hand should never be lost to the app saving its own changes. The storage format has to
be versioned so later releases can change it with a tested migration (rules §9).

DBeaver keeps preferences in many Eclipse `.prefs` files, one per plugin, and edits them in a
dialog with a tree of pages; you have to know where a setting lives.

## Decision

- **One TOML file**, `settings.toml`, in the configuration directory next to `connections.toml`
  and `keymap.toml`, with a top-level `version` and one table per area (`[appearance]`,
  `[editor]`, `[results]`, `[safety]`, `[layout]`).
- **The typed model lives in `sextant-store`** (`settings::Settings`), with each setting's
  default, range and key in the file. Every setting has a concrete default there; the UI's
  initial panel sizes in `theme::scale` are derived from those defaults, so a reset setting and
  a reset panel agree.
- **Only changed settings are written as values.** Settings at their default are written as
  comments that show the default, so the file lists everything and a reset setting follows a
  later change of its default. Comments (a header and each setting's name and description) come
  from the message catalog, so the file is in the user's language.
- **The store decides, the UI does the I/O.** `SettingsDocument` holds the settings in effect and
  says what to write, without doing I/O. The UI reads and writes the file on background
  executors, one write after another, and reads it again every second so a change saved in a
  text editor applies without a restart (the same polling as the keymap file).
- **A file with any problem is never overwritten.** A file that can't be read, isn't valid TOML,
  has no or an unknown `version`, or was written by a newer build gives the defaults; an unknown
  key or an invalid value resets only that setting. Each problem is shown as a warning and at the
  top of the settings view. While a problem remains, changes made in the app apply until it quits
  but are not saved; once the file is fixed, it is read again and saving resumes. A failed write
  keeps the change for the session, is reported, and doesn't stop the next write.
- **Migrations are a list of functions**, one per format version, each turning the TOML table
  of version `n` into version `n + 1`. The current version is the length of the list plus one.
  An older file is upgraded on read and, if nothing else is wrong with it, saved in the current
  format. Version 1 is the first format, so the list is empty; the mechanism is tested with a
  made-up two-step history.
- **The theme setting is the palette's theme preference** (`sextant_core::theme::ThemePreference`,
  from #54), not a second type. A changed setting sets the preference with
  `theme::set_preference`; a theme command from the palette is saved in the setting through
  `theme::observe_preference`. The palette and the settings never disagree.
- **The settings view is a tab**, opened from the command palette ("Open settings",
  `secondary-,`): a search field over a flat list of every setting, no pages. Search matches each
  typed word against the start of a word in a setting's name, description, translatable keywords
  and key in the file.

## Consequences

- Settings files can be read, diffed and edited by hand, and a hand edit applies within a second.
- A mistake in the file is reported, not silently dropped, and doesn't destroy what the user
  wrote; the cost is that changes made in the app aren't saved until the file is fixed.
- Adding a setting means a new `SettingKey`, a default, a range or kind, catalog messages for its
  name, description and keywords, and a row in the view. Renaming or moving one needs a
  migration and a new format version.
- Settings that other features read (font size, fetch size, destructive-statement confirmation)
  are stored and exposed through `sextant_ui::settings::get`; the SQL editor, the query engine
  and the safety checks use them when they are built.
