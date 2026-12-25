#!/bin/bash
set -euo pipefail

# Publishes one image from the per-platform builds docker.yml pushed by digest.
# Builds nothing, and tags nothing until every platform has been checked.
#
#   <image>:<version>         index of all platforms, with their SBOM and provenance
#   <image>:<version>-<arch>  that platform's plain image manifest. Not an index:
#                             Lambda only runs plain manifests.
#
# Input:
#   DIGESTS_DIR  directory of {"image", "platform", "digest"} JSON files, one per platform
#   PLATFORMS    comma-separated platforms that must be there, e.g. linux/amd64,linux/arm64
#   VERSION      version; "+" becomes "-", which tags don't allow
# Outputs: image, digest (of the index).
# Writes per-arch-digests.txt, one "<sha256>  <image>" line per platform.

TAG="${VERSION//+/-}"

# manifest <reference>: its descriptor, with .manifests if it is an index
manifest() { docker buildx imagetools inspect "$1" --format '{{json .Manifest}}'; }

# platforms <manifest>: sorted, without the attestation entries (unknown/unknown)
platforms() {
  jq -r '[.manifests[]? | select(.platform.os != "unknown") | "\(.platform.os)/\(.platform.architecture)"] | sort | join(",")' <<< "$1"
}

# No files at all if the image failed to build on every platform.
shopt -s nullglob
files=("$DIGESTS_DIR"/*.json)
if [[ ${#files[@]} -eq 0 ]]; then
  echo "::error::Expected builds for $PLATFORMS, found none"
  exit 1
fi
builds=$(jq -cs 'sort_by(.platform)' "${files[@]}")
expected=$(jq -rn --arg p "$PLATFORMS" '$p | split(",") | sort | join(",")')
found=$(jq -r 'map(.platform) | join(",")' <<< "$builds")
if [[ "$found" != "$expected" ]]; then
  echo "::error::Expected builds for $expected, found $found"
  exit 1
fi
if [[ "$(jq 'map(.image) | unique | length' <<< "$builds")" -ne 1 ]]; then
  echo "::error::The builds are for different images: $builds"
  exit 1
fi
image=$(jq -r '.[0].image' <<< "$builds")

# The plain image manifest inside each build.
sources=()
arch_tags=()
: > per-arch-digests.txt
while read -r platform digest; do
  build=$(manifest "$image@$digest")
  if [[ "$(platforms "$build")" != "$platform" ]]; then
    echo "::error::$image@$digest should hold $platform, but holds \"$(platforms "$build")\""
    exit 1
  fi
  plain=$(jq -r '.manifests[] | select(.platform.os != "unknown") | .digest' <<< "$build")
  sources+=("$image@$digest")
  arch_tags+=("$image:$TAG-${platform#linux/} $plain")
  echo "${plain#sha256:}  $image" >> per-arch-digests.txt
done < <(jq -r '.[] | "\(.platform) \(.digest)"' <<< "$builds")

docker buildx imagetools create --tag "$image:$TAG" "${sources[@]}"
for entry in "${arch_tags[@]}"; do
  read -r ref plain <<< "$entry"
  docker buildx imagetools create --prefer-index=false --tag "$ref" "$image@$plain"
done

# Check what is in the registry now.
index=$(manifest "$image:$TAG")
if [[ "$(platforms "$index")" != "$expected" ]]; then
  echo "::error::$image:$TAG should hold $expected, but holds \"$(platforms "$index")\""
  exit 1
fi
for entry in "${arch_tags[@]}"; do
  read -r ref plain <<< "$entry"
  actual=$(manifest "$ref" | jq -r '.digest')
  if [[ "$actual" != "$plain" ]] || ! jq -e --arg d "$plain" 'any(.manifests[]; .digest == $d)' >/dev/null <<< "$index"; then
    echo "::error::$ref is $actual, expected $plain, which $image:$TAG must hold too"
    exit 1
  fi
done

{
  echo "image=$image"
  echo "digest=$(jq -r '.digest' <<< "$index")"
} | tee -a "$GITHUB_OUTPUT"
cat per-arch-digests.txt
