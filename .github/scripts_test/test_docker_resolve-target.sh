#!/bin/bash
set -euo pipefail

# Tests docker_resolve-target.sh on every image in default.docker.json: it must
# find one target, and that target and its stages must build only the platform
# asked for. Builds nothing. Non-interactive, exits 1 if a check fails. Needs
# docker buildx and jq.

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
export REGISTRY=ghcr.io/o/r VERSION=v1 TOFU_VERSION=1.0.0

check() { # check <label> <bake file> <platform> <target or empty>
  local out="$WORK/$1-${3#linux/}" target platforms
  if ! GITHUB_OUTPUT="$out" BAKE_FILE=$2 BAKE_TARGET=$4 PLATFORMS=$3 \
    bash .github/scripts/docker_resolve-target.sh > "$out.log" 2>&1; then
    echo "FAIL: $1 ($3)"; cat "$out.log"; return 1
  fi
  target=$(sed -n 's/^target=//p' "$out")
  platforms=$(PLATFORMS=$3 docker buildx bake --file "$2" "$target" --print 2>/dev/null \
    | jq -r '[.target[].platforms[]] | unique | join(",")')
  if [[ "$platforms" != "$3" ]]; then
    echo "FAIL: $1: $target builds $platforms, expected $3"; return 1
  fi
  echo "ok:   $1 ($3): $target -> $(sed -n 's/^image=//p' "$out")"
}

pids=()
while IFS='|' read -r label bake_file name; do
  for platform in linux/arm64 linux/amd64; do
    check "$label" "$bake_file" "$platform" "$name" & pids+=($!)
  done
done < <(jq -r '.[] | "\(.name // .bin)|\(."bake-file")|\(.name // "")"' .github/vars/default.docker.json)

failed=0
for pid in "${pids[@]}"; do wait "$pid" || failed=1; done
exit $failed
