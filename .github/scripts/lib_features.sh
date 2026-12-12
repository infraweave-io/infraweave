#!/bin/bash
# Filtering of BINARIES and DOCKER_IMAGES by the FEATURES variable.
# Source it; it defines functions only.
#
# FEATURES is the comma-separated list of Cargo features a fork builds with,
# e.g. "aws". binaries.yml then builds with
# `--no-default-features --features "$FEATURES"`. An entry in BINARIES may list
# the features it needs in "features"; with FEATURES set, binaries whose
# features are not all in FEATURES are left out, and so are the Docker images
# built from them. With FEATURES unset, every cloud is built and nothing is
# left out.

# FEATURES as a JSON array, or `null` when unset. Fails if FEATURES is set but
# names no feature.
features_json() {
  if [[ -z "${FEATURES:-}" ]]; then
    echo null
    return
  fi
  local json
  json=$(jq -cn --arg f "$FEATURES" '$f | split(",") | map(gsub("^\\s+|\\s+$"; "")) | map(select(. != ""))')
  if [[ "$json" == "[]" ]]; then
    echo "::error::FEATURES is set but names no feature: '${FEATURES}'" >&2
    return 1
  fi
  echo "$json"
}

# jq definition: whether an entry's "features" are all selected.
_FEATURES_JQ_DEF='def selected($features): $features == null or (((.features // []) - $features) | length == 0);'

# Print BINARIES (JSON array on stdin) without the binaries FEATURES leaves out.
filter_binaries() {
  local features
  features=$(features_json) || return 1
  jq -c --argjson features "$features" "$_FEATURES_JQ_DEF"' map(select(selected($features)))'
}

# Print DOCKER_IMAGES (JSON array on stdin) without the images whose binary
# FEATURES leaves out. $1: the unfiltered BINARIES.
filter_docker_images() {
  local features
  features=$(features_json) || return 1
  jq -c --argjson features "$features" --argjson binaries "$1" "$_FEATURES_JQ_DEF"'
    ($binaries | map(select(selected($features) | not) | .bin)) as $dropped
    | map(select(.bin as $b | $dropped | index($b) | not))'
}

# Print, one per line, the entries of array $1 that are not in array $2 (by
# .name, else .bin).
dropped_entries() {
  jq -rn --argjson all "$1" --argjson kept "$2" '
    ($kept | map(.name // .bin)) as $k | $all[] | (.name // .bin) | select(. as $n | $k | index($n) | not)'
}
