variable "REGISTRY" {}
variable "VERSION" {}
variable "PLATFORMS" {
  default = "linux/arm64"
}

target "gitops-generic-common" {
  context = "."
  dockerfile = "gitops/Dockerfile.generic.debian"
}

target "gitops-generic-multiarch" {
  inherits = ["gitops-generic-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/gitops-generic:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    "type=sbom"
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
}

target "gitops-aws-multiarch" {
  inherits = ["gitops-aws-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/gitops-aws:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    "type=sbom"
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
