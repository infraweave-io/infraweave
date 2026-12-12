#!/bin/bash
set -euo pipefail

# Setup build matrix for Docker images
# This script creates a build matrix JSON from DOCKER_IMAGES variable,
# leaving out the images whose binary FEATURES leaves out (see lib_features.sh)

# If DOCKER_IMAGES is empty or unset, use default.docker.json
if [[ -z "${DOCKER_IMAGES:-}" ]]; then
  DOCKER_IMAGES=$(cat .github/vars/default.docker.json)
fi

# If BINARIES is empty or unset, use default.binaries.json
if [[ -z "${BINARIES:-}" ]]; then
  BINARIES=$(cat .github/vars/default.binaries.json)
fi

source "$(dirname "$0")/lib_features.sh"
ALL_DOCKER_IMAGES=$DOCKER_IMAGES
DOCKER_IMAGES=$(filter_docker_images "$BINARIES" <<< "$ALL_DOCKER_IMAGES")
while IFS= read -r image; do
  if [[ -n "$image" ]]; then echo "Skipping image '$image': its binary needs features not in FEATURES='${FEATURES:-}'"; fi
done < <(dropped_entries "$ALL_DOCKER_IMAGES" "$DOCKER_IMAGES")

# Validate it's valid JSON and output
echo "$DOCKER_IMAGES" | jq '.' > /dev/null

echo "matrix=$(echo "$DOCKER_IMAGES" | jq -c '.')" >> $GITHUB_OUTPUT

echo "Docker build matrix:"
echo "$DOCKER_IMAGES" | jq '.'

