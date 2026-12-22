variable "REGISTRY" {}
variable "VERSION" {}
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

target "cli-common" {
  context = "."
  dockerfile = "cli/Dockerfile.alpine"
  args = {
    ALPINE_IMAGE = mirrored("alpine:3.20")
  }
}

target "cli-multiarch" {
  inherits = ["cli-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/cli:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    sbom()
  ]
}

target "cli-per-arch" {
  inherits = ["cli-common"]
  name     = "cli-${replace(item.platform, "linux/", "")}"
  matrix = {
    item = [for p in split(",", PLATFORMS) : {
      platform = p
      suffix   = replace(p, "linux/", "")
    }]
  }
  platforms  = [item.platform]
  tags       = ["${REGISTRY}/cli:${VERSION}-${item.suffix}"]
  attest = []
}

group "cli" {
  targets = ["cli-multiarch", "cli-per-arch"]
}
