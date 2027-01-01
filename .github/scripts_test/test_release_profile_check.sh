#!/bin/bash
set -euo pipefail

# Tests release_profile_check.sh with the real Cargo.toml and with broken copies.

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
MANIFEST=$(mktemp)
export MANIFEST
trap 'rm -f "$MANIFEST"' EXIT

fail() { echo "❌ $1"; exit 1; }

expect_error() { # expect_error <message>, with $MANIFEST written by the caller
  local log
  if log=$(bash .github/scripts/release_profile_check.sh); then fail "expected an error: $1"; fi
  grep -qF "$1" <<< "$log" || fail "expected \"$1\", got: $log"
  [[ $(wc -l <<< "$log") -eq 1 ]] || fail "expected one error, got: $log"
  echo "✅ rejects: $1"
}

MANIFEST='' bash .github/scripts/release_profile_check.sh > /dev/null || fail "the real Cargo.toml"
echo "✅ the real Cargo.toml"

sed 's/^\[profile\.release\.package\.graph\]$/&\nopt-level = 3\n[unused]/' Cargo.toml > "$MANIFEST"
bash .github/scripts/release_profile_check.sh > /dev/null || fail "a crate can be set to 3"
echo "✅ a crate can be set to 3"

sed '/^\[profile\.release\.package\.graph\]$/,/^opt-level/d' Cargo.toml > "$MANIFEST"
expect_error "Workspace member graph is missing"

{ cat Cargo.toml; printf '\n[profile.release.package.nope]\nopt-level = "s"\n'; } > "$MANIFEST"
expect_error "nope is not a workspace member"

{ cat Cargo.toml; printf '\n[profile.release.package."*"]\nopt-level = 3\n'; } > "$MANIFEST"
expect_error 'Remove the "*" entry'

sed 's/^\[profile\.release\.package\.graph\]$/&\nopt-level = 2\n[unused]/' Cargo.toml > "$MANIFEST"
expect_error 'graph needs opt-level = "s" or 3'

sed 's/^\[profile\.release\.package\.graph\]$/&\n[unused]/' Cargo.toml > "$MANIFEST"
expect_error 'graph needs opt-level = "s" or 3'
