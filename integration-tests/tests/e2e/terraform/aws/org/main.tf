terraform {
  backend "local" {}
  required_providers {
    aws = { source = "hashicorp/aws", version = ">= 6.62.0" }
  }
}

variable "central_account_id" {
  type = string
}

variable "region" {
  type = string
}

# The endpoint comes from AWS_ENDPOINT_URL; the access key selects the floci account.
provider "aws" {
  region                      = var.region
  access_key                  = var.central_account_id
  secret_key                  = "floci"
  skip_credentials_validation = true
  skip_metadata_api_check     = true
}

resource "aws_organizations_organization" "org" {
  feature_set = "ALL"
}

resource "aws_organizations_account" "workload" {
  for_each = toset(["a", "b"])

  name  = "workload-${each.key}"
  email = "workload-${each.key}@example.test"

  depends_on = [aws_organizations_organization.org]
}

output "workload_account_ids" {
  value = { for key, account in aws_organizations_account.workload : key => account.id }
}
