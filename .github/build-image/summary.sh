#!/bin/bash
set -euo pipefail

# Prints the job summary for a published build image: what to copy into the pull
# request that makes CI and build_image.sh use it.
#
# Input (environment):
#   IMAGE         image name without a tag, e.g. ghcr.io/owner/repo/build
#   TAG, DIGEST   of the multi-arch image
#   RUST_VERSION  the Rust version in it
#   IS_NEW        "false" if this tag was published before
#   SIZES         e.g. "amd64: 425 MB, arm64: 361 MB"

ref="$IMAGE:$TAG@$DIGEST"

if [[ "$IS_NEW" == false ]]; then
  cat <<EOF
## Build image: unchanged

This image was already published. If CI and \`build_image.sh\` name it, there is nothing to do.
EOF
else
  cat <<EOF
## Build image: new

Nothing uses this image yet. Open a pull request that changes both files below. Its CI run tests the new image.
EOF
fi

cat <<EOF

| | |
|---|---|
| Image | \`$IMAGE:$TAG\` |
| Digest | \`$DIGEST\` |
| Rust | $RUST_VERSION |
| Compressed size | $SIZES |

### 1. \`.github/workflows/ci.yml\`

Replace the \`container\` of the \`arm64-binaries\` job. \`amd64-binaries\` reuses it.

\`\`\`yaml
    container: &build-image
      image: $ref
      credentials:
        username: \${{ github.actor }}
        password: \${{ github.token }}
      options: --user root
\`\`\`

### 2. \`build_image.sh\`

Local builds must use the same image. Replace the \`BUILD_IMAGE\` line.

\`\`\`bash
BUILD_IMAGE="$ref"
\`\`\`
EOF
