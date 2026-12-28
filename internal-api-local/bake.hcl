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

# Image for `infraweave local up`: the local development server
# (internal-api-local, auth bypassed). Never deploy it.
target "internal-api-local-common" {
  context = "."
  dockerfile = "internal-api-local/Dockerfile.debian"
  args = {
    DISTROLESS_IMAGE = mirrored("cc-debian12:latest")
  }
}

target "internal-api-local-multiarch" {
  inherits = ["internal-api-local-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/internal-api-local:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    sbom()
  ]
}

target "internal-api-local-per-arch" {
  inherits = ["internal-api-local-common"]
  name     = "internal-api-local-${replace(item.platform, "linux/", "")}"
  matrix = {
    item = [for p in split(",", PLATFORMS) : {
      platform = p
      suffix   = replace(p, "linux/", "")
    }]
  }
  platforms  = [item.platform]
  tags       = ["${REGISTRY}/internal-api-local:${VERSION}-${item.suffix}"]
  attest = []
}

group "internal-api-local" {
  targets = ["internal-api-local-multiarch", "internal-api-local-per-arch"]
}

# What a bake that names no target builds.
group "default" {
  targets = ["internal-api-local"]
}
