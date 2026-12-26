#!/bin/bash
set -euo pipefail

# Finds what docker.yml builds for one image.
# A bake file defines a "-multiarch" target (with SBOM and provenance) and
# "-per-arch" ones, which only build_image.sh needs. CI builds the first; an
# image with a single target has just that one.
#
# Input: BAKE_FILE, BAKE_TARGET (empty: the file's default group), and the
# variables the bake file reads (REGISTRY, VERSION, PLATFORMS, ...).
# Outputs: target, and image (its repository, without a tag).

args=(--file "$BAKE_FILE")
if [[ -n "${BAKE_TARGET:-}" ]]; then
  args+=("$BAKE_TARGET")
fi

resolved=$(docker buildx bake "${args[@]}" --print | jq -c '
  [.target | to_entries[] | select(.value.tags) | {target: .key, image: (.value.tags[0] | sub(":[^:/]+$"; ""))}]
  | if length > 1 then map(select(.target | endswith("-multiarch"))) else . end')

if [[ "$(jq length <<< "$resolved")" -ne 1 ]]; then
  echo "::error file=$BAKE_FILE::Expected one tagged target, or one ending in -multiarch, for \"${BAKE_TARGET:-default}\", found: $resolved"
  exit 1
fi

jq -r '.[0] | "target=\(.target)", "image=\(.image)"' <<< "$resolved" | tee -a "$GITHUB_OUTPUT"
