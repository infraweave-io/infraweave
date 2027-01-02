#!/bin/bash
set -euo pipefail

# Tests pr_changes.sh: which parts of CI a list of changed files needs.

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
out=$(mktemp)
trap 'rm -f "$out"' EXIT
export GITHUB_OUTPUT="$out"

expect() { # expect <name> <ci> <build_image> [file...]
  local name=$1 want="ci=$2 build_image=$3" got
  shift 3
  : > "$out"
  if [[ $# -gt 0 ]]; then printf '%s\n' "$@"; fi | .github/scripts/pr_changes.sh > /dev/null
  got=$(paste -sd ' ' "$out")
  if [[ "$got" != "$want" ]]; then
    echo "❌ $name: expected $want, got $got"
    exit 1
  fi
  echo "✅ $name"
}

expect "only the build image" false true \
  .github/build-image/Dockerfile .github/build-image/test/action.yml
expect "the build image and something else" true true \
  .github/build-image/Dockerfile cli/src/main.rs
expect "a new Rust version" true true rust-toolchain.toml
expect "the build image and a new Rust version" true true \
  rust-toolchain.toml .github/build-image/Dockerfile
expect "anything else" true false cli/src/main.rs .github/workflows/ci.yml
expect "a name that only looks like the build image" true false \
  .github/build-image.md docs/.github/build-image/a build_image.sh
expect "a toolchain file elsewhere" true false other/rust-toolchain.toml
expect "moved out of the build image" true true \
  .github/scripts/summary.sh .github/build-image/summary.sh
expect "no files" true false
