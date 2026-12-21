variable "REGISTRY" {}
variable "VERSION" {}
variable "PLATFORMS" {
  default = "linux/arm64"
}

# Image for `infraweave local up`: the local development server
# (internal-api-local, auth bypassed). Never deploy it.
target "internal-api-local" {
  context = "."
  dockerfile = "internal-api/Dockerfile.local.debian"
  tags = ["${REGISTRY}/internal-api-local:${VERSION}"]
  platforms = split(",", PLATFORMS)
  attest = [
    "type=provenance,mode=max",
    "type=sbom"
  ]
}

group "default" {
  targets = ["internal-api-local"]
}
