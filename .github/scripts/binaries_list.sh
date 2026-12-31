#!/bin/bash
set -euo pipefail

# Lists what each binaries job in ci.yml builds, and checks the configuration.
#
# Input:
#   TARGETS, BINARIES  (optional) JSON, else .github/vars/default.{targets,binaries}.json
#   JOB_TARGETS        the targets ci.yml has a job for, separated by spaces
#   REQUIRED_TARGETS   those that other jobs need, so they must have binaries
# Output: binaries, a JSON object: {"<target>": {"rust_target", "cross", "bins": [...]}}

TARGETS="${TARGETS:-$(cat .github/vars/default.targets.json)}"
BINARIES="${BINARIES:-$(cat .github/vars/default.binaries.json)}"

errors=$(jq -rn --argjson targets "$TARGETS" --argjson binaries "$BINARIES" \
  --arg jobs "$JOB_TARGETS" --arg required "$REQUIRED_TARGETS" '
  ([$binaries[].targets[]] | unique) as $used
  | ($used - ($targets | keys) | .[] | "Target \(.) is used in BINARIES but missing in TARGETS"),
    ($used - ($jobs | split(" ")) | .[] | "Target \(.) is used in BINARIES but has no job in ci.yml"),
    (($required | split(" ")) - $used | .[] | "Target \(.) has no binaries, but other jobs in ci.yml need them")
')
if [[ -n "$errors" ]]; then
  while IFS= read -r error; do echo "::error::$error"; done <<< "$errors"
  exit 1
fi

# cross defaults to true; "//" would also replace false.
jq -cn --argjson targets "$TARGETS" --argjson binaries "$BINARIES" '
  $targets | with_entries(
    .key as $name
    | .value |= {
        rust_target,
        cross: (if has("cross") then .cross else true end),
        bins: [$binaries[] | select(.targets | index([$name])) | .bin]
      }
    | select(.value.bins | length > 0))
' | sed 's/^/binaries=/' | tee -a "$GITHUB_OUTPUT"
