//! Tests for the CI scripts that decide whether a run may merge: `scripts/ci-gate.sh` (the
//! `CI passed` check) and `scripts/ci-retry.sh` (re-runs jobs that never got a runner, #108).
//! They run the real scripts with job lists shaped like the GitHub API's, so they need `bash` and
//! `jq`, as CI does.

// The helpers below are test code too: a failure to run a script should fail the test loudly.
#![allow(clippy::expect_used)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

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
    let needs = json!({"test": {"result": "success"}, "lint": {"result": "success"}});
    let mut child = Command::new("bash")
        .arg(script("ci-gate.sh"))
        .arg(needs.to_string())
        .arg("/dev/stdin")
        .env("GITHUB_EVENT_NAME", event)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("bash runs");
    let input = json!({ "jobs": jobs }).to_string();
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(input.as_bytes())
        .expect("writes the jobs");
    child.wait_with_output().expect("the gate finishes")
}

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
