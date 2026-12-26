#!/bin/bash
set -euo pipefail

# Setup the CI plan
# Turns PROFILE (a key of CI_PROFILES) into the platform legs ci.yml runs, and
# looks up what each leg builds. See "Platforms and profiles" in .github/CI.md.
#
# Outputs:
#   platforms         JSON object, platform name to everything its leg needs:
#                       name, runner, suites
#                       binaries  {name, rust_target, runner, cross, bins}
#                       wheel     {name, rust_target, runner}
#                       docker    Docker platform, empty if it has no images
#                       images    the images to build for it
#   docker_images     JSON array of the images to publish, each with the
#                     platforms the selected legs build
#   docs_binaries, docs_wheel, docs_runner
#                     what docs.yml uses, from the first Linux platform

if [[ -z "${PROFILE:-}" ]]; then
  echo "::error::PROFILE is not set"
  exit 1
fi

# These were folded into PLATFORMS. Don't ignore an override without a word.
for name in TARGETS BINARIES PYTHON_WHEELS; do
  if [[ -n "${!name:-}" ]]; then
    echo "::error::The repository variable $name is no longer used. Move what you need to PLATFORMS and delete it, see .github/CI.md"
    exit 1
  fi
done

# If a variable is empty or unset, use its default
PLATFORMS="${PLATFORMS:-$(cat .github/vars/default.platforms.json)}"
CI_PROFILES="${CI_PROFILES:-$(cat .github/vars/default.ci_profiles.json)}"
RUNNERS="${RUNNERS:-"{}"}"

for name in PLATFORMS CI_PROFILES RUNNERS; do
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
  --argjson platforms "$PLATFORMS" --argjson profiles "$CI_PROFILES" '
  ($profiles[$profile] // {}) as $selected
  | [ $selected | to_entries[] | select($platforms[.key])
      | $platforms[.key] + {name: .key, suites: .value} | .docker //= "" ] as $legs
  | ($legs | map(select(.binaries // "" | contains("linux"))) | first) as $docs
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
        | .name as $p
        | (("runner", "binaries", "wheel") as $key | select((.[$key] // "") == "") | "Platform \"\($p)\" has no \($key)"),
          # The Dockerfiles copy binaries/<bin>-linux-<arch>-musl.
          (select(.docker != "")
            | (select(.binaries // "" | endswith("musl") | not) | "Platform \"\($p)\" has images, so its binaries must be for a musl target"),
              (.docker | gsub("/"; "-") | select(. != $p) | "Platform \"\($p)\" must be called \"\(.)\", the Dockerfiles look for its binaries by that name"))),
      (if ($legs | length) > 0 and $docs == null then
         "Profile \"\($profile)\" needs a Linux platform, the docs are built with its binaries and wheel" else empty end),
      # A release must not silently miss artifacts.
      (if $profile == "release" then
         ($platforms | keys_unsorted) - ($selected | keys) | .[] | "Profile \"release\" leaves out platform \"\(.)\""
       else empty end)
    ] as $errors
  | {errors: $errors, platforms: ($legs | map({(.name): .}) | add // {}), docs: $docs.name,
     docker_platforms: ($legs | map(.docker | select(. != "")) | join(","))}
')

if [[ "$(jq '.errors | length' <<< "$plan")" -gt 0 ]]; then
  jq -r '.errors[] | "::error::\(.)"' <<< "$plan"
  exit 1
fi

# images <platforms>: the images for these comma-separated Docker platforms
MATRIX_OUTPUT=$(mktemp)
trap 'rm -f "$MATRIX_OUTPUT"' EXIT
images() {
  : > "$MATRIX_OUTPUT"
  DOCKER_PLATFORMS="$1" GITHUB_OUTPUT="$MATRIX_OUTPUT" \
    bash .github/scripts/docker_setup-build-matrix.sh >&2 || return 1
  sed -n 's/^matrix=//p' "$MATRIX_OUTPUT"
}

docker_images='[]'
images_by_platform='{}'
docker_platforms=$(jq -r '.docker_platforms' <<< "$plan")
if [[ -n "$docker_platforms" ]]; then
  docker_images=$(images "$docker_platforms")
  for docker in ${docker_platforms//,/ }; do
    list=$(images "$docker")
    images_by_platform=$(jq -c --arg docker "$docker" --argjson list "$list" '.[$docker] = $list' <<< "$images_by_platform")
  done
fi

# Binaries: always the CLI, plus what the images of the platform need. For Linux
# they are cross-compiled on ubuntu-latest, everything else is built natively on
# the platform's runner. Runner overrides: see "Runners" in .github/CI.md.
platforms=$(jq -c \
  --argjson images "$images_by_platform" \
  --argjson runners "$RUNNERS" --arg runner_default "${RUNNER_DEFAULT:-}" '
  def runner($key; $default):
    $runners[$key] // (if $default == "ubuntu-latest" and $runner_default != "" then $runner_default else $default end);
  .platforms | map_values(
    .runner as $native
    | (.binaries | contains("linux")) as $cross
    | (.name + (if .binaries | endswith("musl") then "-musl" else "" end)) as $binaries
    | .images = ($images[.docker] // [])
    | .binaries = {
        name: $binaries,
        rust_target: .binaries,
        runner: runner("binaries:" + $binaries; if $cross then "ubuntu-latest" else $native end),
        cross: $cross,
        bins: (["cli"] + ([.images[].bin] | unique - ["cli"]))
      }
    | .wheel = {name, rust_target: .wheel, runner: runner("wheels:" + .name; $native)})
' <<< "$plan")

docs=$(jq -c --arg docs "$(jq -r '.docs' <<< "$plan")" '.[$docs]' <<< "$platforms")

{
  echo "platforms=$platforms"
  echo "docker_images=$docker_images"
  echo "docs_binaries=$(jq -r '.binaries.name' <<< "$docs")"
  echo "docs_wheel=$(jq -r '.wheel.name' <<< "$docs")"
  echo "docs_runner=$(jq -r '.runner' <<< "$docs")"
} >> "$GITHUB_OUTPUT"

echo "CI plan ($PROFILE):"
jq '.' <<< "$platforms"
