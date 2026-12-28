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

target "internal-api-common" {
  context = "."
  dockerfile = "internal-api/Dockerfile.lambda.debian"
  args = {
    DISTROLESS_IMAGE = mirrored("cc-debian12:latest")
  }
}

target "internal-api-multiarch" {
  inherits = ["internal-api-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/internal-api:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    sbom()
  ]
}

target "internal-api-per-arch" {
  inherits = ["internal-api-common"]
  name     = "internal-api-${replace(item.platform, "linux/", "")}"
  matrix = {
    item = [for p in split(",", PLATFORMS) : {
      platform = p
      suffix   = replace(p, "linux/", "")
    }]
  }
  platforms  = [item.platform]
  tags       = ["${REGISTRY}/internal-api:${VERSION}-${item.suffix}"]
  attest = []
}

group "internal-api" {
  targets = ["internal-api-multiarch", "internal-api-per-arch"]
}

# What a bake that names no target builds.
group "default" {
  targets = ["internal-api"]
}
