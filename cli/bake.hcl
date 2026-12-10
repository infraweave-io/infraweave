variable "REGISTRY" {}
variable "VERSION" {}
variable "PLATFORMS" {
  default = "linux/arm64"
}

target "cli-common" {
  context = "."
  dockerfile = "cli/Dockerfile.alpine"
}

target "cli-multiarch" {
  inherits = ["cli-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/cli:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    "type=sbom"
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
