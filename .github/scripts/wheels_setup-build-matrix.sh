#!/bin/bash
set -euo pipefail

# Setup build matrix
# This script creates a build matrix JSON from TARGETS and PYTHON_WHEELS variables

# Set default TARGETS if undefined or empty
if [[ -z "${TARGETS:-}" ]]; then
  TARGETS=$(cat .github/vars/default.targets.json)
fi

# Set default PYTHON_WHEELS if undefined or empty
if [[ -z "${PYTHON_WHEELS:-}" ]]; then
  PYTHON_WHEELS=$(cat .github/vars/default.python_wheels.json)
fi

# Runner overrides (see "Runners" in .github/CI.md):
# RUNNERS["wheels:<target>"] wins, then RUNNER_AMD64 replaces
# ubuntu-latest and RUNNER_ARM64 replaces ubuntu-24.04-arm.
if [[ -z "${RUNNERS:-}" ]]; then
  RUNNERS="{}"
fi
if ! jq -e 'type == "object"' >/dev/null 2>&1 <<< "$RUNNERS"; then
  echo "::error::RUNNERS must be a JSON object, e.g. {\"wheels:linux-amd64\":\"my-runner\"}"
  exit 1
fi

matrix=$(echo 'null' | jq -c '
  {
    include: ([$python_wheels[] | . as $target_name | $targets[$target_name] | select(. != null) | {
      name: $target_name,
      rust_target: .rust_target,
      runner: ($runners["wheels:" + $target_name]
        // (if .runner == "ubuntu-latest" and $runner_amd64 != "" then $runner_amd64
            elif .runner == "ubuntu-24.04-arm" and $runner_arm64 != "" then $runner_arm64
            else .runner end)),
    }])
  }
' --argjson targets "$TARGETS" --argjson python_wheels "$PYTHON_WHEELS" \
  --argjson runners "$RUNNERS" \
  --arg runner_amd64 "${RUNNER_AMD64:-}" --arg runner_arm64 "${RUNNER_ARM64:-}")

echo "matrix=$matrix" >> $GITHUB_OUTPUT

echo "Build matrix:"
echo "$matrix" | jq '.'