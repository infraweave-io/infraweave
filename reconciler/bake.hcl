variable "REGISTRY" {}
variable "VERSION" {}
variable "PLATFORMS" {
  default = "linux/arm64"
}

target "reconciler-generic-common" {
  context = "."
  dockerfile = "reconciler/Dockerfile.generic.debian"
}

target "reconciler-generic-multiarch" {
  inherits = ["reconciler-generic-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/reconciler-generic:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    "type=sbom"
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
}

target "reconciler-aws-multiarch" {
  inherits = ["reconciler-aws-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/reconciler-aws:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    "type=sbom"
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
