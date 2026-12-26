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

variable "internal_api_image_uri" {
  description = "Image of the internal-api Lambda, built by the harness from this checkout."
  type        = string
}

variable "reconciler_image_uri" {
  description = "Image of the reconciler Lambda, built by the harness from this checkout."
  type        = string
}

variable "runner_image_uri" {
  description = "Image of the runner task, built by the harness from this checkout; null when runner tasks are only recorded."
  type        = string
  default     = null
}

variable "runner_cpu_architecture" {
  description = "CPU architecture of runner_image_uri."
  type        = string
  default     = "ARM64"
}

variable "token_issuer_base_url" {
  description = "floci's FLOCI_BASE_URL: Cognito tokens carry <this>/<user pool id> as iss."
  type        = string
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

# The OIDC provider the web API trusts. A real install brings its own (Cognito,
# Okta, ...) and passes only its issuer and client id to the central module;
# this pool stands in for it. Users sign in with a password here (the CLI's
# browser login is out of scope); the tokens are the ones that flow would get.
resource "aws_cognito_user_pool" "users" {
  name = "infraweave-harness-${var.environment}"

  schema {
    name                = "allowed_projects"
    attribute_data_type = "String"
    mutable             = true
  }
}

resource "aws_cognito_user_pool_client" "cli" {
  name                = "infraweave-harness-cli-${var.environment}"
  user_pool_id        = aws_cognito_user_pool.users.id
  generate_secret     = false
  explicit_auth_flows = ["ALLOW_USER_PASSWORD_AUTH", "ALLOW_REFRESH_TOKEN_AUTH"]
  read_attributes     = ["email", "custom:allowed_projects"]
}

locals {
  token_issuer = "${var.token_issuer_base_url}/${aws_cognito_user_pool.users.id}"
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
    issuer_url = local.token_issuer
    client_id  = aws_cognito_user_pool_client.cli.id
  }
  internal_api_image_uri          = var.internal_api_image_uri
  internal_api_telemetry_exporter = "none"
  reconciler_image_uri            = var.reconciler_image_uri
  reconciler_telemetry_exporter   = "none"
  # Tests run the reconciler themselves, each when its deployments are due; a
  # scheduled run in between would start their checks first.
  driftcheck_schedule_expression = "rate(365 days)"
  # As an operator would configure it: one named user may publish anything;
  # users named s3-publisher-* only the s3bucket module, on the dev track.
  publish_auth_rego_policy = <<-EOT
    package infraweave.publish

    import rego.v1

    default allow := false

    verified if {
      input.identity.provider == "raw"
      input.identity.issuer == "${local.token_issuer}"
    }

    allow if {
      verified
      input.identity.claims["cognito:username"] == "publisher"
    }

    allow if {
      verified
      startswith(input.identity.claims["cognito:username"], "s3-publisher-")
      input.request.resource_type == "module"
      input.request.resource_name == "s3bucket"
      input.request.track == "dev"
    }
  EOT
}

# The provider computes the stage's invoke URL from AWS's naming; the API's
# own endpoint is the one floci answers on.
data "aws_apigatewayv2_apis" "web" {
  name          = "infraweave-webserver-api-${var.environment}"
  protocol_type = "HTTP"

  depends_on = [module.central]
}

data "aws_apigatewayv2_api" "web" {
  api_id = one(data.aws_apigatewayv2_apis.web.ids)
}

output "api_endpoint" {
  value = data.aws_apigatewayv2_api.web.api_endpoint
}

output "user_pool_id" {
  value = aws_cognito_user_pool.users.id
}

output "user_pool_client_id" {
  value = aws_cognito_user_pool_client.cli.id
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
  runner_image_uri            = var.runner_image_uri
  runner_cpu_architecture     = var.runner_cpu_architecture
  runner_telemetry_exporter   = "none"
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
  runner_image_uri            = var.runner_image_uri
  runner_cpu_architecture     = var.runner_cpu_architecture
  runner_telemetry_exporter   = "none"
}
