//! Coverage gates: workspace total and per-crate minimums (docs/development-rules.md §4).
//!
//! The diff-coverage gate (new and changed lines) is delegated to `diff-cover`.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// `coverage.toml`: the threshold and the documented exclusions.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Minimum line coverage, in percent, for the workspace and for every crate.
    pub min_line_percent: f64,
    /// Paths excluded from coverage, each with a reason.
    #[serde(default)]
    pub exclude: Vec<Exclude>,
}

/// One excluded path.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exclude {
    /// Workspace-relative file path, or directory path ending in `/`.
    pub path: String,
    /// Why the path is excluded. Must not be empty.
    pub reason: String,
}

impl Config {
    /// Parses and validates `coverage.toml` content.
    pub fn parse(text: &str) -> Result<Self> {
        let config: Self = toml::from_str(text).context("invalid coverage.toml")?;
        if !(0.0..=100.0).contains(&config.min_line_percent) {
            bail!("min_line_percent must be between 0 and 100");
        }
        for exclude in &config.exclude {
            if exclude.path.trim().is_empty() {
                bail!("coverage.toml: an exclusion has an empty path");
            }
            if exclude.reason.trim().is_empty() {
                bail!("coverage.toml: exclusion `{}` needs a reason", exclude.path);
            }
        }
        Ok(config)
    }

    /// The `--ignore-filename-regex` value for `cargo llvm-cov`, anchored at the workspace root.
    pub fn ignore_regex(&self, root: &Path) -> Option<String> {
        if self.exclude.is_empty() {
            return None;
        }
        let alternatives: Vec<String> = self
            .exclude
            .iter()
            .map(|e| {
                let escaped = regex_escape(&e.path);
                if e.path.ends_with('/') {
                    escaped
                } else {
                    format!("{escaped}$")
                }
            })
            .collect();
        let root = regex_escape(&root.to_string_lossy());
        Some(format!("^{root}/({})", alternatives.join("|")))
    }
}

fn regex_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The subset of `cargo llvm-cov report --json --summary-only` that the gates need.
#[derive(Debug, Deserialize)]
pub struct Export {
    data: Vec<ExportData>,
}

#[derive(Debug, Deserialize)]
struct ExportData {
    files: Vec<FileSummary>,
}

#[derive(Debug, Deserialize)]
struct FileSummary {
    filename: String,
    summary: Summary,
}

#[derive(Debug, Deserialize)]
struct Summary {
    lines: Lines,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
struct Lines {
    count: u64,
    covered: u64,
}

impl Lines {
    fn add(&mut self, other: Lines) {
        self.count += other.count;
        self.covered += other.covered;
    }

    /// Percentage covered, or `None` when there are no instrumented lines.
    fn percent(self) -> Option<f64> {
        (self.count > 0).then(|| self.covered as f64 * 100.0 / self.count as f64)
    }
}

impl Export {
    /// Parses the JSON summary export.
    pub fn parse(json: &str) -> Result<Self> {
        serde_json::from_str(json).context("invalid llvm-cov JSON export")
    }
}

/// The outcome of the total and per-crate gates.
#[derive(Debug, Default)]
pub struct Report {
    /// One line per crate plus the total, ready to print.
    pub lines: Vec<String>,
    /// Gate failures; empty means every gate passed.
    pub failures: Vec<String>,
}

/// Checks the workspace total and every crate against `config.min_line_percent`.
///
/// `crate_dirs` lists every crate directory name under `crates/`, so crates without any
/// instrumented code are still reported.
pub fn check(export: &Export, root: &Path, crate_dirs: &[String], config: &Config) -> Report {
    let mut per_crate: BTreeMap<String, Lines> = crate_dirs
        .iter()
        .map(|c| (c.clone(), Lines::default()))
        .collect();
    let mut total = Lines::default();

    for file in export.data.iter().flat_map(|d| &d.files) {
        let path = Path::new(&file.filename);
        let relative = path.strip_prefix(root).unwrap_or(path);
        let mut parts = relative.iter().map(|p| p.to_string_lossy());
        let group = match (parts.next(), parts.next()) {
            (Some(first), Some(second)) if first == "crates" => second.into_owned(),
            (Some(first), _) => first.into_owned(),
            _ => continue,
        };
        per_crate.entry(group).or_default().add(file.summary.lines);
        total.add(file.summary.lines);
    }

    let min = config.min_line_percent;
    let mut report = Report::default();
    for (name, lines) in &per_crate {
        match lines.percent() {
            Some(pct) => {
                let ok = pct >= min;
                report.lines.push(format!(
                    "{} {name:<12} {pct:>6.2}%  ({}/{} lines)",
                    if ok { "ok  " } else { "FAIL" },
                    lines.covered,
                    lines.count
                ));
                if !ok {
                    report
                        .failures
                        .push(format!("crate `{name}` is at {pct:.2}%, below {min}%"));
                }
            }
            None => report.lines.push(format!(
                "ok   {name:<12}      –  (no instrumented code yet)"
            )),
        }
    }

    match total.percent() {
        Some(pct) => {
            let ok = pct >= min;
            report.lines.push(format!(
                "{} {:<12} {pct:>6.2}%  ({}/{} lines)",
                if ok { "ok  " } else { "FAIL" },
                "TOTAL",
                total.covered,
                total.count
            ));
            if !ok {
                report
                    .failures
                    .push(format!("workspace is at {pct:.2}%, below {min}%"));
            }
        }
        None => report
            .failures
            .push("no coverage data: did the tests run?".to_owned()),
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "/work/sextant";

    fn config(min: f64) -> Config {
        Config {
            min_line_percent: min,
            exclude: Vec::new(),
        }
    }

    fn export(files: &[(&str, u64, u64)]) -> Export {
        let files: Vec<String> = files
            .iter()
            .map(|(name, count, covered)| {
                format!(
                    r#"{{"filename":"{ROOT}/{name}","summary":{{"lines":{{"count":{count},"covered":{covered},"percent":0}}}}}}"#
                )
            })
            .collect();
        Export::parse(&format!(
            r#"{{"data":[{{"files":[{}],"totals":{{}}}}],"type":"llvm.coverage.json.export"}}"#,
            files.join(",")
        ))
        .unwrap()
    }

    fn crates(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn passes_when_every_crate_and_total_meet_the_threshold() {
        let export = export(&[
            ("crates/core/src/lib.rs", 10, 9),
            ("crates/ui/src/lib.rs", 100, 85),
        ]);
        let report = check(
            &export,
            Path::new(ROOT),
            &crates(&["core", "ui"]),
            &config(80.0),
        );
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert!(
            report
                .lines
                .iter()
                .any(|l| l.contains("TOTAL") && l.contains("85.45%"))
        );
    }

    #[test]
    fn a_weak_crate_fails_even_when_the_total_passes() {
        let export = export(&[
            ("crates/core/src/lib.rs", 1000, 1000),
            ("crates/pg/src/lib.rs", 10, 5),
        ]);
        let report = check(
            &export,
            Path::new(ROOT),
            &crates(&["core", "pg"]),
            &config(80.0),
        );
        assert_eq!(
            report.failures,
            ["crate `pg` is at 50.00%, below 80%"],
            "total is 99.5% but pg must still fail"
        );
    }

    #[test]
    fn the_total_fails_when_below_threshold() {
        let export = export(&[
            ("crates/core/src/lib.rs", 10, 8),
            ("crates/ui/src/lib.rs", 10, 7),
        ]);
        let report = check(
            &export,
            Path::new(ROOT),
            &crates(&["core", "ui"]),
            &config(80.0),
        );
        assert!(
            report
                .failures
                .contains(&"crate `ui` is at 70.00%, below 80%".to_owned())
        );
        assert!(
            report
                .failures
                .contains(&"workspace is at 75.00%, below 80%".to_owned())
        );
    }

    #[test]
    fn files_in_one_crate_are_aggregated() {
        let export = export(&[
            ("crates/pg/src/lib.rs", 10, 10),
            ("crates/pg/src/query.rs", 10, 6),
        ]);
        let report = check(&export, Path::new(ROOT), &crates(&["pg"]), &config(80.0));
        assert!(report.failures.is_empty());
        assert!(report.lines[0].contains("16/20 lines"));
    }

    #[test]
    fn crates_without_code_are_reported_but_pass() {
        let export = export(&[("crates/core/src/lib.rs", 10, 10)]);
        let report = check(
            &export,
            Path::new(ROOT),
            &crates(&["core", "store"]),
            &config(80.0),
        );
        assert!(report.failures.is_empty());
        assert!(
            report
                .lines
                .iter()
                .any(|l| l.contains("store") && l.contains("no instrumented code"))
        );
    }

    #[test]
    fn no_data_at_all_is_a_failure() {
        let report = check(
            &export(&[]),
            Path::new(ROOT),
            &crates(&["core"]),
            &config(80.0),
        );
        assert_eq!(report.failures, ["no coverage data: did the tests run?"]);
    }

    #[test]
    fn config_requires_a_reason_for_every_exclusion() {
        let err = Config::parse(
            r#"
            min_line_percent = 80.0
            [[exclude]]
            path = "crates/app/src/main.rs"
            reason = "  "
            "#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("needs a reason"));
    }

    #[test]
    fn config_rejects_an_out_of_range_threshold() {
        assert!(Config::parse("min_line_percent = 180.0").is_err());
    }

    #[test]
    fn config_rejects_unknown_keys() {
        assert!(Config::parse("min_line_percent = 80.0\nthreshold = 1").is_err());
    }

    #[test]
    fn ignore_regex_anchors_files_and_directories_at_the_root() {
        let with_excludes = Config::parse(
            r#"
            min_line_percent = 80.0
            [[exclude]]
            path = "crates/app/src/main.rs"
            reason = "bootstrap"
            [[exclude]]
            path = "xtask/"
            reason = "tooling"
            "#,
        )
        .unwrap();
        assert_eq!(
            with_excludes
                .ignore_regex(Path::new("/work/rust.db"))
                .as_deref(),
            Some(r"^/work/rust\.db/(crates/app/src/main\.rs$|xtask/)")
        );
        assert_eq!(config(80.0).ignore_regex(Path::new(ROOT)), None);
    }
}
