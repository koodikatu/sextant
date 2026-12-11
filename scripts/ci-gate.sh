#!/usr/bin/env bash
# The `CI passed` gate, the last job of ci.yml and the one check the `main` ruleset requires.
# It fails unless every other job of the workflow run succeeded, each matrix leg on its own.
#
# `needs.<job>.result` is a single value for a whole matrix job, and it can be `success` when
# one leg was cancelled. So the gate also reads every job of the run from the GitHub API, and
# anything other than `success` (failure, cancelled, skipped, timed out, still running after the
# re-reads described below) fails it.
#
# The jobs API can lag behind the `needs` context: right after a job finishes, the API may still
# list it as running (#198). Every job the gate needs is done by the time it runs, so a job listed
# as not completed is usually a stale read. The gate then reads the jobs again, for up to three
# minutes, and only fails if a job is still not completed after the last read. The lag has been
# seen to last more than 45 seconds for a macOS leg, so the bound is generous; it costs nothing
# when the listing is current.
#
# Usage: ci-gate.sh <needs-json> [<jobs-json>...]
#   <needs-json>  the `needs` context as JSON (`toJSON(needs)` in the workflow)
#   <jobs-json>   optional: files with the run's jobs, as `{"jobs": [...]}` from the API. Read N
#                 uses the Nth file, or the last one when there are fewer files than reads, so a
#                 test can show how the listing changes between reads. Without them the jobs are
#                 fetched with `gh api`, which needs GH_TOKEN, GITHUB_REPOSITORY and GITHUB_RUN_ID
#                 (all set in GitHub Actions).
#
# Environment:
#   CI_GATE_READS       how often the jobs are read at most while a job is incomplete (default 19)
#   CI_GATE_READ_DELAY  seconds to wait between two reads (default 10)
set -euo pipefail

gate_name="CI passed"

if [ $# -lt 1 ]; then
  echo "usage: $0 <needs-json> [<jobs-json>...]" >&2
  exit 2
fi

reads=${CI_GATE_READS:-19}
read_delay=${CI_GATE_READ_DELAY:-10}
if ! [[ $reads =~ ^[1-9][0-9]*$ ]] || ! [[ $read_delay =~ ^[0-9]+$ ]]; then
  echo "CI_GATE_READS must be a positive integer and CI_GATE_READ_DELAY a whole number of" \
    "seconds" >&2
  exit 2
fi

needs_json=$1
shift
jobs_files=("$@")
failed=0

# 1. Every job the gate needs reported success (catches jobs that never started).
not_ok=$(jq -r 'to_entries[] | select(.value.result != "success") | "\(.key): \(.value.result)"' \
  <<<"$needs_json")
if [ "$(jq 'length' <<<"$needs_json")" -eq 0 ]; then
  echo "::error::the gate needs no jobs, so it would prove nothing"
  failed=1
fi
if [ -n "$not_ok" ]; then
  while IFS= read -r line; do
    echo "::error::needed job did not succeed: $line"
  done <<<"$not_ok"
  failed=1
fi

# 2. Every job of the run, each matrix leg separately, succeeded. `filter=latest` reads the
#    latest attempt of each job, so a re-run of a failed leg counts with its new result.

# Prints the jobs of the run besides the gate, as a JSON array. $1 is the number of the read.
read_jobs() {
  local jobs
  if [ ${#jobs_files[@]} -gt 0 ]; then
    local index=$(($1 - 1))
    if [ "$index" -ge ${#jobs_files[@]} ]; then
      index=$((${#jobs_files[@]} - 1))
    fi
    jobs=$(jq -c '.jobs' "${jobs_files[$index]}")
  else
    jobs=$(gh api --paginate \
      "repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID/jobs?filter=latest&per_page=100" \
      --jq '.jobs[]' | jq -cs '.')
  fi
  jq -c --arg gate "$gate_name" '[.[] | select(.name != $gate)]' <<<"$jobs"
}

read_number=1
others=$(read_jobs "$read_number")
while :; do
  unfinished=$(jq -r '[.[] | select(.status != "completed") | "\(.name): \(.status)"]
    | join(", ")' <<<"$others")
  if [ -z "$unfinished" ] || [ "$read_number" -ge "$reads" ]; then
    break
  fi
  echo "The jobs API still lists jobs as not completed ($unfinished), although every job the" \
    "gate needs is done. Reading the jobs again in ${read_delay}s (read $((read_number + 1)) of" \
    "$reads)."
  sleep "$read_delay"
  read_number=$((read_number + 1))
  others=$(read_jobs "$read_number")
done

if [ "$(jq 'length' <<<"$others")" -eq 0 ]; then
  echo "::error::found no jobs in this run besides the gate"
  failed=1
fi

# A job that GitHub cancelled because no runner ever picked it up (it has no runner and no steps)
# is a capacity problem, not a test result. It still fails the gate, because nothing was built or
# tested there, but the message says so and what to do next (see scripts/ci-retry.sh).
jq_defs='def not_acquired: .status == "completed" and .conclusion == "cancelled"
  and (.runner_name // "") == "" and ((.steps // []) | length) == 0;'
if [ "${GITHUB_EVENT_NAME:-}" = "merge_group" ]; then
  next_step="The merge queue removes the PR: add it to the queue again."
else
  next_step="CI retry re-runs it automatically, at most twice; after that, use \"Re-run failed jobs\"."
fi
starved=$(jq -r "$jq_defs"' .[] | select(not_acquired) | .name' <<<"$others")
if [ -n "$starved" ]; then
  while IFS= read -r name; do
    echo "::error::job never got a runner: $name. GitHub had no free runner for it, so nothing" \
      "was built or tested there. $next_step See \"When a job never gets a runner\" in" \
      "CONTRIBUTING.md."
  done <<<"$starved"
  failed=1
fi

bad_jobs=$(jq -r "$jq_defs"' .[] | select(.conclusion != "success" and (not_acquired | not))
  | "\(.name): \(if .status == "completed" then .conclusion else .status end)"' <<<"$others")
if [ -n "$bad_jobs" ]; then
  while IFS= read -r line; do
    echo "::error::job did not succeed: $line"
  done <<<"$bad_jobs"
  failed=1
fi

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "All $(jq 'length' <<<"$others") jobs of this run succeeded:"
jq -r '.[] | "  \(.name)"' <<<"$others"
