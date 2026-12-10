variable "REGISTRY" {}
variable "VERSION" {}
variable "PLATFORMS" {
  default = "linux/arm64"
}

target "operator-common" {
  context = "."
  dockerfile = "operator/Dockerfile.debian"
}

target "operator-multiarch" {
  inherits = ["operator-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/operator:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    "type=sbom"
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
