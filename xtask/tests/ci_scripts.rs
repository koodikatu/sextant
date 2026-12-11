//! Tests for the CI scripts that decide whether a run may merge: `scripts/ci-gate.sh` (the
//! `CI passed` check) and `scripts/ci-retry.sh` (re-runs jobs that never got a runner, #108).
//! They run the real scripts with job lists shaped like the GitHub API's, so they need `bash` and
//! `jq`, as CI does.

// The helpers below are test code too: a failure to run a script should fail the test loudly.
#![allow(clippy::expect_used)]

use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::{Value, json};

const RUN_ID: u64 = 48_351_194_613;

fn script(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../scripts")
        .join(name)
}

/// A job that ran on a runner and ended with `conclusion`.
fn ran(name: &str, conclusion: &str) -> Value {
    json!({
        "id": 1,
        "name": name,
        "status": "completed",
        "conclusion": conclusion,
        "runner_name": "GitHub Actions 1000003104",
        "steps": [{"name": "Set up job", "conclusion": conclusion}],
    })
}

/// A job GitHub cancelled because no runner picked it up, as the API reports it.
fn never_started(name: &str) -> Value {
    json!({
        "id": 2,
        "name": name,
        "status": "completed",
        "conclusion": "cancelled",
        "runner_name": "",
        "steps": [],
        "annotations": [
            {"message": "The job was not acquired by Runner of type hosted even after multiple attempts"},
            {"message": "Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times."},
        ],
    })
}

/// Runs `ci-gate.sh` with every needed job successful and `jobs` as the run's jobs.
fn gate(jobs: &[Value], event: &str) -> Output {
    gate_reads(&[jobs], event, &[])
}

/// Runs `ci-gate.sh` with every needed job successful. Read N of the run's jobs sees
/// `listings[N - 1]`, or the last listing once there are no more; `env` adds variables.
fn gate_reads(listings: &[&[Value]], event: &str, env: &[(&str, &str)]) -> Output {
    let needs = json!({"test": {"result": "success"}, "lint": {"result": "success"}});
    let dir = tempfile::tempdir().expect("creates a temporary directory");
    let mut command = Command::new("bash");
    command.arg(script("ci-gate.sh")).arg(needs.to_string());
    for (index, jobs) in listings.iter().enumerate() {
        let path = dir.path().join(format!("jobs-{index}.json"));
        std::fs::write(&path, json!({ "jobs": jobs }).to_string()).expect("writes the jobs");
        command.arg(path);
    }
    command
        .env("GITHUB_EVENT_NAME", event)
        .env_remove("CI_GATE_READS")
        .env_remove("CI_GATE_READ_DELAY")
        .envs(env.iter().copied())
        .output()
        .expect("the gate runs")
}

/// A job the jobs API still lists as running.
fn running(name: &str) -> Value {
    json!({
        "id": 4,
        "name": name,
        "status": "in_progress",
        "conclusion": null,
        "runner_name": "GitHub Actions 1000003104",
        "steps": [{"name": "Set up job", "conclusion": "success"}],
    })
}

/// No real waiting between two reads of the jobs.
const NO_DELAY: (&str, &str) = ("CI_GATE_READ_DELAY", "0");

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn starved_run_jobs() -> Vec<Value> {
    vec![
        ran("fmt + clippy", "success"),
        ran("test (linux-x86_64)", "success"),
        never_started("test (macos-arm64)"),
        ran("CI passed", "failure"),
    ]
}

#[test]
fn gate_passes_when_every_job_succeeded() {
    let output = gate(
        &[
            ran("fmt + clippy", "success"),
            ran("test (macos-arm64)", "success"),
        ],
        "pull_request",
    );
    assert!(output.status.success(), "{output:?}");
    assert!(stdout(&output).contains("All 2 jobs of this run succeeded"));
}

#[test]
fn gate_fails_when_a_job_never_got_a_runner_and_says_what_to_do() {
    let output = gate(&starved_run_jobs(), "pull_request");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let out = stdout(&output);
    assert!(
        out.contains("::error::job never got a runner: test (macos-arm64)."),
        "{out}"
    );
    assert!(out.contains("CI retry re-runs it automatically"), "{out}");
    assert!(out.contains("When a job never gets a runner"), "{out}");
    // Reported once, as a missing runner, not again as an ordinary cancelled job.
    assert!(
        !out.contains("job did not succeed: test (macos-arm64)"),
        "{out}"
    );
}

#[test]
fn gate_tells_a_merge_group_to_queue_the_pr_again() {
    let output = gate(&starved_run_jobs(), "merge_group");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let out = stdout(&output);
    assert!(out.contains("add it to the queue again"), "{out}");
    assert!(!out.contains("re-runs it automatically"), "{out}");
}

#[test]
fn gate_still_reports_a_job_cancelled_on_a_runner_as_not_succeeded() {
    let output = gate(&[ran("test (macos-arm64)", "cancelled")], "pull_request");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let out = stdout(&output);
    assert!(
        out.contains("job did not succeed: test (macos-arm64): cancelled"),
        "{out}"
    );
    assert!(!out.contains("never got a runner"), "{out}");
}

#[test]
fn gate_reads_the_jobs_again_when_a_finished_leg_is_still_listed_as_running() {
    // #198: every needed job succeeded, but the first read still listed the macOS leg as running.
    let stale = [
        ran("fmt + clippy", "success"),
        running("test (macos-arm64)"),
        running("CI passed"),
    ];
    let caught_up = [
        ran("fmt + clippy", "success"),
        ran("test (macos-arm64)", "success"),
        running("CI passed"),
    ];
    let output = gate_reads(&[&stale, &caught_up], "pull_request", &[NO_DELAY]);
    assert!(output.status.success(), "{output:?}");
    let out = stdout(&output);
    assert!(
        out.contains("still lists jobs as not completed (test (macos-arm64): in_progress)"),
        "{out}"
    );
    assert!(out.contains("(read 2 of 19)"), "{out}");
    assert!(out.contains("All 2 jobs of this run succeeded"), "{out}");
    assert!(!out.contains("::error::"), "{out}");
}

#[test]
fn gate_fails_when_a_leg_is_still_running_after_the_last_read() {
    let jobs = [
        ran("fmt + clippy", "success"),
        running("test (macos-arm64)"),
    ];
    let output = gate_reads(
        &[&jobs],
        "pull_request",
        &[NO_DELAY, ("CI_GATE_READS", "3")],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let out = stdout(&output);
    assert_eq!(out.matches("Reading the jobs again").count(), 2, "{out}");
    assert!(out.contains("(read 3 of 3)"), "{out}");
    assert!(
        out.contains("::error::job did not succeed: test (macos-arm64): in_progress"),
        "{out}"
    );
}

#[test]
fn gate_fails_when_a_leg_listed_as_running_turns_out_to_have_failed() {
    let stale = [running("test (macos-arm64)")];
    let caught_up = [ran("test (macos-arm64)", "failure")];
    let output = gate_reads(&[&stale, &caught_up], "pull_request", &[NO_DELAY]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let out = stdout(&output);
    assert_eq!(out.matches("Reading the jobs again").count(), 1, "{out}");
    assert!(
        out.contains("::error::job did not succeed: test (macos-arm64): failure"),
        "{out}"
    );
}

#[test]
fn gate_does_not_read_again_when_every_job_has_completed() {
    // Failures that are final need no second read, and the default delay is never waited for.
    let jobs = [
        ran("test (linux-x86_64)", "failure"),
        never_started("test (macos-arm64)"),
    ];
    let never_read = [running("test (linux-x86_64)")];
    let output = gate_reads(&[&jobs, &never_read], "pull_request", &[]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let out = stdout(&output);
    assert!(!out.contains("Reading the jobs again"), "{out}");
    assert!(
        out.contains("::error::job did not succeed: test (linux-x86_64): failure"),
        "{out}"
    );
    assert!(
        out.contains("::error::job never got a runner: test (macos-arm64)."),
        "{out}"
    );
}

#[test]
fn gate_rejects_a_read_count_or_delay_that_is_not_a_whole_number() {
    let jobs = [ran("test (macos-arm64)", "success")];
    for env in [
        ("CI_GATE_READS", "0"),
        ("CI_GATE_READS", "many"),
        ("CI_GATE_READ_DELAY", "1.5"),
    ] {
        let output = gate_reads(&[&jobs], "pull_request", &[env]);
        assert_eq!(output.status.code(), Some(2), "{env:?}: {output:?}");
    }
}

/// A failed CI run of a pull request, on its first attempt.
fn failed_run() -> Value {
    json!({
        "id": RUN_ID,
        "event": "pull_request",
        "status": "completed",
        "conclusion": "failure",
        "run_attempt": 1,
    })
}

fn with(mut run: Value, key: &str, value: Value) -> Value {
    run[key] = value;
    run
}

/// Runs `ci-retry.sh decide` and returns its decision line.
fn decide(run: &Value, jobs: &[Value], newest: u64) -> String {
    let output = Command::new("bash")
        .arg(script("ci-retry.sh"))
        .arg("decide")
        .arg(run.to_string())
        .arg(Value::from(jobs.to_vec()).to_string())
        .arg(newest.to_string())
        .output()
        .expect("bash runs");
    assert!(output.status.success(), "{output:?}");
    stdout(&output).trim_end().to_owned()
}

#[test]
fn retries_a_run_whose_only_failure_is_a_job_that_never_got_a_runner() {
    assert_eq!(
        decide(&failed_run(), &starved_run_jobs(), RUN_ID),
        "retry: never got a runner: test (macos-arm64)"
    );
}

#[test]
fn retries_on_the_second_attempt_but_not_the_third() {
    let second = with(failed_run(), "run_attempt", json!(2));
    assert!(decide(&second, &starved_run_jobs(), RUN_ID).starts_with("retry:"));

    let third = with(failed_run(), "run_attempt", json!(3));
    assert_eq!(
        decide(&third, &starved_run_jobs(), RUN_ID),
        "skip: attempt 3 of at most 3; use \"Re-run failed jobs\" by hand"
    );
}

#[test]
fn does_not_retry_when_another_job_really_failed() {
    let mut jobs = starved_run_jobs();
    jobs.push(ran("coverage gates", "failure"));
    assert_eq!(
        decide(&failed_run(), &jobs, RUN_ID),
        "skip: other jobs failed too: coverage gates (failure)"
    );
}

#[test]
fn does_not_retry_a_cancelled_job_without_githubs_capacity_annotation() {
    let mut job = never_started("test (macos-arm64)");
    job["annotations"] = json!([{"message": "The operation was canceled."}]);
    let jobs = [ran("test (linux-x86_64)", "success"), job];
    assert_eq!(
        decide(&failed_run(), &jobs, RUN_ID),
        "skip: other jobs failed too: test (macos-arm64) (cancelled)"
    );
}

#[test]
fn does_not_retry_a_job_that_was_cancelled_after_it_started() {
    let jobs = [ran("test (macos-arm64)", "cancelled")];
    assert_eq!(
        decide(&failed_run(), &jobs, RUN_ID),
        "skip: other jobs failed too: test (macos-arm64) (cancelled)"
    );
}

#[test]
fn does_not_retry_a_run_that_a_newer_run_supersedes() {
    assert_eq!(
        decide(&failed_run(), &starved_run_jobs(), RUN_ID + 1),
        format!(
            "skip: run {} is newer, and re-running this one would cancel it",
            RUN_ID + 1
        )
    );
}

#[test]
fn does_not_retry_a_merge_group_run() {
    let run = with(failed_run(), "event", json!("merge_group"));
    assert!(decide(&run, &starved_run_jobs(), RUN_ID).starts_with("skip: a merge group run"));
}

#[test]
fn does_not_retry_a_run_that_is_running_again_or_did_not_fail() {
    let running = with(failed_run(), "status", json!("in_progress"));
    assert_eq!(
        decide(&running, &starved_run_jobs(), RUN_ID),
        "skip: the run is in_progress, so someone has re-run it already"
    );
    let cancelled = with(failed_run(), "conclusion", json!("cancelled"));
    assert_eq!(
        decide(&cancelled, &starved_run_jobs(), RUN_ID),
        "skip: the run ended with cancelled, not failure"
    );
}

#[test]
fn does_not_retry_when_only_the_gate_failed() {
    let jobs = [
        ran("test (macos-arm64)", "success"),
        ran("CI passed", "failure"),
    ];
    assert_eq!(
        decide(&failed_run(), &jobs, RUN_ID),
        "skip: no job besides \"CI passed\" failed"
    );
}

/// A job that never ran because its `if` was false or a job it needs did not succeed.
fn skipped(name: &str) -> Value {
    json!({
        "id": 3,
        "name": name,
        "status": "completed",
        "conclusion": "skipped",
        "runner_name": "",
        "steps": [],
    })
}

/// The jobs of a Release run (#112) in which `install (macos-26)` never got a runner: the jobs
/// that need it were skipped, and on a tag that includes the one that creates the draft release.
fn starved_release_jobs() -> Vec<Value> {
    vec![
        ran("package (linux-x86_64)", "success"),
        ran("package (linux-aarch64)", "success"),
        ran("package (macos-arm64)", "success"),
        ran("install (debian:13, x86_64)", "success"),
        ran("install (fedora:45, aarch64)", "success"),
        ran("install (macos-15)", "success"),
        never_started("install (macos-26)"),
        skipped("checksums and release notes"),
        skipped("draft GitHub release"),
    ]
}

/// A failed Release run for a `vX.Y.Z` tag.
fn failed_tag_release() -> Value {
    with(failed_run(), "event", json!("push"))
}

#[test]
fn retries_a_release_run_whose_only_failure_is_a_macos_job_that_never_got_a_runner() {
    let expected = "retry: never got a runner: install (macos-26)";
    assert_eq!(
        decide(&failed_run(), &starved_release_jobs(), RUN_ID),
        expected,
        "packaging dry run on a pull request"
    );
    assert_eq!(
        decide(&failed_tag_release(), &starved_release_jobs(), RUN_ID),
        expected,
        "tag release"
    );
    let second = with(failed_tag_release(), "run_attempt", json!(2));
    assert_eq!(decide(&second, &starved_release_jobs(), RUN_ID), expected);
    let third = with(failed_tag_release(), "run_attempt", json!(3));
    assert!(decide(&third, &starved_release_jobs(), RUN_ID).starts_with("skip: attempt 3"));
}

#[test]
fn retries_a_release_run_when_the_macos_package_job_never_got_a_runner() {
    // Everything after `package (macos-arm64)` was skipped; the re-run runs it all.
    let jobs = [
        ran("package (linux-x86_64)", "success"),
        never_started("package (macos-arm64)"),
        ran("install (debian:13, x86_64)", "success"),
        skipped("install (macos-15)"),
        skipped("install (macos-26)"),
        skipped("checksums and release notes"),
        skipped("draft GitHub release"),
    ];
    assert_eq!(
        decide(&failed_tag_release(), &jobs, RUN_ID),
        "retry: never got a runner: package (macos-arm64)"
    );
}

#[test]
fn does_not_retry_a_release_run_with_a_real_failure() {
    let mut jobs = starved_release_jobs();
    jobs[4] = ran("install (fedora:45, aarch64)", "failure");
    assert_eq!(
        decide(&failed_tag_release(), &jobs, RUN_ID),
        "skip: other jobs failed too: install (fedora:45, aarch64) (failure)"
    );
}

#[test]
fn does_not_retry_a_tag_release_whose_draft_release_job_ran_and_failed() {
    // The draft may exist already; a retry could create a second one.
    let jobs = [
        ran("package (macos-arm64)", "success"),
        ran("checksums and release notes", "success"),
        ran("draft GitHub release", "failure"),
    ];
    assert_eq!(
        decide(&failed_tag_release(), &jobs, RUN_ID),
        "skip: other jobs failed too: draft GitHub release (failure)"
    );
}

#[test]
fn does_not_retry_a_release_run_that_a_newer_run_of_the_tag_supersedes() {
    assert!(
        decide(&failed_tag_release(), &starved_release_jobs(), RUN_ID + 1)
            .starts_with("skip: run 48351194614 is newer")
    );
}

#[test]
fn does_not_count_skipped_jobs_as_failures_but_needs_a_real_cause() {
    let jobs = [
        ran("package (macos-arm64)", "success"),
        skipped("draft GitHub release"),
    ];
    assert_eq!(
        decide(&failed_run(), &jobs, RUN_ID),
        "skip: no job besides \"CI passed\" failed"
    );
}

fn workflow(file: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../.github/workflows")
        .join(file);
    std::fs::read_to_string(path).expect("reads the workflow")
}

#[test]
fn the_retry_workflow_follows_both_ci_and_release_runs() {
    // `workflow_run` matches workflows by their `name`, so a rename would silently stop retries.
    let retry = workflow("ci-retry.yml");
    assert!(retry.contains("workflows: [CI, Release]"), "{retry}");
    assert!(workflow("ci.yml").starts_with("name: CI\n"));
    assert!(workflow("release.yml").starts_with("name: Release\n"));
}

#[test]
fn the_draft_release_job_refuses_a_tag_that_has_a_release_already() {
    let release = workflow("release.yml");
    let check = release
        .find("Check that the tag has no release yet")
        .expect("the publish job checks for an existing release");
    let create = release
        .find("gh release create")
        .expect("the publish job creates the release");
    assert!(
        check < create,
        "the check runs before the release is created"
    );
}
