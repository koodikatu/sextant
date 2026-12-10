#!/usr/bin/env bash
# Re-runs the failed jobs of a CI or Release run when the only reason it failed is that GitHub
# never gave a job a runner. Called by .github/workflows/ci-retry.yml when a run of either
# workflow completes.
#
# GitHub sometimes has no free macOS arm64 runner. It then tries to place the job for about 15
# minutes and cancels it with the annotation "The job was not acquired by Runner of type hosted
# even after multiple attempts" (#108). Nothing was built or tested, so `CI passed` fails (see
# scripts/ci-gate.sh). A new attempt usually gets a runner, so this script asks for one, up to
# attempt 3 of the run (two automatic re-runs). "Re-run failed jobs" also re-runs every job that
# needs a failed one, such as `CI passed`, which reads the latest attempt of each job: the run
# only turns green if the re-run job passes.
#
# A Release run (#112) is handled the same way. Its macOS jobs (`package (macos-arm64)`,
# `install (macos-15)`, `install (macos-26)`) are the ones that go without a runner; the jobs
# that need them, `checksums and release notes` and `draft GitHub release`, are then skipped.
# Skipped jobs are not failures: they never ran, and the re-run runs them. That is also why a
# tag release is safe to re-run: the draft release is created only by `draft GitHub release`,
# which needs every packaging and install job, so in a run that failed only for want of a runner
# it never ran, and the re-run creates the one draft. A run in which it ran and failed has a real
# failure and is never retried. On top of that, the job refuses to create a second release for a
# tag that has one already.
#
# It never re-runs a run that:
#   - belongs to the merge queue: the queue has already removed the PR, so a re-run cannot help;
#   - failed for any other reason too: a real failure needs a fix, not a retry;
#   - has been superseded by a newer run of the same workflow, branch and event: re-running it
#     would cancel the newer run, which shares its concurrency group;
#   - is running again already, or has used up its attempts.
#
# Usage:
#   ci-retry.sh run <run-id>
#       Reads the run from the GitHub API and re-runs its failed jobs if the rules above allow
#       it. Needs GH_TOKEN and GITHUB_REPOSITORY (both set in GitHub Actions). With
#       CI_RETRY_DRY_RUN=1 it only prints the decision.
#   ci-retry.sh decide <run-json> <jobs-json> <newest-run-id>
#       Prints the decision without calling the API: `retry: <why>` or `skip: <why>`.
#       <run-json> is the run object from the API, <jobs-json> the array of its jobs (latest
#       attempt of each), each with an `annotations` array of `{"message": ...}` objects for the
#       jobs that never started; <newest-run-id> is the id of the newest run of the same
#       workflow, branch and event.
set -euo pipefail

max_attempts=3
gate_name="CI passed"
not_acquired_message="not acquired by Runner"

# A job GitHub cancelled before any runner picked it up: no runner and no steps.
jq_defs='def never_started: .status == "completed" and .conclusion == "cancelled"
  and (.runner_name // "") == "" and ((.steps // []) | length) == 0;'

usage() {
  echo "usage: $0 run <run-id> | decide <run-json> <jobs-json> <newest-run-id>" >&2
  exit 2
}

# decide <run-json> <jobs-json> <newest-run-id>: prints `retry: ...` or `skip: ...`.
decide() {
  local run=$1 jobs=$2 newest=$3
  local id event status conclusion attempt
  id=$(jq -r '.id' <<<"$run")
  event=$(jq -r '.event' <<<"$run")
  status=$(jq -r '.status' <<<"$run")
  conclusion=$(jq -r '.conclusion' <<<"$run")
  attempt=$(jq -r '.run_attempt' <<<"$run")

  if [ "$event" = "merge_group" ]; then
    echo "skip: a merge group run; the merge queue has removed the PR, add it to the queue again"
    return
  fi
  if [ "$status" != "completed" ]; then
    echo "skip: the run is $status, so someone has re-run it already"
    return
  fi
  if [ "$conclusion" != "failure" ]; then
    echo "skip: the run ended with $conclusion, not failure"
    return
  fi
  if [ "$attempt" -ge "$max_attempts" ]; then
    echo "skip: attempt $attempt of at most $max_attempts; use \"Re-run failed jobs\" by hand"
    return
  fi
  if [ "$newest" != "$id" ]; then
    echo "skip: run $newest is newer, and re-running this one would cancel it"
    return
  fi

  # Skipped jobs never ran: their `if` was false, or a job they need did not succeed, and that
  # job is in the list itself.
  local failed others
  failed=$(jq -c --arg gate "$gate_name" '[.[] | select(.name != $gate
    and .conclusion != "success" and .conclusion != "skipped")]' <<<"$jobs")
  if [ "$(jq 'length' <<<"$failed")" -eq 0 ]; then
    echo "skip: no job besides \"$gate_name\" failed"
    return
  fi
  others=$(jq -r --arg msg "$not_acquired_message" "$jq_defs"'
    [.[] | select((never_started and any(.annotations[]?; .message | contains($msg))) | not)
    | "\(.name) (\(.conclusion // .status))"] | join(", ")' <<<"$failed")
  if [ -n "$others" ]; then
    echo "skip: other jobs failed too: $others"
    return
  fi
  echo "retry: never got a runner: $(jq -r '[.[].name] | join(", ")' <<<"$failed")"
}

# run <run-id>: reads the run from the API, decides, and re-runs the failed jobs if allowed.
run() {
  local id=$1 repo=$GITHUB_REPOSITORY
  local run jobs newest branch event decision
  run=$(gh api "repos/$repo/actions/runs/$id")
  branch=$(jq -r '.head_branch' <<<"$run")
  event=$(jq -r '.event' <<<"$run")
  # Newest first. A re-run keeps its run's id, so this finds newer runs, not newer attempts.
  newest=$(gh api -X GET "repos/$repo/actions/workflows/$(jq -r '.workflow_id' <<<"$run")/runs" \
    -f branch="$branch" -f event="$event" -F per_page=1 --jq '.workflow_runs[0].id')
  jobs=$(gh api --paginate "repos/$repo/actions/runs/$id/jobs?filter=latest&per_page=100" \
    --jq '.jobs[]' | jq -cs '.')
  # Annotations only for the jobs that never started: they carry GitHub's reason.
  local annotations="{}" job_id url found
  while IFS=$'\t' read -r job_id url; do
    found=$(gh api "$url/annotations" --jq '[.[] | {message}]')
    annotations=$(jq -c --arg id "$job_id" --argjson a "$found" '. + {($id): $a}' \
      <<<"$annotations")
  done < <(jq -r "$jq_defs"' .[] | select(never_started) | "\(.id)\t\(.check_run_url)"' <<<"$jobs")
  jobs=$(jq -c --argjson a "$annotations" 'map(. + {annotations: ($a[.id | tostring] // [])})' \
    <<<"$jobs")

  decision=$(decide "$run" "$jobs" "$newest")
  echo "$decision"
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    echo "$(jq -r '.name' <<<"$run") run $id, attempt $(jq -r '.run_attempt' <<<"$run"):" \
      "$decision" >>"$GITHUB_STEP_SUMMARY"
  fi
  case $decision in
    retry:*)
      if [ -n "${CI_RETRY_DRY_RUN:-}" ]; then
        echo "CI_RETRY_DRY_RUN is set: not re-running anything."
        return
      fi
      gh api -X POST "repos/$repo/actions/runs/$id/rerun-failed-jobs" --silent
      echo "Asked GitHub to re-run the failed jobs of run $id."
      ;;
  esac
}

case ${1:-} in
  run) [ $# -eq 2 ] || usage; run "$2" ;;
  decide) [ $# -eq 4 ] || usage; decide "$2" "$3" "$4" ;;
  *) usage ;;
esac
