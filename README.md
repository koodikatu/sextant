<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/sextant-logo-dark.svg">
    <img alt="Sextant" src="assets/logo/sextant-logo.svg" width="295">
  </picture>
</h1>

A fast, modern, keyboard-first PostgreSQL client, built in Rust with [gpui](https://gpui.rs) and
[gpui-kit](https://gpui-kit.com).

> Status: early development, working toward [v0.1](ROADMAP.md). Nothing usable yet.

## Platforms

- macOS on Apple Silicon (`.dmg`, unsigned for now)
- Linux x86_64 and aarch64: Debian stable and current Fedora (`.deb`, `.rpm`), Wayland and X11

## Building

The Rust toolchain is pinned in `rust-toolchain.toml`; `rustup` installs it automatically.

### Linux system packages

`scripts/install-linux-deps.sh` installs them on Debian/Ubuntu (`apt`) and Fedora (`dnf`). CI uses
the same script.

### macOS

Install the Xcode command line tools: `xcode-select --install`.

### Run

```sh
cargo run -p sextant
```

Logs go to `~/Library/Logs/Sextant/` on macOS and `~/.local/state/sextant/` on Linux. Set
`SEXTANT_LOG=info,sextant=debug` for more detail (see [`CONTRIBUTING.md`](CONTRIBUTING.md#attaching-logs-to-a-bug-report)).

Saved connections are in `connections.toml`, in `~/Library/Application Support/Sextant/` on macOS
and `~/.config/sextant/` on Linux. Passwords are never in that file: they are kept in the macOS
Keychain, or on Linux in the Secret Service (GNOME Keyring, KWallet, KeePassXC). Without a
keychain, Sextant asks for the password and keeps it in memory until it quits.

Settings (`settings.toml`) and shortcuts (`keymap.toml`) sit next to `connections.toml`. What the
app remembers between runs, such as the commands recently run from the command palette, is in
`state.toml`: in the same directory on macOS, and in `~/.local/state/sextant/` on Linux. Deleting
it only resets that list.

The query history and saved queries are in `queries.sqlite`: in the same directory on macOS, and
in `~/.local/share/sextant/` on Linux. They never leave your computer. Each connection can stop
recording its history, and the history can be cleared from the command palette.

### AI assistants

An AI assistant you already use (Claude Code, Claude Desktop or another MCP client) can put SQL
scripts into Sextant for you to review and run. It is off by default. Run "Set up AI assistant
access" from the command palette: it turns access on and shows the configuration to add to your
MCP client, which starts `sextant mcp`. Assistants can create, change and delete only their own
scripts, and list your connections by name. They can't run SQL and never see your own scripts,
your data or your passwords. The app talks to `sextant mcp` over a socket only your user can
open, and opens no network port. See [ADR 0024](docs/adr/0024-assistant-access-over-mcp.md).

### Packages

`cargo xtask package` builds the release packages for the platform it runs on into
`target/package/`: a `.deb` and a `.rpm` on Linux, a `.dmg` with `Sextant.app` on macOS. Official
packages are built only by CI; see the release section of [`CONTRIBUTING.md`](CONTRIBUTING.md#releases)
for the tools it needs and how releases are made.

The macOS app is not yet signed with a Developer ID or notarized, so macOS blocks it the first time
you open it. Open it anyway from **System Settings → Privacy & Security**, or remove the download
quarantine with `xattr -dr com.apple.quarantine /Applications/Sextant.app`.

## Checks

`cargo xtask ci` runs what CI runs: formatting, clippy, `cargo deny`, a secret scan of the git
history, third-party license notices, every test under coverage, and the three coverage gates
(workspace, per crate, and new lines versus `origin/main`).

It needs the tools listed in [`CONTRIBUTING.md`](CONTRIBUTING.md#setup).

Other tasks: `cargo xtask fmt | clippy | deny | secrets | licenses | test [--no-pg|--pg-only] |
coverage [--base <ref>] | package | version`.

CI additionally builds and tests on Linux aarch64 and macOS arm64, and runs the PostgreSQL
integration tests against every supported major version.

### PostgreSQL integration tests

Integration tests live in test binaries named `pg_*` (for example `crates/pg/tests/pg_smoke.rs`)
and run against a real server in a container, so Docker or Podman must be running. Run them with
`cargo xtask test --pg-only`. The server version comes from `SEXTANT_TEST_PG_VERSION` and defaults
to the newest entry in `.github/postgres-versions.json`, the list of supported versions.
[`CONTRIBUTING.md`](CONTRIBUTING.md#postgresql-integration-tests) explains how to write them and how
to set up Podman.

## Contributing

Contributions are welcome. Start with [`CONTRIBUTING.md`](CONTRIBUTING.md). The binding rules are in
[`docs/development-rules.md`](docs/development-rules.md). Please report security issues as
described in [`SECURITY.md`](SECURITY.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
Sextant by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
