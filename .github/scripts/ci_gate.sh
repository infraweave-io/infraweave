#!/bin/bash
set -euo pipefail

# CI gate: decides from the conclusion of each job in this run whether CI is OK.
#
# Usage: ci_gate.sh <build|release> <job name regex>
#   build    every job must have succeeded or been skipped; a macOS job that
#            never got a runner is accepted with a warning
#   release  every job must have succeeded
#
# needs.<job>.result is not enough: when GitHub has no runner for a job, a
# calling job sees "abandoned", an undocumented value that says nothing about
# the other jobs. In the API that job is "cancelled" with no steps.
#
# Env: GH_TOKEN (actions: read), GH_REPO, RUN_ID.
#      GATE_RETRY_DELAY  seconds between reads (default 5)

MODE="${1:-}"
JOB_FILTER="${2:-}"

if [[ "$MODE" != "build" && "$MODE" != "release" ]] || [[ -z "$JOB_FILTER" ]]; then
  echo "::error::Usage: ci_gate.sh <build|release> <job name regex>"
  exit 1
fi

# The API can lag behind, so wait for the jobs to be reported as completed.
for attempt in 1 2 3 4 5 6; do
  jobs=$(gh api --paginate "repos/$GH_REPO/actions/runs/$RUN_ID/jobs?per_page=100" --jq '.jobs[]' \
    | jq -sc --arg filter "$JOB_FILTER" 'map(select(.name | test($filter)))')
  pending=$(jq '[.[] | select(.status != "completed")] | length' <<< "$jobs")
  if [[ "$pending" -eq 0 || "$attempt" -eq 6 ]]; then
    break
  fi
  sleep "${GATE_RETRY_DELAY:-5}"
done

if [[ "$(jq length <<< "$jobs")" -eq 0 ]]; then
  echo "::error::No jobs match '$JOB_FILTER', so CI did not run"
  exit 1
fi

results=$(jq -c --arg mode "$MODE" '
  map({
    name,
    conclusion: (.conclusion // "not completed"),
    verdict: (
      if .conclusion == "success" then "ok"
      elif $mode == "build" and .conclusion == "skipped" then "ok"
      elif $mode == "build" and .conclusion == "cancelled"
        and ((.steps // []) | length) == 0
        and any(.labels[]?; startswith("macos")) then "no-runner"
      else "fail" end)
  })' <<< "$jobs")

jq -r '.[] | "\(.verdict)\t\(.conclusion)\t\(.name)"' <<< "$results"
jq -r '.[] | select(.verdict == "no-runner")
  | "::warning::\(.name) never got a macOS runner, so it was not checked"' <<< "$results"
jq -r '.[] | select(.verdict == "fail") | "::error::\(.name): \(.conclusion)"' <<< "$results"

if jq -e 'any(.[]; .verdict == "fail")' > /dev/null <<< "$results"; then
  exit 1
fi
echo "OK ($MODE)"
