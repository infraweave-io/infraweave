#!/bin/bash
set -euo pipefail

# Tests for ci_setup-plan.sh, and for the DOCKER_PLATFORMS filter it uses in
# docker_setup-build-matrix.sh.
# Non-interactive, exits 1 if a check fails. Needs jq.

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
unset PLATFORMS CI_PROFILES TARGETS BINARIES PYTHON_WHEELS DOCKER_IMAGES \
  DOCKER_PLATFORMS RUNNERS RUNNER_DEFAULT PROFILE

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
leg() { out platforms | jq -c --arg leg "$1" ".[\$leg] | $2"; }
docker_platforms() { out docker_images | jq -c '[.[].platforms[]] | unique'; }
ARM='"linux-arm64":["unit","integration","e2e"]'
ALL="{$ARM,\"linux-amd64\":[],\"macos-arm64\":[]}"

run ci_setup-plan.sh PROFILE=pr
expect "pr: arm64 only" "$(legs)" "{$ARM}"
expect "pr: docker platforms" "$(docker_platforms)" '["linux/arm64"]'
expect "pr: binaries" "$(leg linux-arm64 '.binaries | del(.bins)')" \
  '{"name":"linux-arm64-musl","rust_target":"aarch64-unknown-linux-musl","runner":"ubuntu-latest","cross":true}'
expect "pr: every binary for musl" "$(leg linux-arm64 '.binaries.bins | length')" "$(jq '[.[].bin] | unique | length' .github/vars/default.docker.json)"
expect "pr: wheel" "$(leg linux-arm64 .wheel)" \
  '{"name":"linux-arm64","rust_target":"aarch64-unknown-linux-gnu","runner":"ubuntu-24.04-arm"}'
expect "pr: every image, for this platform only" "$(leg linux-arm64 '[(.images | length), (.images | map(.platforms[]) | unique)]')" \
  "[$(jq length .github/vars/default.docker.json),[\"linux/arm64\"]]"
expect "pr: docs" "$(out docs_binaries) $(out docs_wheel) $(out docs_runner)" "linux-arm64-musl linux-arm64 ubuntu-24.04-arm"

for profile in build release; do
  run ci_setup-plan.sh PROFILE=$profile
  expect "$profile: all platforms" "$(legs)" "$ALL"
  expect "$profile: docker platforms" "$(docker_platforms)" '["linux/amd64","linux/arm64"]'
  expect "$profile: macOS binaries" "$(leg macos-arm64 .binaries.bins)" '["cli"]'
done
expect "macOS leg has no images" "$(leg macos-arm64 '[.docker, .images]')" '["",[]]'

run ci_setup-plan.sh PROFILE=pr CI_PROFILES='{"pr":{"linux-arm64":["e2e"],"linux-amd64":[]}}'
expect "build-only leg" "$(legs)" '{"linux-arm64":["e2e"],"linux-amd64":[]}'
run ci_setup-plan.sh PROFILE=pr CI_PROFILES='{"pr":{"linux-arm64":["e2e"],"linux-amd64":["e2e"]}}'
expect "second test platform" "$(legs)" '{"linux-arm64":["e2e"],"linux-amd64":["e2e"]}'

run ci_setup-plan.sh PROFILE=pr RUNNERS='{"binaries:linux-arm64-musl":"big"}' RUNNER_DEFAULT=mine
expect "runner overrides" "$(leg linux-arm64 '[.binaries.runner, .wheel.runner]')" '["big","ubuntu-24.04-arm"]'
run ci_setup-plan.sh PROFILE=release RUNNER_DEFAULT=mine
expect "RUNNER_DEFAULT replaces ubuntu-latest only" "$(out platforms | jq -c 'map_values(.wheel.runner)')" \
  '{"linux-arm64":"ubuntu-24.04-arm","linux-amd64":"mine","macos-arm64":"macos-latest"}'
run ci_setup-plan.sh PROFILE=pr PLATFORMS="$(jq -c 'del(."linux-arm64".docker)' .github/vars/default.platforms.json)"
expect "no platform with images" "$(leg linux-arm64 .images) $(out docker_images)" "[] []"
expect "only the CLI without images" "$(leg linux-arm64 .binaries.bins)" '["cli"]'
run ci_setup-plan.sh PROFILE=pr DOCKER_IMAGES='[{"bin":"operator","platforms":["linux/arm64"]}]'
expect "the CLI plus what the images need" "$(leg linux-arm64 .binaries.bins)" '["cli","operator"]'
run ci_setup-plan.sh PROFILE=pr DOCKER_IMAGES='[{"bin":"cli","platforms":["linux/amd64"]}]'
expect_error "no image for the platform" "No Docker image"
run ci_setup-plan.sh PROFILE=pr RUNNERS='[]'
expect_error "RUNNERS not an object" "RUNNERS must be a JSON object"
status=0
expect "a failed lookup is the only error" "$(grep -cv '^::error::' "$WORK/log")" 0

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
for key in runner binaries wheel; do
  run ci_setup-plan.sh PROFILE=pr PLATFORMS="$(jq -c --arg key $key 'del(."linux-arm64"[$key])' .github/vars/default.platforms.json)"
  expect_error "platform without $key" "\"linux-arm64\" has no $key"
done
run ci_setup-plan.sh PROFILE=pr PLATFORMS="$(jq -c '."linux-arm64".binaries = "aarch64-unknown-linux-gnu"' .github/vars/default.platforms.json)"
expect_error "images without musl binaries" "must be for a musl target"
run ci_setup-plan.sh PROFILE=pr PLATFORMS="$(jq -c '."linux-arm64".docker = "linux/amd64"' .github/vars/default.platforms.json)"
expect_error "Docker platform of another platform" 'must be called "linux-amd64"'
for name in TARGETS BINARIES PYTHON_WHEELS; do
  run ci_setup-plan.sh PROFILE=pr $name='{}'
  expect_error "$name still set" "variable $name is no longer used"
done
run ci_setup-plan.sh PROFILE=release CI_PROFILES='{"release":{"linux-arm64":[],"linux-amd64":[]}}'
expect_error "release without macOS" 'leaves out platform "macos-arm64"'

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
