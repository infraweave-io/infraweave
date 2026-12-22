
# Repos allowed to assume this role via GitHub OIDC. Each entry is a repo (or a
# `repo:...:*` sub wildcard) with an optional `claims` map of EXTRA OIDC token
# claims that must also match — e.g. a GitHub repository custom property. The
# claims map is keyed by the bare JWT claim name (custom properties arrive
# prefixed with `repo_property_`, so the property "team" is the claim
# "repo_property_team") and matched with StringEquals. An entry with claims
# gets its own statement and is NOT folded into the claim-free base, so the
# repo cannot assume the role unless the claim is present (fail closed).
# AWS only exposes custom-property claims to the trust policy on GitHub
# Enterprise; elsewhere such a gated entry effectively denies the repo.
variable "oidc_allowed_github_repos" {
  type = list(object({
    repo   = string
    claims = optional(map(string), {})
  }))
  default = []
}

variable "infraweave_env" {
  type    = string
  default = "prod"
}

variable "create_github_oidc_provider" {
  type    = bool
  default = true
}

variable "permissions_boundary" {
  type    = string
  default = null
}
