#!/bin/bash
set -euo pipefail

# Build the list of images to mirror, written as `images=<json>` to $GITHUB_OUTPUT.
#
# - INPUT_FROM + INPUT_TO set: mirror only that image.
# - Only one of them set: error.
# - Neither set: .github/vars/default.image_mirror.json, merged with the JSON array
#   in DOCKER_IMAGE_MIRROR (entries with a matching "from" replace the default),
#   plus the OpenTofu image whose version is in .tofu-version.

VALID_REF='^[A-Za-z0-9./:_@-]+$'

INPUT_FROM="${INPUT_FROM:-}"
INPUT_TO="${INPUT_TO:-}"

if [[ -n "$INPUT_FROM" || -n "$INPUT_TO" ]]; then
  if [[ -z "$INPUT_FROM" || -z "$INPUT_TO" ]]; then
    echo "::error::Inputs 'from' and 'to' must be set together (or both left empty)"
    exit 1
  fi
  for ref in "$INPUT_FROM" "$INPUT_TO"; do
    if [[ ! "$ref" =~ $VALID_REF ]]; then
      echo "::error::Invalid image reference: $ref"
      exit 1
    fi
  done
  images=$(jq -cn --arg from "$INPUT_FROM" --arg to "$INPUT_TO" '[{from: $from, to: $to}]')
else
  default=$(cat .github/vars/default.image_mirror.json)

  tofu_version=$(tr -d '[:space:]' < .tofu-version)
  if [[ ! "$tofu_version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "::error::.tofu-version must contain a version like 1.2.3, got: '$tofu_version'"
    exit 1
  fi
  tofu=$(jq -cn --arg v "$tofu_version" \
    '[{from: ("ghcr.io/opentofu/opentofu:" + $v), to: ("opentofu:" + $v)}]')

  override="${DOCKER_IMAGE_MIRROR:-}"
  [[ -z "$override" ]] && override='[]'

  # Later sources win on a matching "from": default < tofu < DOCKER_IMAGE_MIRROR.
  images=$(jq -cn --argjson default "$default" --argjson tofu "$tofu" --argjson override "$override" '
    def merge($base; $over):
      ($over | map(.from)) as $froms
      | ($base | map(select(.from as $f | ($froms | index($f)) == null))) + $over;
    merge(merge($default; $tofu); $override)
  ')

  # Fail early on anything that isn't a plain image reference.
  bad=$(echo "$images" | jq -r --arg re "$VALID_REF" \
    '.[] | select((.from | test($re) | not) or (.to | test($re) | not)) | "\(.from) -> \(.to)"')
  if [[ -n "$bad" ]]; then
    echo "::error::Invalid image reference(s):"
    echo "$bad"
    exit 1
  fi
fi

echo "images=$images" >> "$GITHUB_OUTPUT"

echo "Images to mirror:"
echo "$images" | jq '.'
