#!/bin/bash
set -euo pipefail

# Setup the CI plan
# Turns PROFILE (a key of CI_PROFILES) into the platform legs ci.yml runs.
# See "Platforms and profiles" in .github/CI.md.
#
# Outputs:
#   platforms         JSON object, platform name to {name, runner, binaries, wheel, docker, suites}
#   docker_platforms  comma-separated Docker platforms of the selected legs
#   docs_binaries, docs_wheel, docs_runner
#                     what docs.yml uses, from the first Linux platform

if [[ -z "${PROFILE:-}" ]]; then
  echo "::error::PROFILE is not set"
  exit 1
fi

# If a variable is empty or unset, use its default file
PLATFORMS="${PLATFORMS:-$(cat .github/vars/default.platforms.json)}"
CI_PROFILES="${CI_PROFILES:-$(cat .github/vars/default.ci_profiles.json)}"
TARGETS="${TARGETS:-$(cat .github/vars/default.targets.json)}"
BINARIES="${BINARIES:-$(cat .github/vars/default.binaries.json)}"
PYTHON_WHEELS="${PYTHON_WHEELS:-$(cat .github/vars/default.python_wheels.json)}"

for name in PLATFORMS CI_PROFILES; do
  if ! jq -e 'type == "object"' >/dev/null 2>&1 <<< "${!name}"; then
    echo "::error::$name must be a JSON object"
    exit 1
  fi
done

# Suites that platform.yml has a job for. Any other name is an error, so a
# suite that nothing runs can't look like it passed.
SUITES='["unit","integration","e2e"]'

# Platforms that ci.yml has a job for. Any other would be left out silently.
LEGS='["linux-arm64","linux-amd64","macos-arm64"]'

plan=$(jq -nc \
  --arg profile "$PROFILE" --argjson suites "$SUITES" --argjson jobs "$LEGS" \
  --argjson platforms "$PLATFORMS" --argjson profiles "$CI_PROFILES" \
  --argjson targets "$TARGETS" --argjson binaries "$BINARIES" \
  --argjson wheels "$PYTHON_WHEELS" '
  ($profiles[$profile] // {}) as $selected
  | [$binaries[].targets[]] as $binary_targets
  | [ $selected | to_entries[] | select($platforms[.key])
      | $platforms[.key] + {name: .key, suites: .value} | .docker //= "" ] as $legs
  | ($legs | map(select(($targets[.wheel // ""].rust_target // "") | contains("linux"))) | first) as $docs
  | [
      (if ($profiles | has($profile) | not) then "CI_PROFILES has no profile \"\($profile)\" (known: \($profiles | keys_unsorted | join(", ")))"
       elif $selected == {} then "Profile \"\($profile)\" selects no platforms"
       else empty end),
      ($selected | to_entries[]
        | .key as $p
        | (if $platforms[$p] then empty else "Profile \"\($profile)\": platform \"\($p)\" is not in PLATFORMS" end),
          (if ($jobs | index([$p])) then empty else "Profile \"\($profile)\": platform \"\($p)\" has no job in ci.yml (known: \($jobs | join(", ")))" end),
          (if (.value | type) != "array" then "Profile \"\($profile)\": suites of \"\($p)\" must be an array"
           else (.value[] | . as $s | select($suites | index([$s]) | not)
             | "Profile \"\($profile)\": unknown suite \"\($s)\" for \"\($p)\" (known: \($suites | join(", ")))") end)),
      ($legs[]
        | (if .runner then empty else "Platform \"\(.name)\" has no runner" end),
          (.binaries as $t | if $t and $targets[$t] and ($binary_targets | index([$t])) then empty
           else "Platform \"\(.name)\": binaries target \"\($t)\" must be in TARGETS and used in BINARIES" end),
          (.wheel as $t | if $t and $targets[$t] and ($wheels | index([$t])) then empty
           else "Platform \"\(.name)\": wheel target \"\($t)\" must be in TARGETS and PYTHON_WHEELS" end)),
      (if ($legs | length) > 0 and $docs == null then
         "Profile \"\($profile)\" needs a Linux platform, the docs are built with its binaries and wheel" else empty end),
      # A release must not silently miss artifacts.
      (if $profile == "release" then
         (($binary_targets | unique) - [$legs[].binaries] | .[] | "Profile \"release\" leaves out binaries target \"\(.)\""),
         ($wheels - [$legs[].wheel] | .[] | "Profile \"release\" leaves out wheel target \"\(.)\"")
       else empty end)
    ] as $errors
  | {errors: $errors, platforms: ($legs | map({(.name): .}) | add // {}), docs: $docs,
     docker_platforms: ($legs | map(.docker | select(. != "")) | join(","))}
')

if [[ "$(jq '.errors | length' <<< "$plan")" -gt 0 ]]; then
  jq -r '.errors[] | "::error::\(.)"' <<< "$plan"
  exit 1
fi

{
  echo "platforms=$(jq -c '.platforms' <<< "$plan")"
  echo "docker_platforms=$(jq -r '.docker_platforms' <<< "$plan")"
  echo "docs_binaries=$(jq -r '.docs.binaries' <<< "$plan")"
  echo "docs_wheel=$(jq -r '.docs.wheel' <<< "$plan")"
  echo "docs_runner=$(jq -r '.docs.runner' <<< "$plan")"
} >> "$GITHUB_OUTPUT"

echo "CI plan ($PROFILE):"
jq '.' <<< "$plan"
