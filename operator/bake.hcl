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

target "operator-common" {
  context = "."
  dockerfile = "operator/Dockerfile.debian"
  args = {
    DISTROLESS_IMAGE = mirrored("cc-debian12:latest")
  }
}

target "operator-multiarch" {
  inherits = ["operator-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/operator:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    sbom()
  ]
}

target "operator-per-arch" {
  inherits = ["operator-common"]
  name     = "operator-${replace(item.platform, "linux/", "")}"
  matrix = {
    item = [for p in split(",", PLATFORMS) : {
      platform = p
      suffix   = replace(p, "linux/", "")
    }]
  }
  platforms  = [item.platform]
  tags       = ["${REGISTRY}/operator:${VERSION}-${item.suffix}"]
  attest = []
}

group "operator" {
  targets = ["operator-multiarch", "operator-per-arch"]
}
