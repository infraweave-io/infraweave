variable "REGISTRY" {}
variable "VERSION" {}

target "tofu-stage" {
  context = "."
  dockerfile = "terraform_runner/Dockerfile.tofu.alpine"
  target = "tofu"
  platforms = ["linux/arm64"]
}

target "opa-stage" {
  context = "."
  dockerfile = "terraform_runner/Dockerfile.opa.alpine"
  target = "opa"
  platforms = ["linux/arm64"]
}

target "runner" {
  context = "."
  dockerfile = "terraform_runner/Dockerfile.runner.alpine"
  contexts = {
    tofu = "target:tofu-stage"
    opa = "target:opa-stage"
  }
  tags = ["${REGISTRY}/runner:${VERSION}"]
  platforms = ["linux/arm64"]
}

group "default" {
  targets = ["runner"]
}
