#!/bin/bash
set -euo pipefail

# Tests binaries_list.sh with the default configuration and with broken ones.

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
export JOB_TARGETS="linux-arm64-musl linux-amd64-musl macos-arm64"
export REQUIRED_TARGETS="linux-arm64-musl linux-amd64-musl"
out=$(mktemp)
trap 'rm -f "$out"' EXIT
export GITHUB_OUTPUT="$out"

fail() { echo "❌ $1"; exit 1; }
run() { : > "$out"; bash .github/scripts/binaries_list.sh; }

expect_error() { # expect_error <message>, with TARGETS / BINARIES set by the caller
  local log
  if log=$(run); then fail "expected an error: $1"; fi
  grep -qF "$1" <<< "$log" || fail "expected \"$1\", got: $log"
  [[ ! -s "$out" ]] || fail "wrote output despite the error: $1"
  echo "✅ rejects: $1"
}

run > /dev/null
result=$(sed -n 's/^binaries=//p' "$out")
jq -e '
  keys == ["linux-amd64-musl", "linux-arm64-musl", "macos-arm64"]
  and .["macos-arm64"] == {"rust_target": "aarch64-apple-darwin", "cross": false, "bins": ["cli"]}
  and .["linux-arm64-musl"].cross == true
  and .["linux-arm64-musl"].rust_target == "aarch64-unknown-linux-musl"
  and (.["linux-arm64-musl"].bins | index("terraform_runner") != null)
' > /dev/null <<< "$result" || fail "defaults: $result"
echo "✅ defaults"

linux='"linux-arm64-musl","linux-amd64-musl"'
BINARIES="[{\"bin\":\"cli\",\"targets\":[$linux,\"nope\"]}]" \
  expect_error "Target nope is used in BINARIES but missing in TARGETS"
BINARIES="[{\"bin\":\"cli\",\"targets\":[$linux,\"linux-amd64\"]}]" \
  expect_error "Target linux-amd64 is used in BINARIES but has no job in ci.yml"
BINARIES='[{"bin":"cli","targets":["linux-arm64-musl"]}]' \
  expect_error "Target linux-amd64-musl has no binaries"

BINARIES="[{\"bin\":\"cli\",\"targets\":[$linux]}]" run > /dev/null
[[ $(sed -n 's/^binaries=//p' "$out" | jq 'has("macos-arm64")') == false ]] || fail "macOS can be left out"
echo "✅ macOS can be left out"
