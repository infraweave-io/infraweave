variable "REGISTRY" {}
variable "VERSION" {}
# OpenTofu version for the tofu stage, from .tofu-version (no default on purpose).
variable "TOFU_VERSION" {}
variable "PLATFORMS" {
  default = "linux/arm64"
}

target "tofu-stage" {
  context = "."
  dockerfile = "terraform_runner/Dockerfile.tofu.alpine"
  target = "tofu"
  args = {
    TOFU_VERSION = TOFU_VERSION
  }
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

target "runner-multiarch" {
  inherits = ["runner-common"]
  platforms = split(",", PLATFORMS)
  tags = ["${REGISTRY}/runner:${VERSION}"]
  attest = [
    "type=provenance,mode=max",
    "type=sbom"
  ]
}

target "runner-per-arch" {
  inherits = ["runner-common"]
  name     = "runner-${replace(item.platform, "linux/", "")}"
  matrix = {
    item = [for p in split(",", PLATFORMS) : {
      platform = p
      suffix   = replace(p, "linux/", "")
    }]
  }
  platforms  = [item.platform]
  tags       = ["${REGISTRY}/runner:${VERSION}-${item.suffix}"]
  attest = []
}

group "runner" {
  targets = ["runner-multiarch", "runner-per-arch"]
}

# build_image.sh bakes without naming a target.
group "default" {
  targets = ["runner"]
}
