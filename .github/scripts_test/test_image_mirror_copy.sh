#!/bin/bash
set -euo pipefail

# Test script for image_mirror_copy.sh
# Runs the copy script against a stub `docker` (nothing is pulled or pushed).
# The stub fails for any source image containing "fail", so you can check that
# the loop keeps going, the summary lists every image, and the exit code is 1.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
ORIGINAL_SCRIPT="$REPO_ROOT/.github/scripts/image_mirror_copy.sh"
WRAPPER_SCRIPT="$SCRIPT_DIR/github_wrapper.sh"

STUB_DIR=$(mktemp -d)
trap 'rm -rf "$STUB_DIR"' EXIT

cat > "$STUB_DIR/docker" <<'EOF'
#!/bin/bash
echo "[stub] docker $*"
# Source image is the last argument.
if [[ "${!#}" == *fail* ]]; then
    echo "[stub] simulated failure" >&2
    exit 1
fi
EOF
chmod +x "$STUB_DIR/docker"

echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
echo "🪞 Image Mirror Copy - Local Runner (stubbed docker)"
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
echo ""
read -r -p "Include a failing image? (true/false) [default: true]: " WITH_FAILURE
WITH_FAILURE=$(echo "${WITH_FAILURE:-true}" | tr '[:upper:]' '[:lower:]')

if [[ "$WITH_FAILURE" =~ ^(true|t|yes|y)$ ]]; then
    export IMAGES='[{"from":"alpine:3.20","to":"alpine:3.20"},{"from":"example/fail:1","to":"fail:1"},{"from":"rust:1-bookworm","to":"rust:1-bookworm"}]'
    echo "Expected: 2/3 mirrored, exit code 1"
else
    export IMAGES='[{"from":"alpine:3.20","to":"alpine:3.20"},{"from":"rust:1-bookworm","to":"rust:1-bookworm"}]'
    echo "Expected: 2/2 mirrored, exit code 0"
fi
export GHCR_REPO="ghcr.io/example/repo"
export PATH="$STUB_DIR:$PATH"
echo ""

cd "$REPO_ROOT"

# Not exec: the EXIT trap must still remove the stub dir.
"$WRAPPER_SCRIPT" "$ORIGINAL_SCRIPT"
