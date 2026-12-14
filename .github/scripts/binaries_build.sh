#!/bin/bash
set -euo pipefail

# Build one entry of a build matrix job's "builds" (see
# binaries_setup-build-matrix.sh) and copy its binaries to release/.
#
# Env:
#   TOOL      cross or cargo
#   TARGET    Rust target triple
#   NAME      target name from TARGETS, the suffix of every file name
#   LABEL     name of the build, for the log and the summary
#   FEATURES  comma-separated features of the build
#   BINS      binaries to build, separated by spaces
#   FILES     their file names without the target, in the same order
#
# Each build overwrites target/<TARGET>/release/<bin>, so its binaries are
# copied to release/<file>-<NAME> before the next build. Appends the build's
# time to $GITHUB_STEP_SUMMARY.

: "${TOOL:?}" "${TARGET:?}" "${NAME:?}" "${LABEL:?}" "${FEATURES:?}" "${BINS:?}" "${FILES:?}"

read -r -a bins <<< "$BINS"
read -r -a files <<< "$FILES"
if [[ ${#bins[@]} -ne ${#files[@]} ]]; then
  echo "::error::BINS and FILES differ in length: '$BINS' / '$FILES'" >&2
  exit 1
fi

args=(build --release --locked --target "$TARGET" --no-default-features --features "$FEATURES")
for bin in "${bins[@]}"; do
  args+=(--bin "$bin")
done

echo "::group::$LABEL: $TOOL ${args[*]}"
start=$SECONDS
"$TOOL" "${args[@]}"
seconds=$((SECONDS - start))
echo "::endgroup::"
echo "$LABEL built in ${seconds}s"

mkdir -p release
ext=""
[[ "$TARGET" == *windows* ]] && ext=".exe"
for i in "${!bins[@]}"; do
  cp "target/$TARGET/release/${bins[$i]}$ext" "release/${files[$i]}-$NAME$ext"
done

if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
  if ! grep -q "^### Builds ($NAME)" "$GITHUB_STEP_SUMMARY" 2>/dev/null; then
    {
      echo "### Builds ($NAME)"
      echo
      echo "| Build | Features | Binaries | Seconds |"
      echo "|-------|----------|----------|--------:|"
    } >> "$GITHUB_STEP_SUMMARY"
  fi
  echo "| $LABEL | $FEATURES | $FILES | $seconds |" >> "$GITHUB_STEP_SUMMARY"
fi
