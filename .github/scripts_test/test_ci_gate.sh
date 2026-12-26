#!/bin/bash
set -euo pipefail

# Test script for ci_gate.sh
# Runs the gate against a stub `gh` that serves fixture jobs, and checks the
# exit code of each case. Nothing is read from GitHub.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
GATE="$REPO_ROOT/.github/scripts/ci_gate.sh"

STUB_DIR=$(mktemp -d)
trap 'rm -rf "$STUB_DIR"' EXIT

# Serves $FIXTURE through the --jq filter (the last argument), like gh does.
cat > "$STUB_DIR/gh" <<'EOF'
#!/bin/bash
[[ "$FIXTURE" == "api-error" ]] && exit 1
jq -c "${!#}" <<< "$FIXTURE"
EOF
chmod +x "$STUB_DIR/gh"

export PATH="$STUB_DIR:$PATH" GH_REPO=example/repo RUN_ID=1 GATE_RETRY_DELAY=0

failed=0

# job <name> <conclusion|null> <step count> <label>
job() {
  jq -nc --arg name "$1" --arg conclusion "$2" --argjson steps "$3" --arg label "$4" '{
    name: $name,
    status: (if $conclusion == "null" then "in_progress" else "completed" end),
    conclusion: (if $conclusion == "null" then null else $conclusion end),
    steps: [range($steps)],
    labels: [$label]
  }'
}

# check <pass|fail> <mode> <filter> <description> [job...]
check() {
  local expected="$1" mode="$2" filter="$3" description="$4" actual=pass output
  shift 4
  if [[ "${1:-}" == "api-error" ]]; then
    export FIXTURE=api-error
  else
    FIXTURE=$(printf '%s\n' "$@" | jq -sc '{jobs: .}')
    export FIXTURE
  fi
  output=$("$GATE" "$mode" "$filter" 2>&1) || actual=fail
  if [[ "$actual" == "$expected" ]]; then
    echo "✅ $mode: $description → $actual"
  else
    echo "❌ $mode: $description → $actual, expected $expected"
    echo "$output"
    failed=1
  fi
}

PR='^CI / '
REL=' / Run CI \('
OK=$(job "CI / Run CI (build) / test / lint" success 5 ubuntu-24.04-arm)
MAC="CI / Run CI (build) / build / Build (macos-arm64)"
NO_RUNNER=$(job "$MAC" cancelled 0 macos-latest)

check pass build "$PR" "all succeeded" "$OK"
check pass build "$PR" "a job skipped by design" "$OK" "$(job "CI / Release ()" skipped 0 ubuntu-slim)"
check pass build "$PR" "macOS never got a runner" "$OK" "$NO_RUNNER"
check fail build "$PR" "macOS build failed" "$OK" "$(job "$MAC" failure 8 macos-latest)"
check fail build "$PR" "macOS cancelled after it started" "$OK" "$(job "$MAC" cancelled 14 macos-latest)"
check fail build "$PR" "no macOS runner, and a Linux failure" "$NO_RUNNER" "$(job "CI / Run CI (build) / test / lint" failure 5 ubuntu-latest)"
check fail build "$PR" "Linux never got a runner" "$OK" "$(job "CI / Run CI (build) / test / lint" cancelled 0 ubuntu-latest)"
check fail build "$PR" "timed out" "$(job "$MAC" timed_out 8 macos-latest)"
check fail build "$PR" "unknown conclusion" "$(job "$MAC" abandoned 0 macos-latest)"
check fail build "$PR" "a job never completes" "$OK" "$(job "$MAC" null 0 macos-latest)"
check fail build "$PR" "no CI jobs" "$(job "Ok to Auto-merge" null 1 ubuntu-slim)"
check pass build "$PR" "the gate itself is ignored" "$OK" "$(job "Ok to Auto-merge" null 1 ubuntu-slim)"
check fail build "$PR" "API error" api-error

REL_OK=$(job "CI / Run CI (release) / test / lint" success 5 ubuntu-24.04-arm)
REL_MAC="CI / Run CI (release) / build / Build (macos-arm64)"
check pass release "$REL" "all succeeded" "$REL_OK" "$(job "$REL_MAC" success 14 macos-latest)"
check fail release "$REL" "macOS never got a runner" "$REL_OK" "$(job "$REL_MAC" cancelled 0 macos-latest)"
check fail release "$REL" "macOS build failed" "$REL_OK" "$(job "$REL_MAC" failure 8 macos-latest)"
check fail release "$REL" "a CI job was skipped" "$REL_OK" "$(job "CI / Run CI (release) / docker" skipped 0 ubuntu-latest)"
check pass release "$REL" "docs still running is ignored" "$REL_OK" "$(job "CI / Docs / build-docs" null 3 ubuntu-latest)"

check fail nonsense "$PR" "unknown mode" "$OK"

exit "$failed"
