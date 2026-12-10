# ADR 0008: Connection profiles in a TOML file, passwords in the OS keychain

- Status: accepted
- Date: 2026-12-09

## Context

Users save connections, and most of them need a password. The rules say passwords live only in
the OS keychain, never in files or logs, and that without a keychain the app asks for the password
and keeps it in memory only (rules §6). Profile files have to survive crashes and app upgrades,
and an older app must not destroy profiles written by a newer one.

DBeaver keeps credentials in `credentials-config.json`, encrypted with a key that is the same in
every installation, so anyone who can read the file can decrypt it. Users of `psql` keep passwords
in `~/.pgpass` in plain text.

## Decision

- **The domain type has no password.** `sextant_core::connection::ConnectionProfile` holds the
  host, port, database, user, `sslmode` and certificate paths, environment, read-only flag, color
  and extra libpq options. Option names that carry secrets (`password`, `sslpassword`) are
  rejected by its validation, so they can't reach the file through the options either. The
  color is one of the theme's named hues, not a color value (ADR 0006).
- **Profiles are saved as TOML** in `connections.toml` in the platform configuration directory
  (`~/Library/Application Support/Sextant` on macOS, `$XDG_CONFIG_HOME/sextant` on Linux). The
  file has a `version`. The on-disk records are separate types in `sextant-store`, so `core`
  stays free of serde and the format only changes on purpose. Unknown keys are refused. A file
  with a newer version, or one that isn't valid, is reported and never overwritten.
- **Writes are atomic**: a temporary file in the same directory, flushed, then renamed over the
  old file. Files and new directories are private to the user.
- **Passwords go to the OS keychain**, filed under the service `Sextant` and the profile's stable
  id (a random UUID), so renaming a profile doesn't touch its keychain entry. We use
  `keyring-core` with one store crate per platform: `apple-native-keyring-store` (Keychain
  Services) on macOS and `zbus-secret-service-keyring-store` (Secret Service over D-Bus, pure
  Rust, the same zbus gpui already uses) on Linux. Not the all-in-one `keyring` crate, whose
  maintainers advise applications to pick their stores this way.
- **The store talks to a `Keychain` trait.** Tests use a fake. `OsKeychain` implements it, and
  is tested against `keyring-core`'s mock store, so no test touches a developer's real keychain.
- **Without a keychain**, passwords are kept in memory for the session, and the store says so
  (`PasswordStorage::Session`), so the UI can tell the user. Nothing is written instead.
- **Deleting a profile deletes its keychain entry first.** If the keychain refuses, the profile
  is kept, so no secret is orphaned. If there is no keychain at all, the profile is deleted.
- **Imports read libpq's own formats**: connection URIs and keyword/value strings,
  `~/.pgpass` and `pg_service.conf`. The files are only read. Imported passwords come back next
  to the profile, for the keychain. The parsers live in `sextant-store`, which owns profiles; they
  are plain text parsing and need no database driver.

## Consequences

- Profiles can be backed up, diffed and edited by hand; a mistake is reported, not silently
  dropped.
- On Linux, saving passwords needs a running Secret Service (GNOME Keyring, KWallet, KeePassXC).
  Without one, users type the password once per session.
- Store operations do blocking I/O (files, D-Bus, Keychain Services). Callers run them off the UI
  thread.
- A new profile field needs a format change: a new `version` and a tested migration in
  `profiles.rs`.
- A profile connects to one host. Multi-host connection strings are refused on import until
  there is a reason to support them.

## Update: version 2 adds folders (#178)

Connections can be grouped in folders. The file moves to version 2:

- A folder is a path, an array of names (`folder = ["Clients"]`), so nesting can come later
  without another format change. For now a path has exactly one name (`MAX_FOLDER_DEPTH` in
  `sextant_core::folder`); a longer path is refused like any other invalid value.
- Each connection has an optional `folder`; without it the connection is listed at the top level.
- Folders are also listed on their own, as `[[folder]]` tables with a `path`, so an empty folder
  survives a restart. A connection in a folder that isn't listed adds it. A folder listed twice,
  a blank name or a name with control characters is refused.
- Folder names are unique ignoring case. Renaming a folder moves its connections with it;
  deleting one moves its connections to the top level and never deletes a connection.
- A version 1 file loads with every connection at the top level, and the next write saves version
  2. A version 1 file with a `folder` key is refused, because version 1 never had one.
