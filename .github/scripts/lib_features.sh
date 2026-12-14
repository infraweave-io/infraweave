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
#
# Binaries are built per cloud: "unified" ones (cli) once with every selected
# cloud, the others once per selected cloud they support. See
# binaries_setup-build-matrix.sh.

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
# FEATURES leaves out, and without the images of a "cloud" FEATURES does not
# select. $1: the unfiltered BINARIES.
filter_docker_images() {
  local features clouds
  features=$(features_json) || return 1
  clouds=$(selected_clouds_json) || return 1
  jq -c --argjson features "$features" --argjson clouds "$clouds" --argjson binaries "$1" "$_FEATURES_JQ_DEF"'
    ($binaries | map(select(selected($features) | not) | .bin)) as $dropped
    | map(select(.bin as $b | $dropped | index($b) | not))
    | map(select(.cloud == null or (.cloud as $c | $clouds | index($c))))'
}

# Every cloud feature the workspace has.
ALL_CLOUDS='["aws","azure"]'

# The selected clouds as a JSON array: the clouds in FEATURES, or every cloud
# when FEATURES is unset.
selected_clouds_json() {
  local features
  features=$(features_json) || return 1
  jq -cn --argjson f "$features" --argjson all "$ALL_CLOUDS" \
    'if $f == null then $all else [$f[] | select(. as $x | $all | index($x))] end'
}

# The features in FEATURES that are not clouds (e.g. swagger), as a JSON array.
# They go into every build.
extra_features_json() {
  local features
  features=$(features_json) || return 1
  jq -cn --argjson f "$features" --argjson all "$ALL_CLOUDS" \
    'if $f == null then [] else [$f[] | select(. as $x | $all | index($x) | not)] end'
}

# jq definition: whether a BINARIES entry is built once per cloud, as
# <bin>-<cloud>-<target>. That is every binary that is not "unified" and
# supports more than one cloud (no "features" means every cloud). A binary of a
# single cloud, e.g. gitops, keeps the name <bin>-<target>.
# shellcheck disable=SC2034 # used by the scripts that source this file
PER_CLOUD_JQ_DEF='def per_cloud($all): .unified != true and ((.features // $all) | map(select(. as $x | $all | index($x))) | length) > 1;'

# Print, as Markdown, the gap report for BINARIES (JSON array on stdin): for
# each selected cloud, the components that another cloud has a binary for and
# this cloud has not. Unified binaries serve every cloud and are left out. A
# binary's component is its "component", else its name; a binary without
# "features" supports every cloud.
gap_report() {
  local clouds
  clouds=$(selected_clouds_json) || return 1
  jq -r --argjson clouds "$clouds" --argjson all "$ALL_CLOUDS" '
    map(select(.unified != true) | {component: (.component // .bin), clouds: (.features // $all)})
    | group_by(.component)
    | map({component: .[0].component, clouds: (map(.clouds[]) | unique)}) as $components
    | "### Cloud gap report",
      "",
      "Components that another cloud has a binary for and this cloud has not.",
      "",
      "| Cloud | Missing |",
      "|-------|---------|",
      ($clouds[] as $c
        | ($components | map(select(.clouds | index($c) | not) | .component)) as $missing
        | "| \($c) | \(if ($missing | length) == 0 then "–" else ($missing | join(", ")) end) |")'
}

# Print, one per line, the entries of array $1 that are not in array $2 (by
# .name, else .bin).
dropped_entries() {
  jq -rn --argjson all "$1" --argjson kept "$2" '
    ($kept | map(.name // .bin)) as $k | $all[] | (.name // .bin) | select(. as $n | $k | index($n) | not)'
}
