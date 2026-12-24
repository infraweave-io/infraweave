#!/bin/bash
set -euo pipefail

# Setup build matrix
# This script creates a build matrix JSON from TARGETS and BINARIES variables
# TARGET (optional) limits it to one target.

# If TARGETS is empty or unset, use default.targets.json
if [[ -z "${TARGETS:-}" ]]; then
  TARGETS=$(cat .github/vars/default.targets.json)
fi

# If BINARIES is empty or unset, use default.binaries.json
if [[ -z "${BINARIES:-}" ]]; then
  BINARIES=$(cat .github/vars/default.binaries.json)
fi

# Runner overrides (see "Runners" in .github/CI.md):
# RUNNERS["binaries:<target>"] wins, then RUNNER_DEFAULT replaces ubuntu-latest.
if [[ -z "${RUNNERS:-}" ]]; then
  RUNNERS="{}"
fi
if ! jq -e 'type == "object"' >/dev/null 2>&1 <<< "$RUNNERS"; then
  echo "::error::RUNNERS must be a JSON object, e.g. {\"binaries:linux-amd64\":\"my-runner\"}"
  exit 1
fi

matrix=$(echo 'null' | jq -c '
  {
    include: ($targets | to_entries | map(select($only == "" or .key == $only)) | map(.key as $target_name | {
      name: .key,
      rust_target: .value.rust_target,
      runner: ($runners["binaries:" + $target_name]
        // (if .value.runner == "ubuntu-latest" and $runner_default != "" then $runner_default else .value.runner end)),
      bins: [$binaries[] | select(.targets | index($target_name)) | .bin],
      cross: (if (.value | has("cross")) then .value.cross else true end)
    }) | map(select((.bins | length) > 0)))
  }
' --argjson targets "$TARGETS" --argjson binaries "$BINARIES" \
  --argjson runners "$RUNNERS" --arg runner_default "${RUNNER_DEFAULT:-}" --arg only "${TARGET:-}")

if [[ -n "${TARGET:-}" && "$(jq '.include | length' <<< "$matrix")" -eq 0 ]]; then
  echo "::error::Nothing to build for target \"$TARGET\", check TARGETS and BINARIES"
  exit 1
fi

echo "matrix=$matrix" >> $GITHUB_OUTPUT

echo "Build matrix:"
echo "$matrix" | jq '.'