#!/bin/bash
set -euo pipefail

# Tests for ci_setup-plan.sh and for the filters it feeds: TARGET
# (binaries/wheels matrix) and DOCKER_PLATFORMS (docker matrix).
# Non-interactive, exits 1 if a check fails. Needs jq.

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
unset PLATFORMS CI_PROFILES TARGETS BINARIES PYTHON_WHEELS DOCKER_IMAGES \
  DOCKER_PLATFORMS TARGET RUNNERS RUNNER_DEFAULT PROFILE

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
export GITHUB_OUTPUT="$WORK/output"
failed=0

pass() { echo "ok:   $1"; }
fail() { echo "FAIL: $1"; failed=1; }

# run <script> [VAR=value...]: status in $status, log in $WORK/log
run() {
  local script=$1
  shift
  : > "$GITHUB_OUTPUT"
  status=0
  env "$@" bash ".github/scripts/$script" > "$WORK/log" 2>&1 || status=$?
}

out() { sed -n "s/^$1=//p" "$GITHUB_OUTPUT"; }

# expect <description> <actual> <expected>
expect() {
  if [[ $status -eq 0 && "$2" == "$3" ]]; then pass "$1"; else
    fail "$1 (exit $status)"; echo "  expected: $3"; echo "  actual:   $2"; cat "$WORK/log"
  fi
}

# expect_error <description> <text in the ::error:: line>
expect_error() {
  if [[ $status -ne 0 ]] && grep '^::error::' "$WORK/log" | grep -qF "$2"; then pass "$1"; else
    fail "$1 (exit $status)"; cat "$WORK/log"
  fi
}

legs() { out platforms | jq -c 'map_values(.suites)'; }
ARM='"linux-arm64":["unit","integration","e2e"]'
ALL="{$ARM,\"linux-amd64\":[],\"macos-arm64\":[]}"

run ci_setup-plan.sh PROFILE=pr
expect "pr: arm64 only" "$(legs)" "{$ARM}"
expect "pr: docker platforms" "$(out docker_platforms)" "linux/arm64"
expect "pr: docs" "$(out docs_binaries) $(out docs_wheel) $(out docs_runner)" "linux-arm64-musl linux-arm64 ubuntu-24.04-arm"

for profile in build release; do
  run ci_setup-plan.sh PROFILE=$profile
  expect "$profile: all platforms" "$(legs)" "$ALL"
  expect "$profile: docker platforms" "$(out docker_platforms)" "linux/arm64,linux/amd64"
done
expect "macOS leg has an empty docker platform" "$(out platforms | jq -c '."macos-arm64".docker')" '""'

run ci_setup-plan.sh PROFILE=pr CI_PROFILES='{"pr":{"linux-arm64":["e2e"],"linux-amd64":[]}}'
expect "build-only leg" "$(legs)" '{"linux-arm64":["e2e"],"linux-amd64":[]}'
run ci_setup-plan.sh PROFILE=pr CI_PROFILES='{"pr":{"linux-arm64":["e2e"],"linux-amd64":["e2e"]}}'
expect "second test platform" "$(legs)" '{"linux-arm64":["e2e"],"linux-amd64":["e2e"]}'

run ci_setup-plan.sh
expect_error "missing profile" "PROFILE is not set"
run ci_setup-plan.sh PROFILE=nope
expect_error "unknown profile" 'no profile "nope" (known: pr, build, release)'
run ci_setup-plan.sh PROFILE=amd64-e2e CI_PROFILES='{"amd64-e2e":{"linux-amd64":["e2e"]}}'
expect "custom profile" "$(legs)" '{"linux-amd64":["e2e"]}'
run ci_setup-plan.sh PROFILE=pr CI_PROFILES='{"pr":{}}'
expect_error "empty profile" "selects no platforms"
run ci_setup-plan.sh PROFILE=pr CI_PROFILES='[]'
expect_error "CI_PROFILES not an object" "CI_PROFILES must be a JSON object"
run ci_setup-plan.sh PROFILE=pr CI_PROFILES='{"pr":{"linux-arm64":[],"bsd":[]}}'
expect_error "unknown platform" '"bsd" is not in PLATFORMS'
run ci_setup-plan.sh PROFILE=pr CI_PROFILES='{"pr":{"linux-arm64":[],"bsd":[]}}' \
  PLATFORMS="$(jq -c '.bsd = ."linux-arm64"' .github/vars/default.platforms.json)"
expect_error "platform without a job" '"bsd" has no job in ci.yml'
status=0
ci=.github/workflows/ci.yml
fan_in=$(grep -A1 '^  docker-publish:' "$ci" | tail -1)
for leg in $(sed -n "s/^LEGS='\(.*\)'$/\1/p" .github/scripts/ci_setup-plan.sh | jq -r '.[]'); do
  expect "$leg: job in ci.yml passes its own entry" \
    "$(sed -n "/^  $leg:/,/^$/p" "$ci" | grep -cF "fromJson(needs.plan.outputs.platforms)['$leg']")" 2
  expect "$leg: docker-publish waits for it" "$(grep -cw -- "$leg" <<< "$fan_in")" 1
done
run ci_setup-plan.sh PROFILE=pr CI_PROFILES='{"pr":{"linux-arm64":["python"]}}'
expect_error "suite without a job" 'unknown suite "python"'
run ci_setup-plan.sh PROFILE=pr CI_PROFILES='{"pr":{"linux-arm64":"e2e"}}'
expect_error "suites not an array" "must be an array"
run ci_setup-plan.sh PROFILE=pr CI_PROFILES='{"pr":{"macos-arm64":[]}}'
expect_error "no Linux platform" "needs a Linux platform"
run ci_setup-plan.sh PROFILE=pr PYTHON_WHEELS='["linux-amd64"]'
expect_error "wheel target not built" 'wheel target "linux-arm64"'
run ci_setup-plan.sh PROFILE=pr PLATFORMS='{"linux-arm64":{"runner":"r","binaries":"nope","wheel":"linux-arm64"}}'
expect_error "unknown binaries target" 'binaries target "nope"'
run ci_setup-plan.sh PROFILE=release CI_PROFILES='{"release":{"linux-arm64":[],"linux-amd64":[]}}'
expect_error "release without macOS" 'leaves out binaries target "macos-arm64"'

names() { out matrix | jq -c '[.include[].name]'; }
run binaries_setup-build-matrix.sh
expect "binaries: all" "$(names)" '["linux-amd64-musl","linux-arm64-musl","macos-arm64"]'
run binaries_setup-build-matrix.sh TARGET=linux-arm64-musl
expect "binaries: one target" "$(names)" '["linux-arm64-musl"]'
run binaries_setup-build-matrix.sh TARGET=nope
expect_error "binaries: unknown target" 'target "nope"'
run wheels_setup-build-matrix.sh
expect "wheels: all" "$(names)" '["linux-amd64","linux-arm64","macos-arm64"]'
run wheels_setup-build-matrix.sh TARGET=linux-arm64
expect "wheels: one target, native runner" "$(out matrix | jq -c '[.include[] | .name, .runner]')" '["linux-arm64","ubuntu-24.04-arm"]'
run wheels_setup-build-matrix.sh TARGET=nope
expect_error "wheels: unknown target" 'target "nope"'

platforms() { out matrix | jq -c '[.[].platforms[]] | unique'; }
run docker_setup-build-matrix.sh
expect "docker: all" "$(platforms)" '["linux/amd64","linux/arm64"]'
images=$(out matrix | jq length)
expect "docker: every image has its own label" "$(out matrix | jq '[.[].label | select(. != null and . != "")] | unique | length')" "$images"
run docker_setup-build-matrix.sh DOCKER_PLATFORMS=linux/arm64
expect "docker: one platform" "$(platforms)" '["linux/arm64"]'
expect "docker: one platform keeps every image" "$(out matrix | jq length)" "$images"
run docker_setup-build-matrix.sh DOCKER_PLATFORMS=linux/arm64 \
  DOCKER_IMAGES='[{"name":"a","platforms":["linux/amd64"]},{"name":"b","platforms":["linux/amd64","linux/arm64"]}]'
expect "docker: image without the platform is dropped" "$(out matrix | jq -c '[.[].name]')" '["b"]'
run docker_setup-build-matrix.sh DOCKER_PLATFORMS=linux/s390x
expect_error "docker: no image left" "No Docker image"

exit $failed
