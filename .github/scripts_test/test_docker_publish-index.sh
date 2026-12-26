#!/bin/bash
set -euo pipefail

# Tests docker_publish-index.sh against a throwaway local registry, with builds
# pushed by digest as docker.yml does. Non-interactive, exits 1 if a check fails.
# Needs Docker, buildx and jq; removes its registry and builder afterwards.

cd "$(dirname "${BASH_SOURCE[0]}")/../.."
ROOT=$PWD
WORK=$(mktemp -d)
ID="iw-publish-test-$$"
export GITHUB_OUTPUT="$WORK/output"
cleanup() {
  docker rm -fv "$ID" >/dev/null 2>&1 || true
  docker buildx rm "$ID" >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT
failed=0
check() { if [[ "$2" == "$3" ]]; then echo "ok:   $1"; else echo "FAIL: $1"; echo "  expected: $3"; echo "  actual:   $2"; failed=1; fi; }
out() { sed -n "s/^$1=//p" "$GITHUB_OUTPUT"; }

docker run -d --name "$ID" -p 127.0.0.1::5000 registry:2 >/dev/null
PORT=$(docker port "$ID" 5000/tcp | head -1 | sed 's/.*://')
IMAGE="localhost:$PORT/test/app"
docker buildx create --name "$ID" --driver docker-container --driver-opt network=host >/dev/null
# The builder reaches the registry on the Docker host, through the same port.
mkdir "$WORK/ctx" "$WORK/digests"
printf 'FROM scratch\nARG TARGETARCH\nLABEL arch=$TARGETARCH\nCOPY f /f\n' > "$WORK/ctx/Dockerfile"
echo hi > "$WORK/ctx/f"
docker buildx inspect --bootstrap "$ID" >/dev/null 2>&1
build() { # build <arch>
  docker buildx build --builder "$ID" --platform "linux/$1" --provenance=mode=max --sbom=true \
    --output "type=image,name=$IMAGE,oci-mediatypes=true,push-by-digest=true,name-canonical=true,push=true" \
    --metadata-file "$WORK/meta-$1" "$WORK/ctx" >"$WORK/log-$1" 2>&1 || { cat "$WORK/log-$1"; return 1; }
  jq --arg i "$IMAGE" --arg p "linux/$1" '{image: $i, platform: $p, digest: ."containerimage.digest"}' \
    "$WORK/meta-$1" > "$WORK/digests/linux-$1.json"
}
build arm64 & arm64=$!
build amd64 & amd64=$!
wait "$arm64"
wait "$amd64"

publish() { # publish <version> <platforms>
  : > "$GITHUB_OUTPUT"
  status=0
  (cd "$WORK" && DIGESTS_DIR="$WORK/digests" VERSION=$1 PLATFORMS=$2 \
    bash "$ROOT/.github/scripts/docker_publish-index.sh") > "$WORK/log" 2>&1 || status=$?
}
inspect() { docker buildx imagetools inspect "$1" --format '{{json .Manifest}}'; }
tags() { curl -s "http://localhost:$PORT/v2/test/app/tags/list" | jq -c '.tags // [] | sort'; }

check "nothing tagged by the builds" "$(tags)" "[]"
publish 1.0.0 linux/amd64
check "unexpected platform fails" "$status" 1
rm -f "$WORK/spare"; mv "$WORK/digests/linux-amd64.json" "$WORK/spare"
publish 1.0.0 linux/amd64,linux/arm64
check "missing platform fails" "$status" 1
mv "$WORK/spare" "$WORK/digests/linux-amd64.json"
mv "$WORK/digests" "$WORK/digests-off"
publish 1.0.0 linux/amd64,linux/arm64
check "no builds fails" "$status $(cat "$WORK/log")" "1 ::error::Expected builds for linux/amd64,linux/arm64, found none"
mv "$WORK/digests-off" "$WORK/digests"
check "a failed publish tags nothing" "$(tags)" "[]"

publish 1.0.0-dev1+abc linux/amd64,linux/arm64
[[ $status -eq 0 ]] || cat "$WORK/log"
check "publish succeeds" "$status" 0
check "tags" "$(tags)" '["1.0.0-dev1-abc","1.0.0-dev1-abc-amd64","1.0.0-dev1-abc-arm64"]'
index=$(inspect "$IMAGE:1.0.0-dev1-abc")
check "index digest output" "$(out digest)" "$(jq -r .digest <<< "$index")"
check "index has two platforms and two attestations" \
  "$(jq -c '[.manifests[].platform | "\(.os)/\(.architecture)"] | sort' <<< "$index")" \
  '["linux/amd64","linux/arm64","unknown/unknown","unknown/unknown"]'
for arch in amd64 arm64; do
  one=$(inspect "$IMAGE:1.0.0-dev1-abc-$arch")
  check "$arch tag is a plain manifest" "$(jq -r .mediaType <<< "$one")" "application/vnd.oci.image.manifest.v1+json"
  check "$arch tag is the image in the index" "$(jq -r .digest <<< "$one")" \
    "$(jq -r --arg a "$arch" '.manifests[] | select(.platform.architecture == $a) | .digest' <<< "$index")"
done
check "checksums for both platforms" "$(grep -c "  $IMAGE\$" "$WORK/per-arch-digests.txt")" 2

mv "$WORK/digests/linux-amd64.json" "$WORK/spare"
publish 2.0.0 linux/arm64
[[ $status -eq 0 ]] || cat "$WORK/log"
check "single platform (pull request) works" "$status $(inspect "$IMAGE:2.0.0-arm64" | jq -r .mediaType)" "0 application/vnd.oci.image.manifest.v1+json"

exit $failed
