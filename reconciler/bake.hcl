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

target "reconciler-generic-common" {
  context = "."
  dockerfile = "reconciler/Dockerfile.generic.debian"
  args = {
    DISTROLESS_IMAGE = mirrored("cc-debian12:latest")
  }
}

target "reconciler-generic-multiarch" {
  inherits = ["reconciler-generic-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/reconciler-generic:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    sbom()
  ]
}

target "reconciler-generic-per-arch" {
  inherits = ["reconciler-generic-common"]
  name     = "reconciler-generic-${replace(item.platform, "linux/", "")}"
  matrix = {
    item = [for p in split(",", PLATFORMS) : {
      platform = p
      suffix   = replace(p, "linux/", "")
    }]
  }
  platforms  = [item.platform]
  tags       = ["${REGISTRY}/reconciler-generic:${VERSION}-${item.suffix}"]
  attest = []
}

group "reconciler-generic" {
  targets = ["reconciler-generic-multiarch", "reconciler-generic-per-arch"]
}

target "reconciler-aws-common" {
  context = "."
  dockerfile = "reconciler/Dockerfile.lambda.debian"
  args = {
    DISTROLESS_IMAGE = mirrored("cc-debian12:latest")
  }
}

target "reconciler-aws-multiarch" {
  inherits = ["reconciler-aws-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/reconciler-aws:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    sbom()
  ]
}

target "reconciler-aws-per-arch" {
  inherits = ["reconciler-aws-common"]
  name     = "reconciler-aws-${replace(item.platform, "linux/", "")}"
  matrix = {
    item = [for p in split(",", PLATFORMS) : {
      platform = p
      suffix   = replace(p, "linux/", "")
    }]
  }
  platforms  = [item.platform]
  tags       = ["${REGISTRY}/reconciler-aws:${VERSION}-${item.suffix}"]
  attest = []
}

group "reconciler-aws" {
  targets = ["reconciler-aws-multiarch", "reconciler-aws-per-arch"]
}
