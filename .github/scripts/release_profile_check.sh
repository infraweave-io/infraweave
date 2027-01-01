#!/bin/bash
set -euo pipefail

# Checks that the release profile sets an opt-level for every workspace member,
# by name. See "Release profile" in .github/CI.md.
#
# Input: MANIFEST (optional) the Cargo.toml to read the profile from, else the
#        one in the repo root. The members always come from the workspace.
# Needs: python3 3.11 or newer, to read TOML.

MANIFEST="${MANIFEST:-Cargo.toml}"

members=$(cargo metadata --no-deps --format-version 1 | jq -c '[.packages[].name]')
packages=$(python3 -I -c '
import json, sys, tomllib
with open(sys.argv[1], "rb") as f:
    print(json.dumps(tomllib.load(f).get("profile", {}).get("release", {}).get("package", {})))
' "$MANIFEST")

errors=$(jq -rn --argjson members "$members" --argjson packages "$packages" '
  ($members - ($packages | keys) | .[]
    | "Workspace member \(.) is missing. Add [profile.release.package.\(.)] with opt-level = \"s\""),
  ($packages | keys - $members | .[]
    | if . == "*" then "Remove the \"*\" entry: it also raises proc macros and build scripts to its opt-level"
      else "\(.) is not a workspace member. Remove or rename its entry" end),
  ($packages | to_entries[] | select(.key | IN($members[])) | select(.value["opt-level"] | IN("s", 3) | not)
    | "\(.key) needs opt-level = \"s\" or 3")
')
if [[ -n "$errors" ]]; then
  while IFS= read -r error; do echo "::error file=Cargo.toml::Release profile: $error"; done <<< "$errors"
  exit 1
fi
echo "The release profile lists all $(jq length <<< "$members") workspace members"
