terraform {
  backend "local" {}
  required_providers {
    aws = { source = "hashicorp/aws", version = ">= 6.62.0" }
  }
}

variable "central_account_id" {
  type = string
}

variable "workload_account_ids" {
  description = "Member account ids from the org stage, by key (a, b)."
  type        = map(string)
}

variable "region" {
  type = string
}

variable "environment" {
  type = string
}

locals {
  projects = [
    for key, id in var.workload_account_ids : {
      project_id          = id
      name                = "workload-${key}"
      description         = "e2e workload ${key}"
      regions             = [var.region]
      github_repos_deploy = []
      github_repos_oidc   = []
    }
  ]
}

# The endpoint comes from AWS_ENDPOINT_URL; each access key selects its floci account.
provider "aws" {
  region                      = var.region
  access_key                  = var.central_account_id
  secret_key                  = "floci"
  skip_credentials_validation = true
  skip_metadata_api_check     = true
}

provider "aws" {
  alias                       = "workload_a"
  region                      = var.region
  access_key                  = var.workload_account_ids["a"]
  secret_key                  = "floci"
  skip_credentials_validation = true
  skip_metadata_api_check     = true
}

provider "aws" {
  alias                       = "workload_b"
  region                      = var.region
  access_key                  = var.workload_account_ids["b"]
  secret_key                  = "floci"
  skip_credentials_validation = true
  skip_metadata_api_check     = true
}

module "central" {
  source    = "../../../../../../terraform/aws/central"
  providers = { aws = aws }

  environment                 = var.environment
  region                      = var.region
  all_regions                 = [var.region]
  is_primary_region           = true
  enable_observability        = false
  create_github_oidc_provider = false
  deny_insecure_transport     = false # floci serves plain HTTP
  workload_account_ids        = values(var.workload_account_ids)
  all_workload_projects       = local.projects
  auth_config = {
    issuer_url = "https://issuer.example.test"
    client_id  = "e2e"
  }
}

module "workload_a" {
  source    = "../../../../../../terraform/aws/workload"
  providers = { aws = aws.workload_a }

  environment                 = var.environment
  region                      = var.region
  central_account_id          = var.central_account_id
  is_primary_region           = true
  enable_observability        = false
  create_github_oidc_provider = false
  all_workload_projects       = local.projects
  central_output              = module.central.central_output
}

module "workload_b" {
  source    = "../../../../../../terraform/aws/workload"
  providers = { aws = aws.workload_b }

  environment                 = var.environment
  region                      = var.region
  central_account_id          = var.central_account_id
  is_primary_region           = true
  enable_observability        = false
  create_github_oidc_provider = false
  all_workload_projects       = local.projects
  central_output              = module.central.central_output
}
