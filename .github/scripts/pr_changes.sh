#!/bin/bash
set -euo pipefail

# Decides which parts of CI a pull request needs, for ci_main_on_pr.yml.
#
# Input: the changed files on stdin, one per line. For a renamed file, both names.
# Output:
#   ci           false if only the build image changed: nothing in ci.yml uses it
#                until a later pull request names the new image
#   build_image  true if something that goes into the build image changed

ci=false
build_image=false
files=0
while IFS= read -r file; do
  files=$((files + 1))
  case "$file" in
    .github/build-image/*) build_image=true ;;
    rust-toolchain.toml) build_image=true; ci=true ;;
    *) ci=true ;;
  esac
done

# No files means that something went wrong, or an empty pull request.
if [[ $files -eq 0 ]]; then ci=true; fi

{
  echo "ci=$ci"
  echo "build_image=$build_image"
} | tee -a "$GITHUB_OUTPUT"
