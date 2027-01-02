#!/bin/bash
set -euo pipefail

# Tests the instructions that build-image/summary.sh prints for a new image.

cd "$(dirname "${BASH_SOURCE[0]}")/../.."

export IMAGE=ghcr.io/owner/repo/build
export TAG=1.2.3-0123456789abcdef
export DIGEST=sha256:aaaa
export RUST_VERSION=1.2.3
export SIZES="amd64: 2 MB, arm64: 1 MB"

fail() { echo "❌ $1"; exit 1; }

# block <language>: the contents of that code block
block() { awk -v start="\`\`\`$1" '$0 == start { on = 1; next } $0 == "```" { on = 0 } on' <<< "$summary"; }

summary=$(IS_NEW=true .github/build-image/summary.sh)

# shellcheck disable=SC2016 # GitHub fills in the ${{ }}, not the shell
container='    container: &build-image
      image: ghcr.io/owner/repo/build:1.2.3-0123456789abcdef@sha256:aaaa
      credentials:
        username: ${{ github.actor }}
        password: ${{ github.token }}
      options: --user root'
[[ "$(block yaml)" == "$container" ]] || fail "container config: $(block yaml)"
echo "✅ container config for ci.yml"

[[ "$(block bash)" == 'BUILD_IMAGE="ghcr.io/owner/repo/build:1.2.3-0123456789abcdef@sha256:aaaa"' ]] \
  || fail "build_image.sh line: $(block bash)"
echo "✅ line for build_image.sh"

grep -q "Build image: new" <<< "$summary" || fail "a new image is not announced"
summary=$(IS_NEW=false .github/build-image/summary.sh)
grep -q "Build image: unchanged" <<< "$summary" || fail "an unchanged image is not announced"
[[ "$(block yaml)" == "$container" ]] || fail "no container config for an unchanged image"
echo "✅ new and unchanged images"
