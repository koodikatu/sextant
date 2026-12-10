# Vendored and patched crates

Each crate here replaces a crates.io release through `[patch.crates-io]` in the root `Cargo.toml`.
Every entry must say why it exists and when it can be removed.

The directory is excluded from the workspace (`[workspace] exclude`), so the crates here build as
dependencies: our lints, formatting and tests don't apply to them, and they keep their upstream
form. Each crate is the published release's source with our patch applied; the patch itself is
kept next to it as `<crate>.patch`, so it can be reviewed, re-applied to a new release and
proposed upstream.

## tokio-postgres

- **Release:** 0.7.19 (`src/`, licenses, README and changelog from the crates.io package). Its
  tests, benchmarks and dev-dependencies are left out of the manifest, because they are not
  vendored.
- **Patch:** [`tokio-postgres.patch`](tokio-postgres.patch) adds two methods:
  - `Client::query_raw_with_result_formats`, which passes the result format codes of the
    extended protocol's `Bind` message to the server, instead of always requesting binary.
  - `Client::prepare_with_type_lookup`, which passes the OIDs of the types the driver doesn't
    know to a function the caller gives, instead of looking them up with catalog queries on the
    same connection.
- **Why:**
  - Result formats: the query engine requests each result column in the format its decoder
    reads: binary for types Sextant decodes, text for every other type (extension types,
    geometric types, composites, ...). Text is the only readable form of a type Sextant doesn't
    know, and the only format of a type without a binary send function, which would otherwise
    fail the whole query. See ADR 0016.
  - Type lookup: the user's session runs nothing but the user's SQL (development rules §6), so
    the types of its statements are looked up on the metadata session. See ADR 0021.
- **Remove when:** a `tokio-postgres` release lets the caller choose result formats per column
  (#76) and supply the type lookup (#123).
  Then switch `sextant_pg::execute` and `Session::prepare` to those APIs, delete this
  directory's crate and patch, and remove the `[patch.crates-io]` entry. If only one of them
  ships, drop its part of the patch.
- **Updating to a new release:** copy the new release's package into `tokio-postgres/`, drop the
  same manifest sections, apply the patch with `git apply --directory=third_party/tokio-postgres
  third_party/tokio-postgres.patch`, resolve what doesn't apply, and regenerate the patch by
  diffing `src/` with the unchanged release's.

## gpui-pre-macos

- **Release:** 0.3.16, the gpui macOS platform of the gpui release that gpui-kit 0.13.0 pins
  (`src/`, license and manifest from the crates.io package).
- **Patch:** [`gpui-pre-macos.patch`](gpui-pre-macos.patch) adds two things.

  The app delegate gets an `applicationShouldTerminate:` method, in the new module
  `src/termination.rs`:
  - `on_should_terminate` sets a callback that answers when macOS asks whether the app may
    terminate: now, cancel, or later (`NSTerminateLater`).
  - `reply_to_should_terminate` sends the later answer (`replyToApplicationShouldTerminate:`).
  - `Platform::quit` marks the app as having decided already, so its own quits terminate at once
    without asking, as before; while a later answer is pending, it sends "terminate" instead.

  Without a callback, every request terminates at once, as without the patch.

  The new module `src/app_icon.rs` sets the running app's icon in the Dock and the app switcher:
  - `runs_in_app_bundle` tells whether the app runs from an app bundle (it has a bundle
    identifier).
  - `set_app_icon` sets `NSApplication.applicationIconImage` from image data such as a PNG. It
    returns an error, and leaves the icon as it was, off the main thread or when AppKit cannot
    read the image.
- **Why:**
  - Quitting: a quit that comes from macOS rather than from the app (the Dock menu's Quit,
    logging out, shutting down, an AppleScript `quit`) goes straight to `NSApplication
    terminate:`. The released crate only implements `applicationWillTerminate:`, which runs once
    quitting is decided and can't cancel it, so Sextant could not ask about unsaved editors, changes not applied and
    open transactions first (`sextant_ui::system_quit`, #131).
  - App icon: macOS takes an app's icon from its bundle, and gpui uses the window icon it is given
    only on X11. A binary run without a bundle (`cargo run`, `cargo xtask run`) would show the
    generic executable icon in the Dock (`sextant_ui::app_icon::show_in_dock`, #176).
- **Remove when:** gpui (through a gpui-kit release) lets the app answer
  `applicationShouldTerminate:` itself, including a later reply, and set its icon on macOS. Then
  switch `sextant_ui::system_quit::answer_macos_quits` and `sextant_ui::app_icon::MacDock` to
  those APIs, delete this directory's crate and patch, and remove the `[patch.crates-io]` entry and
  the `gpui-pre-macos` dependency. If only one of them ships, drop its part of the patch.
- **Updating to a new release:** gpui-kit upgrades (ADR 0005) move to a new gpui release, and
  this crate must move with them, to the same version. Copy the new release's package into
  `gpui-pre-macos/` (without `Cargo.toml.orig` and `Cargo.lock`), apply the patch with
  `git apply --directory=third_party/gpui-pre-macos third_party/gpui-pre-macos.patch`, resolve what
  doesn't apply, regenerate the patch by diffing `src/` with the unchanged release's, and update
  the version of `gpui-pre-macos` in the root `Cargo.toml`.
