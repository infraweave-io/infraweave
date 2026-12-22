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

target "gitops-generic-common" {
  context = "."
  dockerfile = "gitops/Dockerfile.generic.debian"
  args = {
    DISTROLESS_IMAGE = mirrored("cc-debian12:latest")
  }
}

target "gitops-generic-multiarch" {
  inherits = ["gitops-generic-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/gitops-generic:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    sbom()
  ]
}

target "gitops-generic-per-arch" {
  inherits = ["gitops-generic-common"]
  name     = "gitops-generic-${replace(item.platform, "linux/", "")}"
  matrix = {
    item = [for p in split(",", PLATFORMS) : {
      platform = p
      suffix   = replace(p, "linux/", "")
    }]
  }
  platforms  = [item.platform]
  tags       = ["${REGISTRY}/gitops-generic:${VERSION}-${item.suffix}"]
  attest = []
}

group "gitops-generic" {
  targets = ["gitops-generic-multiarch", "gitops-generic-per-arch"]
}

target "gitops-aws-common" {
  context = "."
  dockerfile = "gitops/Dockerfile.lambda.debian"
  args = {
    DISTROLESS_IMAGE = mirrored("cc-debian12:latest")
  }
}

target "gitops-aws-multiarch" {
  inherits = ["gitops-aws-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/gitops-aws:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    sbom()
  ]
}

target "gitops-aws-per-arch" {
  inherits = ["gitops-aws-common"]
  name     = "gitops-aws-${replace(item.platform, "linux/", "")}"
  matrix = {
    item = [for p in split(",", PLATFORMS) : {
      platform = p
      suffix   = replace(p, "linux/", "")
    }]
  }
  platforms  = [item.platform]
  tags       = ["${REGISTRY}/gitops-aws:${VERSION}-${item.suffix}"]
  attest = []
}

group "gitops-aws" {
  targets = ["gitops-aws-multiarch", "gitops-aws-per-arch"]
}
