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
target "internal-api-local" {
  context = "."
  dockerfile = "internal-api/Dockerfile.local.debian"
  args = {
    DISTROLESS_IMAGE = mirrored("cc-debian12:latest")
  }
  tags = ["${REGISTRY}/internal-api-local:${VERSION}"]
  platforms = split(",", PLATFORMS)
  attest = [
    "type=provenance,mode=max",
    sbom()
  ]
}

group "default" {
  targets = ["internal-api-local"]
}
