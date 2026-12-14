#!/bin/bash
set -euo pipefail

# Setup build matrix
# This script creates a build matrix JSON from TARGETS and BINARIES variables

# If TARGETS is empty or unset, use default.targets.json
if [[ -z "${TARGETS:-}" ]]; then
  TARGETS=$(cat .github/vars/default.targets.json)
fi

# If BINARIES is empty or unset, use default.binaries.json
if [[ -z "${BINARIES:-}" ]]; then
  BINARIES=$(cat .github/vars/default.binaries.json)
fi

# Leave out the binaries that need features FEATURES does not select
source "$(dirname "$0")/lib_features.sh"
ALL_BINARIES=$BINARIES
BINARIES=$(filter_binaries <<< "$ALL_BINARIES")
while IFS= read -r bin; do
  if [[ -n "$bin" ]]; then echo "Skipping binary '$bin': needs features not in FEATURES='${FEATURES:-}'"; fi
done < <(dropped_entries "$ALL_BINARIES" "$BINARIES")

# Each target gets one job that runs its builds one after another in one
# target/ (and one cache), so later builds reuse the dependencies the earlier
# ones compiled:
#   - "unified" binaries (cli) are built once with every selected cloud;
#   - every other binary is built once per selected cloud it supports. A binary
#     that supports more than one cloud is named <bin>-<cloud>-<target>
#     (operator-aws-linux-amd64-musl); one of a single cloud keeps
#     <bin>-<target> (gitops-linux-amd64-musl);
#   - builds with the same features are merged, so with one cloud selected
#     there is a single cargo call, as before.
# Each build is {label, features, bins, files}: files are the artifact names
# of bins without the target.
CLOUDS=$(selected_clouds_json)
EXTRAS=$(extra_features_json)
FEATURES_KEY=$(jq -rn --argjson c "$CLOUDS" --argjson e "$EXTRAS" '$c + $e | sort | join("-")')

matrix=$(jq -cn \
  --argjson targets "$TARGETS" \
  --argjson binaries "$BINARIES" \
  --argjson clouds "$CLOUDS" \
  --argjson extras "$EXTRAS" \
  --argjson all "$ALL_CLOUDS" \
  --arg features_key "$FEATURES_KEY" "$PER_CLOUD_JQ_DEF"'
  def builds($target):
    ($binaries | map(select(.targets | index($target)))) as $bins
    | [ ($bins | map(select(.unified == true))) as $b
        | { label: "unified",
            features: (($clouds + $extras) | join(",")),
            bins: ($b | map(.bin)),
            files: ($b | map(.bin)) } ]
      + [ $clouds[] as $c
          | ($bins | map(select(.unified != true and ((.features // $all) | index($c))))) as $b
          | { label: $c,
              features: (([$c] + $extras) | join(",")),
              bins: ($b | map(.bin)),
              files: ($b | map(if per_cloud($all) then "\(.bin)-\($c)" else .bin end)) } ]
    | map(select((.bins | length) > 0))
    # Builds with the same features are one cargo call, e.g. with one cloud
    # selected the unified and the cloud build.
    | reduce .[] as $b ([];
        (map(.features) | index($b.features)) as $i
        | if $i == null then . + [$b]
          else .[$i].label += "+\($b.label)"
            | .[$i].bins += $b.bins
            | .[$i].files += $b.files
          end);

  { include: [ $targets | to_entries[] | .key as $name | .value as $t
      | { name: $name,
          rust_target: $t.rust_target,
          runner: $t.runner,
          cross: (if ($t | has("cross")) then $t.cross else true end),
          # The selected features are in the key, so a fork that changes
          # FEATURES does not restore a cache built for other features.
          cache_key: "deps-\($features_key)-\($t.rust_target)",
          builds: builds($name) }
      | select((.builds | length) > 0) ] }
')

gap=$(gap_report <<< "$ALL_BINARIES")
echo "$gap"
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
  echo "$gap" >> "$GITHUB_STEP_SUMMARY"
fi

echo "matrix=$matrix" >> "$GITHUB_OUTPUT"

echo "Build matrix:"
echo "$matrix" | jq '.'
