# ADR 0007: Packaging and release

- Status: accepted
- Date: 2026-12-08

## Context

v0.1 ships as a `.dmg` for macOS on Apple Silicon and as `.deb` and `.rpm` packages for Linux on
x86_64 and aarch64 (rules §1). Releases are built only by CI from a `vX.Y.Z` tag, and every
artifact ships with a SHA-256 checksum and the third-party license notices (rules §9). Several
choices here are hard to change once users have installed a release: the application identifier
decides where macOS keeps preferences and how Linux desktops match windows to their launcher, and
the build environment decides which systems the binary runs on.

## Decision

- **Application identifier: `io.github.koodikatu.Sextant`.** It is the macOS bundle identifier,
  the Linux desktop entry and AppStream component ID, and the Wayland app ID and X11 window
  class, so desktops show the right name and icon for the window. The project owns no domain, so
  the ID follows the AppStream convention for projects hosted on GitHub. It is defined once, as
  `sextant_core::APP_ID`; the packaging files repeat it, and a test in `crates/app` keeps them in
  sync.
- **One task builds the packages: `cargo xtask package`.** It builds the release binary,
  generates the third-party notices, and packages for the platform it runs on:
  - Linux: cargo-deb and cargo-generate-rpm, configured in `crates/app/Cargo.toml`, with a
    desktop entry, an icon and AppStream metadata from `packaging/linux/`. The automatic
    dependency scan finds the libraries the binary links against; those it loads at run time
    (Wayland, Vulkan) are listed by hand.
  - macOS: `Sextant.app` with the `Info.plist` from `packaging/macos/`, inside a `.dmg`. The
    bundle gets an ad-hoc signature, because Apple Silicon refuses unsigned code. Developer ID
    signing and notarization come later.
  Both external tools are pinned in the release workflow; neither is a Rust dependency of the
  workspace.
- **Linux packages are built on Debian stable.** It is the supported distribution with the oldest
  glibc, so a binary built there runs on every supported distribution. Both the `.deb` and the
  `.rpm` come from that one build. A binary built on a newer distribution can require a newer
  glibc than Debian stable has.
- **The release workflow (`.github/workflows/release.yml`) builds, tests and publishes.** It
  installs every package in clean containers (Debian stable, the two current Fedora releases)
  and on the current and previous macOS, checks `sextant --version` and the installed files, and
  starts the app (on Linux on a virtual X display with software Vulkan). For a tag it then adds
  SHA-256 checksums, build provenance attestations and release notes from `git cliff`, and
  creates a **draft** release that a maintainer reviews and publishes. Pull requests that touch
  packaging run everything except publishing.

## Consequences

- A packaging change is tested on every supported system before it merges, at the cost of a
  longer workflow on those PRs.
- Moving the repository to another owner or domain would change the identifier. Changing it
  later moves users' macOS preferences and breaks Linux desktop associations, so it needs a
  migration.
- When Debian stable moves to a new major release, the build container, the install-test matrix
  and the Fedora releases in it are updated together.
- Build provenance attestations need a public repository (or GitHub Enterprise Cloud for a
  private one). The repository becomes public when v0.1 ships.
