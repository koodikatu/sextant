# Contributing to Sextant

Thanks for your interest! Sextant is a keyboard-first PostgreSQL client. We want it fast, modern
and intuitive, not a copy of existing tools.

By participating you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Before you start

- **Bugs:** open an issue with the bug report template, and attach the log if you can (see
  [Attaching logs to a bug report](#attaching-logs-to-a-bug-report)). Security issues go through
  [`SECURITY.md`](SECURITY.md), never a public issue.
- **Features:** open an issue first, so we can agree on the UX before you write code. Check
  [`ROADMAP.md`](ROADMAP.md) to see what is in scope.
- **Rules:** [`docs/development-rules.md`](docs/development-rules.md) is binding: architecture,
  testing and coverage, security, and the definition of done. Please read it before a first PR.

## Setup

1. Install Rust with [rustup](https://rustup.rs). The pinned toolchain installs automatically.
2. Linux only: run `scripts/install-linux-deps.sh` to install the system libraries.
   macOS: `xcode-select --install`.
3. Install the check tools:

   ```sh
   cargo install --locked cargo-nextest cargo-llvm-cov cargo-deny
   cargo install --locked cargo-about --features cli
   uv tool install diff-cover
   ```

   and [gitleaks](https://github.com/gitleaks/gitleaks) for the secret scan
   (Fedora: `dnf install gitleaks`, macOS: `brew install gitleaks`, or a release binary).

4. For PostgreSQL integration tests, have Docker or Podman running.
5. Optional, for Claude Code users: install the gpui-kit skills, which document the UI framework
   for coding agents. The repository registers the plugin marketplace in `.claude/settings.json`,
   pinned to the commit of the gpui-kit version we build against (ADR 0005). Start Claude Code in
   the repository, accept the trust dialog, and run:

   ```text
   /plugin install gpui-kit@gpui-kit
   ```

   If Claude Code reports that the marketplace is not found, add it first, with the gpui-kit
   version from `Cargo.toml`, then install again:

   ```text
   /plugin marketplace add longbridge/gpui-kit#v0.13.0
   ```

   Where the skills and `docs/development-rules.md` differ, the rules win.

Run the app with `cargo run -p sextant`.

## Making a change

1. Create a branch: `feat/…`, `fix/…`, `refactor/…`, `docs/…` or `chore/…`.
2. Write tests alongside the code. A bug fix starts with a test that fails without the fix.
3. Run **`cargo xtask ci`** before pushing. It runs what CI runs: formatting, clippy,
   `cargo deny`, the secret scan, the license notices, every test under coverage, and the coverage
   gates (80% for the workspace, for each crate, and for the lines your PR changes).
4. Use [Conventional Commits](https://www.conventionalcommits.org) for commit subjects:
   `feat(ui): add command palette`. They become the changelog, so write them for users.
5. Open a PR and fill in the template. For user-facing changes, include the **UX note**: what
   other tools do, what's painful about it, and what Sextant does instead.

A maintainer reviews and squash-merges once CI is green.

## Adding user-visible text

All text Sextant shows comes from the [Fluent](https://projectfluent.org) message catalog
([ADR 0004](docs/adr/0004-translatable-ui-text.md)), never from string literals in UI code. The
exceptions are the product name (`APP_NAME`), SQL, data from the database, and the text built into
gpui-kit's components.

1. Add the message to a file in `crates/ui/locales/en-US/` (`en-US` is the source language). Use a
   lowercase, hyphenated ID that starts with the area it belongs to, and add a comment for
   translators that says where the text appears and what each variable holds:

   ```fluent
   # The button that tests a connection profile without saving it.
   connection-test-button = Test connection

   # Shown after a successful test. $server (String) - the server version.
   connection-test-succeeded = Connected to { $server }
   ```

2. Look it up in UI code with the `t!` macro. The ID must be a string literal; arguments are
   `name = value` pairs:

   ```rust
   let label = t!(cx, "connection-test-button");
   let status = t!(cx, "connection-test-succeeded", server = version);
   ```

3. Let the translation file handle grammar: plurals and variants belong in the message (Fluent
   [selectors](https://projectfluent.org/fluent/guide/selectors.html)), never in code that glues
   sentences together.

4. Remove messages that are no longer used. The catalog test
   (`cargo nextest run -p sextant-ui every_message`) fails when code uses an ID that `en-US` does
   not define, or when `en-US` defines a message no code uses.

The `.ftl` files are embedded in the binary at build time. A new language is a new directory, such
as `crates/ui/locales/de/`, with no code changes; it falls back to `en-US` for missing messages.
Only `en-US` ships for now.

## Attaching logs to a bug report

Sextant writes a log file per day and keeps the last 7:

- macOS: `~/Library/Logs/Sextant/`
- Linux: `$XDG_STATE_HOME/sextant/`, which is `~/.local/state/sextant/` by default

The files are named `sextant.YYYY-MM-DD.log`. Attach the one from the day the problem happened.

1. To get more detail, start Sextant with Sextant's own debug logging on and reproduce the
   problem: `SEXTANT_LOG=info,sextant=debug sextant` (or
   `SEXTANT_LOG=info,sextant=debug cargo run -p sextant` from a checkout). `SEXTANT_LOG` takes a
   level (`error`, `warn`, `info`, `debug`, `trace`) or
   [`tracing` filter directives](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html#directives);
   the default is `info`. `sextant=debug` covers all of Sextant's crates. Plain `debug` also turns
   on the graphics libraries, which write megabytes per minute.
2. Read the file before you attach it. Logs never contain passwords, query text or result values,
   but at `debug` they do contain host names, database names and user names. Replace anything you
   don't want to make public.

## Releases

Releases are built only by CI, from a `vX.Y.Z` tag, by `.github/workflows/release.yml`
(ADR 0007). Nothing built on a developer machine is published. A maintainer:

1. Opens a release PR that sets the version in the root `Cargo.toml` and moves the
   `## [Unreleased]` changelog entries under the new version (`git cliff --unreleased --tag
   vX.Y.Z --strip all` generates them).
2. After it merges, tags the merge commit and pushes the tag:
   `git tag -a vX.Y.Z -m "Sextant X.Y.Z" && git push origin vX.Y.Z`.
3. The workflow builds the `.dmg`, `.deb` and `.rpm` packages, installs and starts them on clean
   Debian, Fedora and macOS systems, and creates a **draft** release with the packages, SHA-256
   checksums, build provenance attestations, the third-party notices and release notes.
4. Checks the draft (`sha256sum -c SHA256SUMS`, `gh attestation verify <file> --repo
   koodikatu/sextant`) and publishes it.

Pull requests that touch packaging run the same workflow as a dry run: everything except
publishing, with the packages uploaded as workflow artifacts. Claude Code users can follow the
`release` skill (`.claude/skills/release/`), which spells out each step.

To check packaging locally, `cargo xtask package` builds the packages for your platform into
`target/package/`. On Linux it needs `cargo install --locked cargo-deb cargo-generate-rpm` and
`desktop-file-validate` and `appstreamcli` (Fedora: `dnf install desktop-file-utils appstream`,
Debian: `apt install desktop-file-utils appstream`); on macOS, the Xcode command line tools.
`scripts/install-test.sh <image> <package>` installs a Linux package in a clean container with
Docker or Podman and checks it. Linux packages built on a distribution newer than Debian stable
may not install there, which is why CI builds them on Debian stable.

## AI-assisted contributions

Welcome. You are responsible for every line you submit, as if you wrote it by hand: understand it,
test it, and make sure it follows the rules. Agents working in this repository follow
[`AGENTS.md`](AGENTS.md).

## License

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
Sextant by you, as defined in the Apache-2.0 license, shall be dual licensed as below, without any
additional terms or conditions:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))
