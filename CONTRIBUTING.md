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

4. For PostgreSQL integration tests, have Docker or Podman running (see
   [PostgreSQL integration tests](#postgresql-integration-tests) for Podman).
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

## PostgreSQL integration tests

Integration tests run against a real PostgreSQL server in a container, never a mock. They live in
test files named `pg_*.rs` in a crate's `tests/` directory, which is how `cargo xtask` tells them
apart from other tests:

```sh
cargo xtask test --pg-only   # only the PostgreSQL integration tests
cargo xtask test --no-pg     # everything else, no container needed
cargo xtask test             # both
```

`cargo xtask test` and `cargo xtask coverage` start one PostgreSQL container for the run and
remove it at the end (also on Ctrl-C). Each test creates its own fresh database on that server, so
tests never share state:

```rust
use sextant_pg::test_support::TestDatabase;

#[tokio::test]
async fn creates_a_table() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    client.batch_execute("CREATE TABLE t (id int)").await.unwrap();
}
```

A crate gets these helpers with a dev-dependency:
`sextant-pg = { workspace = true, features = ["test-support"] }`. Running a `pg_*` test directly
(`cargo test`, `cargo nextest`, an IDE) also works: each database then starts and removes a
container of its own, which is slower.

**Server version.** Set `SEXTANT_TEST_PG_VERSION` to a major version, for example
`SEXTANT_TEST_PG_VERSION=15 cargo xtask test --pg-only`. By default the tests use the newest
version in [`.github/postgres-versions.json`](.github/postgres-versions.json). CI runs them once
for every version in that file.

**TLS.** The shared server has no TLS. A test of TLS starts a server of its own with
`TestServer::start_tls`, which has TLS on, a certificate authority made up for the run, and roles
that may only connect with TLS, only without it, or only with a client certificate (see
`sextant_pg::test_support`).

**Docker** works as installed: start the daemon (or Docker Desktop) and make sure your user can
reach it (`docker ps`).

**Podman** works through its Docker-compatible API socket. Enable the socket once and point
`DOCKER_HOST` at it, for example in your shell profile:

- Linux (rootless):

  ```sh
  systemctl --user enable --now podman.socket
  export DOCKER_HOST="unix://$XDG_RUNTIME_DIR/podman/podman.sock"
  ```

- macOS:

  ```sh
  podman machine init   # once
  podman machine start
  export DOCKER_HOST="unix://$(podman machine inspect --format '{{.ConnectionInfo.PodmanSocket.Path}}')"
  ```

Check it with `podman ps`, then run `cargo xtask test --pg-only`. If a test reports that it cannot
start a PostgreSQL container, the container runtime is not running or `DOCKER_HOST` points to the
wrong socket.

## Benchmarks

Hot paths have [criterion](https://github.com/bheisler/criterion.rs) benchmarks in a crate's
`benches/` directory, for example row decoding and cell rendering:

```sh
cargo bench -p sextant-pg --bench decode
```

Run them before and after a change to a hot path, and put the numbers in the PR.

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

A maintainer reviews the PR and, once CI is green, adds it to the merge queue (see
[How a PR gets merged](#how-a-pr-gets-merged)).

### What a PR needs before it can merge

`main` is protected by a repository ruleset, and the rules apply to maintainers too:

- Changes reach `main` only through a pull request and the merge queue. Nobody pushes to `main`
  directly, and it can't be force-pushed or deleted.
- The **CI passed** check must be green, first on the PR and then on the PR's group in the merge
  queue. It is the last job of the CI workflow. It passes only when every other CI job passed,
  and it checks each matrix leg (every platform and every PostgreSQL version) on its own, so a
  cancelled or skipped leg fails it. PRs from forks and Dependabot run the same workflow; for a
  first-time contributor, a maintainer approves the workflow run first.
- All review conversations must be resolved.
- PRs are squash-merged, so `main` has a linear history.

No approving review is required, because the project has a single maintainer for now; the
maintainer still reads every PR before merging it.

### How a PR gets merged

PRs merge through a [merge queue](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/configuring-pull-request-merges/managing-a-merge-queue),
so nobody has to merge `main` into a green PR and wait for CI again each time another PR merges.

1. **Queue it.** When the PR's checks are green and it has no conflicts with `main`, a maintainer
   adds it to the queue with **Merge when ready** on the PR page, or from a terminal:

   ```sh
   gh api graphql -f id="$(gh pr view <number> --json id --jq .id)" \
     -f query='mutation($id: ID!) { enqueuePullRequest(input: {pullRequestId: $id}) { mergeQueueEntry { position } } }'
   ```

   `gh pr merge` doesn't work for this here: with a merge queue it asks GitHub for auto-merge,
   which this repository doesn't allow, so it fails with "Auto merge is not allowed for this
   repository". For the same reason, a PR can only be queued once its checks are green. The PR
   doesn't need to be up to date with `main`.
2. **The queue tests it.** The queue puts the PR on top of the latest `main` and of the PRs
   queued ahead of it, in a temporary `gh-readonly-queue/main/…` branch, and runs CI there (the
   `merge_group` event). Several queued PRs are tested at once, each together with the ones ahead
   of it.
3. **The queue merges it.** When **CI passed** is green on that branch, the queue squash-merges
   the PR on its own. Nobody can edit the squash commit message at that point: it comes from the
   PR title (or, for a PR with a single commit, from that commit). So before queueing, make sure
   the PR title, and the commit subject of a single-commit PR, are Conventional Commits written
   for users.

**If the PR is removed from the queue**, the PR timeline says why, and the merge-group run shows
which job failed. The rest of the queue carries on without it. What to do depends on the cause:

- **A job never got a runner** (see [below](#when-a-job-never-gets-a-runner)): nothing is wrong
  with the PR. The **CI retry** workflow doesn't re-run merge-group runs, so queue the PR again
  right away. The branch doesn't need an update.
- **A PR ahead of yours failed:** the queue normally tests yours again without it, and you don't
  have to do anything. If your PR was removed as well, queue it again.
- **CI really failed on the combined code**, or CI didn't report in time: reproduce it on your
  branch with `main` merged in, fix it on the branch, wait for the PR's checks to go green, and
  queue it again.
- **A conflict with `main` or with a PR ahead of it:** see below.

**Conflicts with `main`** still have to be resolved on the branch; the queue can't resolve them.
Merge `main` into the branch (or use **Update branch** on the PR), resolve the conflicts, push,
and queue the PR again once its checks are green.

### When a job never gets a runner

GitHub sometimes has no free macOS arm64 runner, mostly in the afternoon and evening (UTC). A
macOS job (`test (macos-arm64)` in CI; `package (macos-arm64)`, `install (macos-15)` or
`install (macos-26)` in the Release workflow) then stays queued for about 15 minutes and is
cancelled, with the annotation "The job was not acquired by Runner of type hosted even after
multiple attempts". Nothing is wrong with your change, but nothing was built or tested on macOS
either. So the run fails (in CI, **CI passed** fails with the error "job never got a runner"): a
missing macOS run never counts as a pass.

- **On a pull request or on `main`:** the **CI retry** workflow re-runs the failed jobs for you,
  at most twice, and only when no other job failed and no newer CI run of the branch exists.
  Each attempt can take another 15 minutes if GitHub is still short of runners. If the third
  attempt also gets no runner, or another job failed too, open the run and choose **Re-run jobs
  → Re-run failed jobs**. That re-runs only the failed jobs and **CI passed**, which then judges
  the latest attempt of each job. Pushing a new commit also starts a new run.
- **In the merge queue:** a failed merge-group run removes the PR from the queue, and nothing
  is re-run automatically. Add the PR to the queue again; the branch does not need an update.
- **In the Release workflow** (the packaging dry run on a PR, a manual run, or a tag release):
  the **CI retry** workflow re-runs the failed jobs in the same way, at most twice, and only when
  every job that did not succeed either never got a runner or was skipped because of one. The
  re-run also runs the jobs that were skipped, such as **checksums and release notes** and, for a
  tag, **draft GitHub release**. That is safe for a tag release: the draft is created only by that
  last job, which never runs while a job it needs has no result, so the re-run creates the one
  draft. The job also refuses to run if the tag has a release already, so even **Re-run all
  jobs** cannot create a second draft; delete the old draft first if you really want a new one.
  After the third attempt, use **Re-run failed jobs** by hand, as in CI.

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
