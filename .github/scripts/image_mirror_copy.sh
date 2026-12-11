#!/bin/bash
set -euo pipefail

# Copy images to GHCR one at a time (running them in parallel caused failures).
#
# Env:
#   IMAGES     JSON array of {"from", "to"} (output of image_mirror_list.sh)
#   GHCR_REPO  target prefix, e.g. ghcr.io/owner/repo (lowercase)
#
# Copies amd64 + arm64 registry-to-registry with `docker buildx imagetools create`
# (docker pull/push would only keep the runner's platform). Keeps going after a
# failure, writes a summary table, and exits non-zero if any image failed.

: "${IMAGES:?IMAGES must be set}"
: "${GHCR_REPO:?GHCR_REPO must be set}"

count=$(echo "$IMAGES" | jq 'length')
failed=0
summary="| | From | To |"$'\n'"|---|---|---|"

for ((i = 0; i < count; i++)); do
  from=$(echo "$IMAGES" | jq -r ".[$i].from")
  to=$(echo "$IMAGES" | jq -r ".[$i].to")
  target="$GHCR_REPO/$to"

  echo "::group::$from -> $target"
  if docker buildx imagetools create \
      --platform linux/amd64 \
      --platform linux/arm64 \
      --tag "$target" \
      "$from"; then
    status="✅"
  else
    status="❌"
    failed=$((failed + 1))
    echo "::error::Failed to mirror $from -> $target"
  fi
  echo "::endgroup::"

  summary+=$'\n'"| $status | \`$from\` | \`$target\` |"
done

{
  echo "## Image mirror"
  echo ""
  echo "$summary"
  echo ""
  echo "$((count - failed))/$count mirrored"
} >> "${GITHUB_STEP_SUMMARY:-/dev/null}"

echo "$((count - failed))/$count mirrored"
if ((failed > 0)); then
  exit 1
fi
