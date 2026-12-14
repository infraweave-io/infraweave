variable "REGISTRY" {}
variable "VERSION" {}
variable "PLATFORMS" {
  default = "linux/arm64"
}
variable "CLOUDS" {
  default = ["aws", "azure"]
}

target "tofu-stage" {
  context = "."
  dockerfile = "terraform_runner/Dockerfile.tofu.alpine"
  target = "tofu"
  platforms = ["linux/arm64", "linux/amd64"]
}

target "opa-stage" {
  context = "."
  dockerfile = "terraform_runner/Dockerfile.opa.alpine"
  target = "opa"
  platforms = ["linux/arm64", "linux/amd64"]
}

target "runner-common" {
  context = "."
  dockerfile = "terraform_runner/Dockerfile.runner.alpine"
  contexts = {
    tofu = "target:tofu-stage"
    opa = "target:opa-stage"
  }
}

# One image per cloud, runner-aws and runner-azure, each with the binary
# built for that cloud (binaries/<bin>-<cloud>-<os>-<arch>-musl).
target "runner-multiarch" {
  inherits  = ["runner-common"]
  matrix    = { cloud = CLOUDS }
  name      = "runner-${cloud}-multiarch"
  args      = { CLOUD = cloud }
  platforms = split(",", PLATFORMS)
  tags      = ["${REGISTRY}/runner-${cloud}:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    "type=sbom"
  ]
}

target "runner-per-arch" {
  inherits = ["runner-common"]
  matrix = {
    cloud    = CLOUDS
    platform = split(",", PLATFORMS)
  }
  name      = "runner-${cloud}-${replace(platform, "linux/", "")}"
  args      = { CLOUD = cloud }
  platforms = [platform]
  tags      = ["${REGISTRY}/runner-${cloud}:${VERSION}-${replace(platform, "linux/", "")}"]
  attest    = []
}

group "runner-aws" {
  targets = concat(["runner-aws-multiarch"], [for p in split(",", PLATFORMS) : "runner-aws-${replace(p, "linux/", "")}"])
}

group "runner-azure" {
  targets = concat(["runner-azure-multiarch"], [for p in split(",", PLATFORMS) : "runner-azure-${replace(p, "linux/", "")}"])
}
