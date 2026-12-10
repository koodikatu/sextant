//! Sextant developer tooling. `cargo xtask ci` runs exactly what CI runs.
//!
//! ```text
//! cargo xtask ci [--base <ref>]        every check below, in CI order
//! cargo xtask fmt                      cargo fmt --check
//! cargo xtask clippy                   clippy with warnings denied
//! cargo xtask deny                     cargo deny check
//! cargo xtask secrets                  scan the git history for secrets (gitleaks)
//! cargo xtask licenses                 generate target/THIRD_PARTY_LICENSES.md (cargo-about)
//! cargo xtask test [--no-pg|--pg-only] run tests with nextest, and the patched crates' own tests
//! cargo xtask coverage [--base <ref>]  run all tests under llvm-cov and enforce the gates
//! cargo xtask package                  release packages for this platform, in target/package/
//! cargo xtask version                  print the workspace version
//! ```
//!
//! PostgreSQL integration tests live in test binaries named `pg_*` (for example
//! `crates/pg/tests/pg_smoke.rs`). `test` and `coverage` start one PostgreSQL container for the
//! run (version from `SEXTANT_TEST_PG_VERSION`, default the newest supported) and pass it to the
//! tests, which each create a fresh database on it (`sextant_pg::test_support`).

// A command-line tool reports to the terminal.
#![allow(clippy::print_stdout, clippy::print_stderr)]

mod coverage;
mod package;
mod pg;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail};

const PG_TESTS: &str = "binary(/^pg_/)";

/// The tests that Sextant's patches add to crates in `third_party/`, which are not workspace
/// members: the package, the platform it builds on, and a nextest filter that selects the tests.
const THIRD_PARTY_TESTS: &[(&str, &str, &str)] =
    &[("gpui-pre-linux", "linux", "test(toplevel_icon)")];

/// Where `cargo xtask licenses` writes the third-party notices, relative to the workspace root.
const LICENSES_FILE: &str = "target/THIRD_PARTY_LICENSES.md";

fn main() -> ExitCode {
    match run(env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("\nxtask failed: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<String>) -> Result<()> {
    let root = workspace_root();
    let (task, rest) = args.split_first().context(USAGE)?;
    match task.as_str() {
        "ci" => {
            let base = flag_value(rest, "--base")?;
            fmt(&root)?;
            clippy(&root)?;
            deny(&root)?;
            secrets(&root)?;
            licenses(&root)?;
            coverage(&root, base)?;
            third_party_tests(&root)
        }
        "fmt" => fmt(&root),
        "clippy" => clippy(&root),
        "deny" => deny(&root),
        "secrets" => secrets(&root),
        "licenses" => licenses(&root),
        "test" => test(&root, rest),
        "coverage" => coverage(&root, flag_value(rest, "--base")?),
        "package" => {
            no_arguments(rest)?;
            package::run(&root, &workspace_version(&root)?)
        }
        "version" => {
            no_arguments(rest)?;
            println!("{}", workspace_version(&root)?);
            Ok(())
        }
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => bail!("unknown task `{other}`\n\n{USAGE}"),
    }
}

const USAGE: &str = "usage: cargo xtask <ci|fmt|clippy|deny|secrets|licenses|test|coverage|package|version> [options]
  ci [--base <ref>]          everything CI checks (except other OSes and the PostgreSQL version matrix)
  secrets                    scan the git history for secrets with gitleaks
  licenses                   generate target/THIRD_PARTY_LICENSES.md with cargo-about
  test [--no-pg|--pg-only]   run tests; --pg-only runs only the PostgreSQL integration tests
                             (they need Docker or Podman; see CONTRIBUTING.md); without it,
                             also the tests of Sextant's patches in third_party/
  coverage [--base <ref>]    tests under llvm-cov + total, per-crate and new-code gates
  package                    release packages for this platform in target/package/ (.deb and .rpm, or .dmg)
  version                    print the workspace version";

fn workspace_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or(manifest_dir)
}

fn no_arguments(args: &[String]) -> Result<()> {
    if !args.is_empty() {
        bail!("unexpected arguments {args:?}\n\n{USAGE}");
    }
    Ok(())
}

/// The version in the root `Cargo.toml` (`[workspace.package] version`).
fn workspace_version(root: &Path) -> Result<String> {
    let manifest = fs::read_to_string(root.join("Cargo.toml")).context("reading Cargo.toml")?;
    parse_workspace_version(&manifest)
}

fn parse_workspace_version(manifest: &str) -> Result<String> {
    let value: toml::Value = toml::from_str(manifest).context("invalid Cargo.toml")?;
    value
        .get("workspace")
        .and_then(|w| w.get("package"))
        .and_then(|p| p.get("version"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .context("Cargo.toml has no [workspace.package] version")
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Result<Option<&'a str>> {
    match args {
        [] => Ok(None),
        [f, value] if f == flag => Ok(Some(value)),
        _ => bail!("unexpected arguments {args:?}\n\n{USAGE}"),
    }
}

fn cargo(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()));
    cmd.current_dir(root).args(args);
    cmd
}

fn exec(cmd: &mut Command) -> Result<()> {
    let shown: Vec<String> = std::iter::once(cmd.get_program())
        .chain(cmd.get_args())
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    println!("\n$ {}", shown.join(" "));
    let status = cmd
        .status()
        .with_context(|| format!("could not start `{}`", shown[0]))?;
    if !status.success() {
        bail!("`{}` failed ({status})", shown.join(" "));
    }
    Ok(())
}

fn nextest_profile() -> &'static str {
    if env::var_os("CI").is_some() {
        "ci"
    } else {
        "default"
    }
}

fn fmt(root: &Path) -> Result<()> {
    exec(&mut cargo(root, &["fmt", "--all", "--check"]))
}

fn clippy(root: &Path) -> Result<()> {
    exec(&mut cargo(
        root,
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--",
            "-D",
            "warnings",
        ],
    ))
}

fn deny(root: &Path) -> Result<()> {
    exec(&mut cargo(root, &["deny", "--all-features", "check"]))
}

fn secrets(root: &Path) -> Result<()> {
    require_tool(
        "gitleaks",
        "see CONTRIBUTING.md (Fedora: `dnf install gitleaks`, macOS: `brew install gitleaks`)",
    )?;
    let mut cmd = Command::new("gitleaks");
    cmd.current_dir(root)
        .args(["git", "--redact", "--no-banner", "--verbose", "."]);
    exec(&mut cmd)
}

fn licenses(root: &Path) -> Result<()> {
    let out = root.join(LICENSES_FILE);
    exec(&mut cargo(
        root,
        &[
            "about",
            "generate",
            "--all-features",
            "--fail",
            "--output-file",
            path_str(&out)?,
            "about.hbs",
        ],
    ))?;
    println!("Third-party notices written to {}", out.display());
    Ok(())
}

fn require_tool(name: &str, install_hint: &str) -> Result<()> {
    let found = Command::new(name)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !found {
        bail!("`{name}` is not installed: {install_hint}");
    }
    Ok(())
}

fn test(root: &Path, args: &[String]) -> Result<()> {
    let mut cmd = cargo(
        root,
        &[
            "nextest",
            "run",
            "--workspace",
            "--profile",
            nextest_profile(),
        ],
    );
    // nextest rejects a `binary(...)` filter that matches no test binary, so only filter
    // once PostgreSQL integration tests exist.
    let has_pg_tests = has_pg_test_binaries(root)?;
    let run_pg_tests = match args {
        [] => has_pg_tests,
        [flag] if flag == "--no-pg" => {
            if has_pg_tests {
                cmd.args(["-E", &format!("not {PG_TESTS}")]);
            }
            false
        }
        [flag] if flag == "--pg-only" => {
            if !has_pg_tests {
                println!(
                    "No PostgreSQL integration tests (crates/*/tests/pg_*) yet: nothing to run."
                );
                return Ok(());
            }
            cmd.args(["-E", PG_TESTS]);
            true
        }
        _ => bail!("unexpected arguments {args:?}\n\n{USAGE}"),
    };
    // Kept alive until the tests finish; dropping it removes the container.
    let server = run_pg_tests.then(|| pg::Server::start(root)).transpose()?;
    if let Some(server) = &server {
        server.configure(&mut cmd);
    }
    exec(&mut cmd)?;
    drop(server);
    if !matches!(args, [flag] if flag == "--pg-only") {
        third_party_tests(root)?;
    }
    Ok(())
}

/// Runs the tests that Sextant's patches add to crates in `third_party/` (see its README), on the
/// platforms those crates build on. `--workspace` leaves them out, and so does coverage.
fn third_party_tests(root: &Path) -> Result<()> {
    for &(package, os, filter) in THIRD_PARTY_TESTS {
        if env::consts::OS == os {
            exec(&mut cargo(
                root,
                &[
                    "nextest",
                    "run",
                    "-p",
                    package,
                    "--lib",
                    "--profile",
                    nextest_profile(),
                    "-E",
                    filter,
                ],
            ))?;
        }
    }
    Ok(())
}

/// Whether any crate has an integration test target named `pg_*`: a `tests/pg_*.rs` file or a
/// `tests/pg_*/main.rs` directory.
fn has_pg_test_binaries(root: &Path) -> Result<bool> {
    for krate in fs::read_dir(root.join("crates"))? {
        let tests = krate?.path().join("tests");
        let Ok(entries) = fs::read_dir(&tests) else {
            continue;
        };
        for entry in entries {
            let path = entry?.path();
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            let is_pg = name.is_some_and(|n| n.starts_with("pg_"));
            let is_target = (path.is_file() && path.extension().is_some_and(|e| e == "rs"))
                || path.join("main.rs").is_file();
            if is_pg && is_target {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn coverage(root: &Path, base: Option<&str>) -> Result<()> {
    let config = coverage::Config::parse(
        &fs::read_to_string(root.join("coverage.toml")).context("reading coverage.toml")?,
    )?;
    let out_dir = root.join("target/coverage");
    fs::create_dir_all(&out_dir)?;
    let summary_path = out_dir.join("summary.json");
    let lcov_path = out_dir.join("lcov.info");

    exec(&mut cargo(root, &["llvm-cov", "clean", "--workspace"]))?;
    let mut tests = cargo(
        root,
        &[
            "llvm-cov",
            "nextest",
            "--workspace",
            "--profile",
            nextest_profile(),
            "--no-report",
        ],
    );
    let server = if has_pg_test_binaries(root)? {
        Some(pg::Server::start(root)?)
    } else {
        None
    };
    if let Some(server) = &server {
        server.configure(&mut tests);
    }
    exec(&mut tests)?;
    drop(server);

    let ignore = config.ignore_regex(root);
    let report = |extra: &[&str]| -> Result<()> {
        let mut cmd = cargo(root, &["llvm-cov", "report"]);
        if let Some(regex) = &ignore {
            cmd.args(["--ignore-filename-regex", regex]);
        }
        exec(cmd.args(extra))
    };
    report(&["--summary-only"])?;
    report(&[
        "--json",
        "--summary-only",
        "--output-path",
        path_str(&summary_path)?,
    ])?;
    report(&["--lcov", "--output-path", path_str(&lcov_path)?])?;

    let export = coverage::Export::parse(&fs::read_to_string(&summary_path)?)?;
    let gates = coverage::check(&export, root, &crate_dirs(root)?, &config);
    println!(
        "\nCoverage gates (minimum {}% lines):",
        config.min_line_percent
    );
    for line in &gates.lines {
        println!("  {line}");
    }

    let mut failures = gates.failures;
    if let Err(err) = diff_coverage(root, base, &lcov_path, config.min_line_percent) {
        failures.push(format!("{err:#}"));
    }
    if !failures.is_empty() {
        bail!("coverage gates failed:\n  - {}", failures.join("\n  - "));
    }
    println!("\nAll coverage gates passed.");
    Ok(())
}

/// Gate 3: new and changed lines, compared with `base` (defaults to the PR base on CI,
/// otherwise `origin/main`).
fn diff_coverage(root: &Path, base: Option<&str>, lcov: &Path, min: f64) -> Result<()> {
    let base = match base {
        Some(b) => b.to_owned(),
        None => match env::var("GITHUB_BASE_REF") {
            Ok(b) if !b.is_empty() => format!("origin/{b}"),
            _ => "origin/main".to_owned(),
        },
    };
    let base_exists = Command::new("git")
        .current_dir(root)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{base}^{{commit}}"),
        ])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !base_exists {
        println!("\nDiff coverage skipped: base `{base}` does not exist (pass --base <ref>).");
        return Ok(());
    }
    require_tool("diff-cover", "run `uv tool install diff-cover`")?;
    let mut cmd = Command::new("diff-cover");
    cmd.current_dir(root).args([
        path_str(lcov)?,
        "--compare-branch",
        &base,
        "--fail-under",
        &min.to_string(),
    ]);
    exec(&mut cmd).context(format!(
        "new and changed lines versus `{base}` are below {min}% (see the diff-cover report above)"
    ))
}

fn crate_dirs(root: &Path) -> Result<Vec<String>> {
    let mut dirs = Vec::new();
    for entry in fs::read_dir(root.join("crates"))? {
        let entry = entry?;
        if entry.path().join("Cargo.toml").is_file() {
            dirs.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    dirs.sort();
    Ok(dirs)
}

fn path_str(path: &Path) -> Result<&str> {
    path.to_str()
        .with_context(|| format!("path is not valid UTF-8: {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_workspace_version() {
        let manifest = "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"1.2.3\"\n";
        assert_eq!(parse_workspace_version(manifest).unwrap(), "1.2.3");
        assert!(parse_workspace_version("[package]\nversion = \"1.0.0\"\n").is_err());
    }

    #[test]
    fn the_real_manifest_has_a_version() {
        let version = workspace_version(&workspace_root()).unwrap();
        assert_eq!(version, env!("CARGO_PKG_VERSION"));
    }
}
