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

target "infraweave-chat-common" {
  context = "."
  dockerfile = "infraweave-chat/Dockerfile.lambda.debian"
  args = {
    LAMBDA_ADAPTER_IMAGE = mirrored("aws-lambda-adapter:1.0.0")
    DISTROLESS_IMAGE = mirrored("cc-debian12:latest")
  }
}

target "infraweave-chat-multiarch" {
  inherits = ["infraweave-chat-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/infraweave-chat:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    sbom()
  ]
}

target "infraweave-chat-per-arch" {
  inherits = ["infraweave-chat-common"]
  name     = "infraweave-chat-${replace(item.platform, "linux/", "")}"
  matrix = {
    item = [for p in split(",", PLATFORMS) : {
      platform = p
      suffix   = replace(p, "linux/", "")
    }]
  }
  platforms  = [item.platform]
  tags       = ["${REGISTRY}/infraweave-chat:${VERSION}-${item.suffix}"]
  attest = []
}

group "infraweave-chat" {
  targets = ["infraweave-chat-multiarch", "infraweave-chat-per-arch"]
}

# What a bake that names no target builds.
group "default" {
  targets = ["infraweave-chat"]
}
