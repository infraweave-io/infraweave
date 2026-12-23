variable "REGISTRY" {}
variable "VERSION" {}
# OpenTofu version for the tofu stage, from .tofu-version (no default on purpose).
variable "TOFU_VERSION" {}
variable "PLATFORMS" {
  default = "linux/arm64"
}

# GHCR mirror to pull base images from, e.g. ghcr.io/infraweave-io/infraweave.
# Empty: use the Dockerfile defaults (upstream registries). Pull only: images
# built here are still tagged and pushed under REGISTRY.
variable "IMAGE_MIRROR" {
  default = ""
}

function "mirrored" {
  params = [image]
  result = IMAGE_MIRROR != "" ? "${IMAGE_MIRROR}/${image}" : null
}

# SBOM attestation. BuildKit pulls its scanner from Docker Hub unless told otherwise.
function "sbom" {
  params = []
  result = IMAGE_MIRROR != "" ? "type=sbom,generator=${IMAGE_MIRROR}/buildkit-syft-scanner:stable-1" : "type=sbom"
}

target "tofu-stage" {
  context = "."
  dockerfile = "terraform_runner/Dockerfile.tofu.alpine"
  target = "tofu"
  args = {
    TOFU_VERSION = TOFU_VERSION
    ALPINE_IMAGE = mirrored("alpine:3.20")
  }
  platforms = ["linux/arm64", "linux/amd64"]
}

target "opa-stage" {
  context = "."
  dockerfile = "terraform_runner/Dockerfile.opa.alpine"
  args = {
    ALPINE_IMAGE = mirrored("alpine:3.20")
  }
  target = "opa"
  platforms = ["linux/arm64", "linux/amd64"]
}

# Shortens Terraform providers' waits against a local emulator (see terraform_runner/fasttime/).
target "fasttime-stage" {
  context = "."
  dockerfile = "terraform_runner/Dockerfile.fasttime.alpine"
  target = "fasttime"
  platforms = ["linux/arm64", "linux/amd64"]
}

target "runner-common" {
  context = "."
  dockerfile = "terraform_runner/Dockerfile.runner.alpine"
  args = {
    ALPINE_IMAGE = mirrored("alpine:3.20")
  }
  contexts = {
    tofu = "target:tofu-stage"
    opa = "target:opa-stage"
    fasttime = "target:fasttime-stage"
  }
}

target "runner-multiarch" {
  inherits = ["runner-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/runner:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    sbom()
  ]
}

target "runner-per-arch" {
  inherits = ["runner-common"]
  name     = "runner-${replace(item.platform, "linux/", "")}"
  matrix = {
    item = [for p in split(",", PLATFORMS) : {
      platform = p
      suffix   = replace(p, "linux/", "")
    }]
  }
  platforms  = [item.platform]
  tags       = ["${REGISTRY}/runner:${VERSION}-${item.suffix}"]
  attest = []
}

group "runner" {
  targets = ["runner-multiarch", "runner-per-arch"]
}

# build_image.sh bakes without naming a target.
group "default" {
  targets = ["runner"]
}
