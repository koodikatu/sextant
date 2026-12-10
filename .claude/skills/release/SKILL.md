---
name: release
description: Prepare and ship a Sextant release (vX.Y.Z) through the CI release workflow, from the version bump to the published GitHub release. Use when asked to cut, prepare, tag or publish a release.
---

# Release Sextant

Releases are built only by `.github/workflows/release.yml` from a `vX.Y.Z` tag
(`docs/development-rules.md` §9, ADR 0007). Nothing built on a developer machine is published.

**Tags and releases are outward-facing: create, move or delete a tag, and publish or delete a
release, only when the maintainer explicitly asks for it in the current conversation.**

## 1. Prepare the release PR

1. Pick the version with SemVer. Before 1.0, a minor version may change behavior and storage
   formats.
2. Branch `chore/release-vX.Y.Z` from an up-to-date `main`.
3. Set `version` under `[workspace.package]` in the root `Cargo.toml`, and run `cargo check` so
   `Cargo.lock` follows.
4. Changelog: run `git cliff --unreleased --tag vX.Y.Z --strip all` and put its output in
   `CHANGELOG.md` in place of the `## [Unreleased]` section, with a new empty `## [Unreleased]`
   above it. Add migration notes for user-visible breaking changes (settings, keymap, stored
   connections).
5. Optional: start a dry run of the release workflow on the branch,
   `gh workflow run release.yml --ref chore/release-vX.Y.Z`, and check its artifacts.
6. Run `cargo xtask ci`, open the PR (`chore(release): vX.Y.Z`), wait for green checks. A
   maintainer merges it.

## 2. Tag (maintainer's go-ahead required)

```sh
git fetch origin
git tag -a vX.Y.Z -m "Sextant X.Y.Z" origin/main   # the release PR's merge commit
git push origin vX.Y.Z
```

A tag with a suffix, such as `v0.2.0-rc.1`, makes a pre-release. The workflow refuses a tag that
does not match the workspace version.

## 3. Watch the workflow

`gh run list --workflow release.yml` and `gh run watch <id>`. It builds the packages, installs and
starts them on Debian, Fedora and macOS, then creates a **draft** release with the packages,
`THIRD_PARTY_LICENSES.md`, `SHA256SUMS`, build provenance attestations and notes from `git cliff`.

If it fails only because a macOS job never got a runner, the **CI retry** workflow re-runs the
failed jobs by itself, at most twice, and the re-run creates the draft (CONTRIBUTING.md, "When a
job never gets a runner"): wait for it. If it fails for any other reason, fix the cause on `main`
through a PR. Then, with the maintainer's go-ahead, delete any draft release and the tag, and tag
the fixed commit. Never move a tag that belongs to a published release.

## 4. Check the draft

```sh
gh release view vX.Y.Z
gh release download vX.Y.Z --dir /tmp/sextant-vX.Y.Z
cd /tmp/sextant-vX.Y.Z && sha256sum -c SHA256SUMS
gh attestation verify sextant_X.Y.Z-1_amd64.deb --repo koodikatu/sextant
```

Expect a `.deb` and a `.rpm` for x86_64 and aarch64, `Sextant-X.Y.Z-arm64.dmg`,
`THIRD_PARTY_LICENSES.md` and `SHA256SUMS`. Read the notes and edit them if needed.

## 5. Publish (maintainer's go-ahead required)

`gh release edit vX.Y.Z --draft=false`. Then report the release URL.
