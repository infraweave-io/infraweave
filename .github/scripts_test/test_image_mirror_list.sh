#!/bin/bash
set -euo pipefail

# Test script for image_mirror_list.sh
# Uses the shared github_wrapper.sh to create a temporary GITHUB_OUTPUT file,
# execute the script, and print the output
# Prompts user for which mode to test

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
ORIGINAL_SCRIPT="$REPO_ROOT/.github/scripts/image_mirror_list.sh"
WRAPPER_SCRIPT="$SCRIPT_DIR/github_wrapper.sh"

echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
echo "🪞 Image Mirror List - Local Runner"
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
echo ""
echo "Modes:"
echo "  default   - default.image_mirror.json + OpenTofu from .tofu-version"
echo "  override  - as default, with DOCKER_IMAGE_MIRROR overriding floci and adding an image"
echo "  single    - INPUT_FROM/INPUT_TO set: mirror one image"
echo "  partial   - only INPUT_FROM set (expected to fail)"
echo ""
read -r -p "Mode? [default]: " MODE
MODE=${MODE:-default}

unset DOCKER_IMAGE_MIRROR INPUT_FROM INPUT_TO

case "$MODE" in
    default)
        ;;
    override)
        export DOCKER_IMAGE_MIRROR='[
            {
                "from": "floci/floci:2.5.0",
                "to": "floci:overridden"
            },
            {
                "from": "test/image:latest",
                "to": "test-image:latest"
            }
        ]'
        ;;
    single)
        export INPUT_FROM="alpine:3.21"
        export INPUT_TO="alpine:3.21"
        ;;
    partial)
        export INPUT_FROM="alpine:3.21"
        ;;
    *)
        echo "Error: unknown mode '$MODE'"
        exit 1
        ;;
esac

echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
echo "📋 Configuration:"
echo "  MODE: $MODE"
echo "  INPUT_FROM: ${INPUT_FROM:-(not set)}"
echo "  INPUT_TO: ${INPUT_TO:-(not set)}"
if [[ -n "${DOCKER_IMAGE_MIRROR:-}" ]]; then
    echo "  DOCKER_IMAGE_MIRROR:"
    echo "$DOCKER_IMAGE_MIRROR" | jq '.'
else
    echo "  DOCKER_IMAGE_MIRROR: (not set)"
fi
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
echo ""

# Change to repository root to run the script
cd "$REPO_ROOT"

# Execute using the shared wrapper
exec "$WRAPPER_SCRIPT" "$ORIGINAL_SCRIPT"
