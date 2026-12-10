# ADR 0016: What the app remembers between runs goes in a state file, apart from the settings

- Status: accepted
- Date: 2026-12-09

## Context

The command palette ranks recently run commands first (#8), but forgot them when the app quit
(#44). This is the first piece of state the app remembers by itself rather than a choice the user
makes: more will follow (open tabs, window sizes, the last used connection). It needs a place on
disk.

The settings file (ADR 0014) is meant to be read and edited by hand. The app never overwrites it
when in doubt, and it reports every problem with it in a warning. None of that fits state the app
writes every time a command runs: a hand-edited settings file would be rewritten constantly, and
a lost list of recent commands isn't worth a warning.

The XDG base directory specification separates the two: configuration goes in
`$XDG_CONFIG_HOME`, which people back up and share between machines; state such as recently used
items goes in `$XDG_STATE_HOME`. Sextant's logs already live there (ADR 0007).

## Decision

- **One TOML file, `state.toml`, owned by the app**, with a top-level `version` and one table per
  area. The palette's commands are `palette.recent`: the actions' names, most recent first, at
  most 20. Nothing else is stored: no query text, no connection data.
- **In the state directory**: `$XDG_STATE_HOME/sextant` (`~/.local/state/sextant`) on Linux, the
  configuration directory (`~/Library/Application Support/Sextant`) on macOS, which has no
  separate place for state. `sextant_store::fs::state_dir` decides.
- **The store parses and formats, the UI does the I/O**, as for the settings:
  `sextant_store::state` turns a read of the file into an `AppState` and its problems, and an
  `AppState` into the file's text. The UI reads the file on a background executor at startup and
  writes it atomically (`fs::write_atomic`) on a background executor after each command run from
  the palette, one write after another so the last list wins. The window doesn't wait for the
  read: commands run before it finishes stay first.
- **Problems are logged, never shown.** A missing file is an empty list. A file that can't be
  read, isn't valid TOML, has no or an unknown version, or holds something other than a list of
  names gives an empty list, a warning in the log (without the file's text), and is replaced by
  the next write. A file written by a newer build is kept as it is, so an older build doesn't
  throw away what a newer one remembered; changes then last until the app quits.
- **Names of actions that no longer exist are dropped silently** when the file is read; the store
  doesn't know the actions, the UI checks each name against the command registry.

## Consequences

- Settings and shortcuts stay a file people can edit, back up and share; churn from everyday use
  goes elsewhere.
- New remembered state is a new table in `state.toml` and a field of `AppState`. While the UI
  side only has the palette's list, the palette owns the reads and writes; a second kind of state
  moves them into a shared model.
- Losing the state file costs the user nothing but the remembered items, which is why its
  problems don't interrupt them.
- Changing the format needs a new version. An older file can be upgraded, or, since everything
  in it is disposable, forgotten; either way the change is tested (rules §9).

## Update: version 2 and a shared model (#165)

The product tour is the second kind of state: whether it was finished or dismissed, in
`tour.status` (`"finished"` or `"dismissed"`; no value while it hasn't been seen). The format
moves to version 2, and a version 1 file is upgraded as it is read: its recent commands are kept,
and the tour counts as not seen, so people who used an earlier build are offered the tour once
too. The next write saves version 2. An older build keeps a version 2 file as it is, as it does
for any newer file.

As planned above, the reads and writes moved out of the palette into a shared model,
`sextant_ui::app_state`: it reads the file once at startup, hands each feature its part, and
writes the whole state when any feature changes its part. What changes before the file is read
wins over the file. The tour isn't offered until the file has been read, so a tour dismissed in an
earlier run never flashes back on start.

## Update: version 3, collapsed connection folders (#178)

The sidebar remembers which connection folders are collapsed, in `connections.collapsed`: a list
of folder paths, each an array of names as in the profile file (ADR 0008). Folders are expanded
unless listed. This is the first state that holds names the user chose; it holds no connection
data, only the names of folders. Renaming or deleting a folder updates the list.

The format moves to version 3. A version 2 file is upgraded as it is read, with every folder
expanded, and the next write saves version 3. A `connections.collapsed` that isn't a list of
folder paths is dropped with a warning in the log, and the rest of the file is kept.
