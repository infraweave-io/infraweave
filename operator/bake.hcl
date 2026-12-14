variable "REGISTRY" {}
variable "VERSION" {}
variable "PLATFORMS" {
  default = "linux/arm64"
}
variable "CLOUDS" {
  default = ["aws", "azure"]
}

target "operator-common" {
  context = "."
  dockerfile = "operator/Dockerfile.debian"
}

# One image per cloud, operator-aws and operator-azure, each with the binary
# built for that cloud (binaries/<bin>-<cloud>-<os>-<arch>-musl).
target "operator-multiarch" {
  inherits  = ["operator-common"]
  matrix    = { cloud = CLOUDS }
  name      = "operator-${cloud}-multiarch"
  args      = { CLOUD = cloud }
  platforms = split(",", PLATFORMS)
  tags      = ["${REGISTRY}/operator-${cloud}:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    "type=sbom"
  ]
}

target "operator-per-arch" {
  inherits = ["operator-common"]
  matrix = {
    cloud    = CLOUDS
    platform = split(",", PLATFORMS)
  }
  name      = "operator-${cloud}-${replace(platform, "linux/", "")}"
  args      = { CLOUD = cloud }
  platforms = [platform]
  tags      = ["${REGISTRY}/operator-${cloud}:${VERSION}-${replace(platform, "linux/", "")}"]
  attest    = []
}

group "operator-aws" {
  targets = concat(["operator-aws-multiarch"], [for p in split(",", PLATFORMS) : "operator-aws-${replace(p, "linux/", "")}"])
}

group "operator-azure" {
  targets = concat(["operator-azure-multiarch"], [for p in split(",", PLATFORMS) : "operator-azure-${replace(p, "linux/", "")}"])
}

