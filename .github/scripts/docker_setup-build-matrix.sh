#!/bin/bash
set -euo pipefail

# Setup build matrix for Docker images
# This script creates a build matrix JSON from DOCKER_IMAGES variable
# DOCKER_PLATFORMS (optional, comma-separated) limits the platforms; images left
# with none are dropped.
# Adds a label to each image, for job and artifact names: its name, else its bin.

# If DOCKER_IMAGES is empty or unset, use default.docker.json
if [[ -z "${DOCKER_IMAGES:-}" ]]; then
  DOCKER_IMAGES=$(cat .github/vars/default.docker.json)
fi

# Validate it's valid JSON and output
echo "$DOCKER_IMAGES" | jq '.' > /dev/null

DOCKER_IMAGES=$(jq -c 'map(.label = (.name // .bin))' <<< "$DOCKER_IMAGES")

if [[ -n "${DOCKER_PLATFORMS:-}" ]]; then
  DOCKER_IMAGES=$(jq -c --arg only "$DOCKER_PLATFORMS" '
    ($only | split(",")) as $only
    | map(.platforms |= map(select(. as $p | $only | index([$p]))))
    | map(select(.platforms | length > 0))
  ' <<< "$DOCKER_IMAGES")
  if [[ "$DOCKER_IMAGES" == "[]" ]]; then
    echo "::error::No Docker image has any of the platforms $DOCKER_PLATFORMS"
    exit 1
  fi
fi

echo "matrix=$(echo "$DOCKER_IMAGES" | jq -c '.')" >> $GITHUB_OUTPUT

echo "Docker build matrix:"
echo "$DOCKER_IMAGES" | jq '.'

