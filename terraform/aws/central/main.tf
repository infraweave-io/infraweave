locals {
  central_account_id = data.aws_caller_identity.current.account_id
  organization_id    = data.aws_organizations_organization.current_org.id

  resolved_auth_config = var.auth_config

  dynamodb_table_names = {
    events         = "Events-${local.central_account_id}-${var.region}-${var.environment}",
    modules        = "Modules-${local.central_account_id}-${var.region}-${var.environment}",
    policies       = "Policies-${local.central_account_id}-${var.region}-${var.environment}",
    change_records = "ChangeRecords-${local.central_account_id}-${var.region}-${var.environment}",
    deployments    = "Deployments-${local.central_account_id}-${var.region}-${var.environment}",
    tf_locks       = "TerraformStateDynamoDBLocks-${var.region}-${var.environment}",
  }

  bucket_names = {
    modules        = "tf-modules-${local.central_account_id}-${var.region}-${var.environment}",
    policies       = "tf-policies-${local.central_account_id}-${var.region}-${var.environment}",
    change_records = "tf-change-records-${local.central_account_id}-${var.region}-${var.environment}",
    tf_state       = "tf-state-${local.central_account_id}-${var.region}-${var.environment}",
    tf_providers   = "tf-providers-${local.central_account_id}-${var.region}-${var.environment}",
  }

  notification_topic_arn = "arn:aws:sns:${var.region}:${local.central_account_id}:infraweave-${var.environment}"

  runner_workload_role_name = "infraweave-${var.environment}-workload-assume-role-runner"
  runner_workload_role_arn  = "arn:aws:iam::${local.central_account_id}:role/${local.runner_workload_role_name}"
  direct_runner_role_arn    = "arn:aws:iam::*:role/ecs-infraweave-${var.environment}-service-role"

  reconciler_workload_role_name = "infraweave-${var.environment}-workload-assume-role-reconciler"
  reconciler_workload_role_arn  = "arn:aws:iam::${local.central_account_id}:role/${local.reconciler_workload_role_name}"

  api_workload_role_name = "infraweave-${var.environment}-workload-assume-role-api"
  api_workload_role_arn  = "arn:aws:iam::${local.central_account_id}:role/${local.api_workload_role_name}"

  api_publish_role_name = "infraweave-${var.environment}-publish-assume-role-api"
  api_publish_role_arn  = "arn:aws:iam::${local.central_account_id}:role/${local.api_publish_role_name}"

  image_version = "v0.0.94-rc.1-arm64"

  webhook_image = "infraweave/gitops-aws@sha256:418528ebe674e539d8d52e410a86e4eec347c5740a7f83dda5096f051c2e4345"
  chat_image    = "infraweave/infraweave-chat@sha256:e98a62a25dcec1afca1ce2c626a4ecf3c4605645a9c3d784c5c450e6bd359b8b"

  pull_through_ecr  = "infraweave-ecr-public"
  webhook_image_uri = "${data.aws_caller_identity.current.account_id}.dkr.ecr.${var.region}.amazonaws.com/${local.pull_through_ecr}/${local.webhook_image}"
  chat_image_uri    = "${data.aws_caller_identity.current.account_id}.dkr.ecr.${var.region}.amazonaws.com/${local.pull_through_ecr}/${local.chat_image}"

  chat_lambda_function_name = "infraweave-chat-${var.environment}"

  # One secret for every region: CloudFront sends a single value to whichever
  # regional API answers. Generated in the primary region, read from SSM elsewhere.
  api_origin_verify_shared = var.api_origin_verify != "off"
  api_origin_verify_secret = !local.api_origin_verify_shared ? "" : (
    var.is_primary_region ? random_password.api_origin_verify[0].result : data.aws_ssm_parameter.api_origin_verify[0].value
  )
  api_origin_verify_parameter_name = "/infraweave/${var.environment}/api-origin-verify-secret"

  api_origin_verify_enforce = var.api_origin_verify == "enforce"

  # One access table for every region (policies and user entitlements), in
  # the primary region only, so the region is explicit everywhere it is used.
  access_table_name   = "infraweave-access-${var.environment}"
  access_table_region = var.is_primary_region ? var.region : (var.primary_region == null ? "" : var.primary_region)
}

# Sent by the frontend CloudFront proxy, required by the API Lambda, so requests
# that skip CloudFront and its WAF are rejected.
# Rotate by going back to api_origin_verify = "send" before replacing it.
resource "random_password" "api_origin_verify" {
  count = local.api_origin_verify_shared && var.is_primary_region ? 1 : 0

  length  = 48
  special = false
}

# Shares the primary region's secret with the other regions' APIs.
resource "aws_ssm_parameter" "api_origin_verify" {
  count = local.api_origin_verify_shared && var.is_primary_region ? 1 : 0

  name        = local.api_origin_verify_parameter_name
  description = "Secret the frontend CloudFront proxy sends to the InfraWeave web API (x-origin-verify)"
  type        = "SecureString"
  value       = random_password.api_origin_verify[0].result

  region = var.region
}

# Requires the primary region to have been applied first.
data "aws_ssm_parameter" "api_origin_verify" {
  count = local.api_origin_verify_shared && !var.is_primary_region ? 1 : 0

  name            = local.api_origin_verify_parameter_name
  with_decryption = true

  region = var.primary_region

  lifecycle {
    precondition {
      condition     = var.primary_region != null
      error_message = "primary_region must be set when the web API runs outside the primary region with api_origin_verify enabled."
    }
  }
}


data "aws_organizations_organization" "current_org" {}

module "webhook" {
  count = var.enable_webhook_processor ? 1 : 0

  source = "./webhook"

  infraweave_env                    = var.environment
  region                            = var.region
  all_workload_projects             = var.all_workload_projects
  enable_webhook_processor_endpoint = var.enable_webhook_processor_endpoint
  config_table_name                 = aws_dynamodb_resource_policy.config.id
  webhook_image_uri                 = local.webhook_image_uri

  providers = {
    aws = aws
  }
}

module "oidc" {
  count  = length(var.oidc_allowed_github_repos) > 0 && var.create_github_oidc_provider ? 1 : 0
  source = "./oidc"

  infraweave_env              = var.environment
  create_github_oidc_provider = var.create_github_oidc_provider
  oidc_allowed_github_repos   = var.oidc_allowed_github_repos

  providers = {
    aws = aws
  }
}

output "webhook_endpoint" {
  value = var.enable_webhook_processor && var.enable_webhook_processor_endpoint ? "${module.webhook[0].webhook_endpoint}" : null
}

output "oidc_role_arn" {
  value = var.create_github_oidc_provider ? module.oidc[0].oidc_role_arn : null
}

# ── Frontend hosting (opt-in) ────────────────────────────────────────────────
# S3 + CloudFront for the web frontend, optionally proxying /api/* to the API
# Gateway of this region. Create it in one region only (the primary one).
module "frontend_hosting" {
  count  = var.enable_frontend_hosting ? 1 : 0
  source = "./frontend-hosting"

  environment                 = var.environment
  region                      = var.region
  account_id                  = local.central_account_id
  domain_name                 = var.frontend_domain_name
  acm_certificate_arn         = var.frontend_acm_certificate_arn
  oidc_allowed_github_repos   = var.frontend_github_repos
  create_github_oidc_provider = var.create_github_oidc_provider
  enable_waf                  = var.frontend_enable_waf
  waf_allowed_ip_cidrs        = var.frontend_waf_allowed_ip_cidrs
  enable_api_proxy            = var.frontend_enable_api_proxy
  api_gateway_url             = try(coalesce(module.api_gw[0].custom_domain_origin_url, module.api_gw[0].api_gateway_url), null)
  api_forward_host_header     = var.api_custom_domain_name != null
  api_origin_verify_secret    = local.api_origin_verify_secret == "" ? null : local.api_origin_verify_secret
  waf_rate_limit              = var.frontend_waf_rate_limit
  waf_ci_allowed_ip_cidrs     = var.frontend_waf_ci_allowed_ip_cidrs
  waf_ci_header_values        = var.frontend_waf_ci_header_values

  providers = {
    aws = aws
  }
}

module "reconciler" {
  source = "./reconciler"

  environment                    = var.environment
  region                         = var.region
  account_id                     = local.central_account_id
  is_primary_region              = var.is_primary_region
  events_table_name              = resource.aws_dynamodb_table.events.name
  modules_table_name             = resource.aws_dynamodb_table.modules.name
  deployments_table_name         = resource.aws_dynamodb_table.deployments.name
  policies_table_name            = resource.aws_dynamodb_table.policies.name
  change_records_table_name      = resource.aws_dynamodb_table.change_records.name
  config_table_name              = resource.aws_dynamodb_table.config.name
  modules_s3_bucket              = resource.aws_s3_bucket.modules_bucket.bucket
  policies_s3_bucket             = resource.aws_s3_bucket.policies_bucket.bucket
  change_records_s3_bucket       = resource.aws_s3_bucket.change_records_bucket.bucket
  workload_role_arn              = local.reconciler_workload_role_arn
  workload_account_ids           = local.workload_account_ids
  reconciler_image_uri           = var.reconciler_image_uri
  driftcheck_schedule_expression = var.driftcheck_schedule_expression
  telemetry_exporter             = var.reconciler_telemetry_exporter
  telemetry_environment          = var.telemetry_environment
}

module "api" {
  source = "./api"

  environment                      = var.environment
  region                           = var.region
  account_id                       = local.central_account_id
  events_table_name                = resource.aws_dynamodb_table.events.name
  modules_table_name               = resource.aws_dynamodb_table.modules.name
  deployments_table_name           = resource.aws_dynamodb_table.deployments.name
  policies_table_name              = resource.aws_dynamodb_table.policies.name
  change_records_table_name        = resource.aws_dynamodb_table.change_records.name
  config_table_name                = resource.aws_dynamodb_table.config.name
  access_table_name                = local.access_table_name
  access_table_region              = local.access_table_region
  modules_s3_bucket                = resource.aws_s3_bucket.modules_bucket.bucket
  policies_s3_bucket               = resource.aws_s3_bucket.policies_bucket.bucket
  change_records_s3_bucket         = resource.aws_s3_bucket.change_records_bucket.bucket
  providers_s3_bucket              = resource.aws_s3_bucket.providers_bucket.bucket
  central_account_id               = local.central_account_id
  notification_topic_arn           = local.notification_topic_arn
  is_primary_region                = var.is_primary_region
  workload_role_arn                = local.api_workload_role_arn
  publish_role_arn                 = local.api_publish_role_arn
  workload_account_ids             = local.workload_account_ids
  workload_log_read_role_arns      = local.workload_log_read_role_arns
  workload_runner_launch_role_arns = local.workload_runner_launch_role_arns
  telemetry_exporter               = var.internal_api_telemetry_exporter
  telemetry_environment            = var.telemetry_environment
  internal_api_image_uri           = var.internal_api_image_uri
  scope_enforcement                = var.api_scope_enforcement
  project_access                   = var.api_project_access
  webserver_memory_size            = var.api_lambda_memory_size

  # Only once enforced; until then the API does not check it.
  api_origin_verify_secret = local.api_origin_verify_enforce ? local.api_origin_verify_secret : ""

  m2m_bridge_client_id                    = var.m2m_bridge_client_id
  m2m_bridge_client_secret_parameter_name = var.m2m_bridge_client_secret_parameter_name
  auth_exchange_trusted_issuers           = var.auth_exchange_trusted_issuers

  user_pool_id      = try(local.resolved_auth_config.user_pool_id, "")
  cognito_client_id = try(local.resolved_auth_config.client_id, "")
  cognito_domain    = try(local.resolved_auth_config.issuer_url, "")
  # ecs_cluster       = "terraform-ecs-cluster-${var.environment}"
}

module "api_chat" {
  source = "./api-chat"

  count = var.enable_chat ? 1 : 0

  environment               = var.environment
  region                    = var.region
  account_id                = local.central_account_id
  is_primary_region         = var.is_primary_region
  api_gateway_invoke_url    = var.enable_api_gw ? module.api_gw[0].api_gateway_url : var.chat_api_endpoint
  api_gateway_execution_arn = var.enable_api_gw ? module.api_gw[0].api_gateway_execution_arn : ""
  allow_api_gateway_invoke  = var.enable_api_gw
  chat_image_uri            = local.chat_image_uri
  bedrock_model_id          = var.chat_bedrock_model_id
  telemetry_exporter        = var.telemetry_exporter
  telemetry_environment     = var.telemetry_environment
}

moved {
  from = module.api_chat
  to   = module.api_chat[0]
}

module "api_gw" {
  source = "./api-gateway"

  count = var.enable_api_gw ? 1 : 0

  environment               = var.environment
  region                    = var.region
  account_id                = local.central_account_id
  events_table_name         = resource.aws_dynamodb_table.events.name
  modules_table_name        = resource.aws_dynamodb_table.modules.name
  deployments_table_name    = resource.aws_dynamodb_table.deployments.name
  policies_table_name       = resource.aws_dynamodb_table.policies.name
  change_records_table_name = resource.aws_dynamodb_table.change_records.name
  config_table_name         = resource.aws_dynamodb_table.config.name
  modules_s3_bucket         = resource.aws_s3_bucket.modules_bucket.bucket
  policies_s3_bucket        = resource.aws_s3_bucket.policies_bucket.bucket
  change_records_s3_bucket  = resource.aws_s3_bucket.change_records_bucket.bucket
  providers_s3_bucket       = resource.aws_s3_bucket.providers_bucket.bucket
  central_account_id        = local.central_account_id
  notification_topic_arn    = local.notification_topic_arn

  api_lambda_function_name  = module.api.webserver_function_name
  chat_lambda_function_name = local.chat_lambda_function_name

  auth_issuer_url = local.resolved_auth_config.issuer_url
  auth_client_id  = local.resolved_auth_config.client_id
  auth_domain     = local.resolved_auth_config.domain != null ? local.resolved_auth_config.domain : ""

  m2m_bridge_client_id = var.m2m_bridge_client_id
  # From the secret parameter name, which validation requires alongside the id:
  # unlike the id, it is known at plan time while the bridge client is created.
  enable_auth_exchange               = var.m2m_bridge_client_secret_parameter_name != ""
  auth_exchange_throttle_burst_limit = var.auth_exchange_throttle_burst_limit
  auth_exchange_throttle_rate_limit  = var.auth_exchange_throttle_rate_limit

  cors_allow_origins   = var.cors_allow_origins
  enable_write_routes  = var.enable_api_write_routes
  enforce_route_scopes = var.api_scope_enforcement == "all"

  throttle_rate_limit           = var.api_throttle_rate_limit
  throttle_burst_limit          = var.api_throttle_burst_limit
  custom_domain_name            = var.api_custom_domain_name
  custom_domain_certificate_arn = var.api_custom_domain_certificate_arn
  enable_chat                   = var.enable_chat

  enable_waf            = var.enable_waf
  waf_rate_limit_per_ip = var.waf_rate_limit_per_ip
}


resource "aws_dynamodb_table" "events" {
  name         = local.dynamodb_table_names.events
  billing_mode = "PAY_PER_REQUEST"

  point_in_time_recovery {
    enabled = true
  }

  hash_key  = "PK"
  range_key = "SK"

  attribute {
    name = "PK"
    type = "S"
  }

  attribute {
    name = "SK"
    type = "S"
  }

  attribute {
    name = "PK_base_region"
    type = "S"
  }

  global_secondary_index {
    name            = "RegionIndex"
    hash_key        = "PK_base_region"
    range_key       = "SK"
    projection_type = "ALL"
  }

  server_side_encryption {
    enabled     = true
    kms_key_arn = aws_kms_key.central.arn
  }

  tags = {
    Name = "EventsTable"
    # Environment = var.environment_tag
  }

  region = var.region
}

resource "aws_kms_alias" "central_alias" {
  name          = "alias/infraweave-${var.environment}"
  target_key_id = aws_kms_key.central.key_id

  region = var.region
}

resource "aws_kms_key" "central" {
  description             = "Central KMS key for Infraweave"
  deletion_window_in_days = 7

  enable_key_rotation = true

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = [
      {
        Sid    = "Allow administration of the key",
        Effect = "Allow",
        Principal = {
          AWS = "arn:aws:iam::${data.aws_caller_identity.current.account_id}:root"
        },
        Action   = "kms:*",
        Resource = "*"
      },
      {
        Sid    = "Allow Lambda usage",
        Effect = "Allow",
        Principal = {
          AWS = "*"
        },
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          }
          StringLike = {
            "aws:PrincipalArn" = concat(
              [
                "arn:aws:iam::*:role/infraweave_api_role-${var.environment}",         # Single entrypoint for all services
                "arn:aws:iam::*:role/ecs-infraweave-${var.environment}-service-role", # For statelock only
                local.runner_workload_role_arn,                                       # Workload runner role (created in primary region only, but referenced from every region's KMS policy)
                local.reconciler_workload_role_arn,                                   # Reconciler workload role (created in primary region only, but referenced from every region's KMS policy)
                local.api_workload_role_arn,                                          # API workload-scoped data role
                local.api_publish_role_arn,                                           # Publish-scoped catalog role
              ],
              var.terraform_state_additional_role_arns,
            )
          }
        },
        Action = [
          "kms:Encrypt",
          "kms:Decrypt",
          "kms:ReEncrypt*",
          "kms:GenerateDataKey*",
          "kms:DescribeKey"
        ],
        Resource = "*"
      }
    ]
  })

  region = var.region
}

resource "aws_dynamodb_resource_policy" "events" {
  resource_arn = aws_dynamodb_table.events.arn

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = [
      {
        Effect = "Allow",
        Action = [
          "dynamodb:PutItem",
          "dynamodb:GetItem",
          "dynamodb:Query",
        ],
        Resource  = aws_dynamodb_table.events.arn,
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = [
              "arn:aws:iam::*:role/infraweave_api_role-${var.environment}",
              local.runner_workload_role_arn,
            ]
          }
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = [
              "EVENT#$${aws:PrincipalAccount}::${var.region}*",
            ]
          }
        }
      },
      # Allow the ECS runner task to write status events directly without assuming the central runner role.
      {
        Sid    = "AllowDirectRunnerEventsAccess",
        Effect = "Allow",
        Action = [
          "dynamodb:PutItem",
          "dynamodb:GetItem",
          "dynamodb:Query",
        ],
        Resource  = aws_dynamodb_table.events.arn,
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = local.direct_runner_role_arn
          }
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = [
              "EVENT#$${aws:PrincipalAccount}::${var.region}*",
            ]
          }
        }
      },
      {
        Effect = "Allow",
        Action = [
          "dynamodb:GetItem",
          "dynamodb:Query",
        ],
        Resource = [
          aws_dynamodb_table.events.arn,
          "${aws_dynamodb_table.events.arn}/index/RegionIndex",
        ],
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}"
          }
          # StringLike = {
          #   "dynamodb:LeadingKeys" = "$${aws:PrincipalAccount}*"
          # }
        }
      }
    ]
  })

  region = var.region
}

resource "aws_ssm_parameter" "dynamodb_events_table_name" {
  name  = "/infraweave/${var.region}/${var.environment}/dynamodb_events_table_name"
  type  = "String"
  value = resource.aws_dynamodb_table.events.name

  region = var.region
}

resource "aws_dynamodb_table" "modules" {
  name         = local.dynamodb_table_names.modules
  billing_mode = "PAY_PER_REQUEST"

  point_in_time_recovery {
    enabled = true
  }

  # Primary Key: Partition Key (PK) and Sort Key (SK)
  hash_key  = "PK"
  range_key = "SK"

  attribute {
    name = "PK"
    type = "S"
  }

  attribute {
    name = "SK"
    type = "S"
  }

  server_side_encryption {
    enabled     = true
    kms_key_arn = aws_kms_key.central.arn
  }

  tags = {
    Name = "ModulesTable"
    # Environment = var.environment_tag
  }

  region = var.region
}

resource "aws_dynamodb_resource_policy" "modules" {
  resource_arn = aws_dynamodb_table.modules.arn

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = [
      {
        Effect = "Allow",
        Action = [
          "dynamodb:PutItem",
          "dynamodb:GetItem",
          "dynamodb:Query",
        ],
        Resource  = aws_dynamodb_table.modules.arn,
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}"
          }
          # StringLike = {
          #   "dynamodb:LeadingKeys" = "$${aws:PrincipalAccount}*"
          # }
        }
      },
      {
        Effect = "Allow",
        Action = [
          "dynamodb:GetItem",
          "dynamodb:Query",
        ],
        Resource  = aws_dynamodb_table.modules.arn,
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = [
              "arn:aws:iam::*:role/infraweave_api_role-${var.environment}",
              local.runner_workload_role_arn,
            ]
          }
          # StringLike = {
          #   "dynamodb:LeadingKeys" = "$${aws:PrincipalAccount}*"
          # }
        }
      },
      # Allow the ECS runner task to read the module catalog directly.
      {
        Sid    = "AllowDirectRunnerModulesRead",
        Effect = "Allow",
        Action = [
          "dynamodb:GetItem",
          "dynamodb:Query",
        ],
        Resource  = aws_dynamodb_table.modules.arn,
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = local.direct_runner_role_arn
          }
        }
      }
    ]
  })

  region = var.region
}

resource "aws_ssm_parameter" "modules_table_name" {
  name  = "/infraweave/${var.region}/${var.environment}/modules_table_name"
  type  = "String"
  value = resource.aws_dynamodb_table.modules.name

  region = var.region
}

resource "aws_dynamodb_table" "policies" {
  name         = local.dynamodb_table_names.policies
  billing_mode = "PAY_PER_REQUEST"

  point_in_time_recovery {
    enabled = true
  }

  # Primary Key: Partition Key (PK) and Sort Key (SK)
  hash_key  = "PK"
  range_key = "SK"

  attribute {
    name = "PK"
    type = "S"
  }

  attribute {
    name = "SK"
    type = "S"
  }

  server_side_encryption {
    enabled     = true
    kms_key_arn = aws_kms_key.central.arn
  }

  tags = {
    Name = "PoliciesTable"
    # Environment = var.environment_tag
  }

  region = var.region
}

resource "aws_dynamodb_resource_policy" "policies" {
  resource_arn = aws_dynamodb_table.policies.arn

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = [
      {
        Effect = "Allow",
        Action = [
          "dynamodb:PutItem",
          "dynamodb:GetItem",
          "dynamodb:Query",
        ],
        Resource  = aws_dynamodb_table.policies.arn,
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}"
          }
          # StringLike = {
          #   "dynamodb:LeadingKeys" = "$${aws:PrincipalAccount}*"
          # }
        }
      },
      {
        Effect = "Allow",
        Action = [
          "dynamodb:GetItem",
          "dynamodb:Query",
        ],
        Resource  = aws_dynamodb_table.policies.arn,
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = [
              "arn:aws:iam::*:role/infraweave_api_role-${var.environment}",
              local.runner_workload_role_arn,
            ]
          }
          # StringLike = {
          #   "dynamodb:LeadingKeys" = "$${aws:PrincipalAccount}*"
          # }
        }
      },
      # Allow the ECS runner task to read the policy catalog directly.
      {
        Sid    = "AllowDirectRunnerPoliciesRead",
        Effect = "Allow",
        Action = [
          "dynamodb:GetItem",
          "dynamodb:Query",
        ],
        Resource  = aws_dynamodb_table.policies.arn,
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = local.direct_runner_role_arn
          }
        }
      }
    ]
  })

  region = var.region
}

resource "aws_dynamodb_table" "change_records" {
  name         = local.dynamodb_table_names.change_records
  billing_mode = "PAY_PER_REQUEST"

  point_in_time_recovery {
    enabled = true
  }

  # Primary Key: Partition Key (PK) and Sort Key (SK)
  hash_key  = "PK"
  range_key = "SK"

  attribute {
    name = "PK"
    type = "S"
  }

  attribute {
    name = "SK"
    type = "S"
  }

  attribute {
    name = "epoch"
    type = "N"
  }

  global_secondary_index {
    name            = "EpochIndex"
    hash_key        = "PK"
    range_key       = "epoch"
    projection_type = "ALL"
  }

  server_side_encryption {
    enabled     = true
    kms_key_arn = aws_kms_key.central.arn
  }

  tags = {
    Name = "ChangeRecordsTable"
    # Environment = var.environment_tag
  }

  region = var.region
}

resource "aws_dynamodb_resource_policy" "change_records" {
  resource_arn = aws_dynamodb_table.change_records.arn

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = [
      {
        Effect = "Allow",
        Action = [
          "dynamodb:PutItem",
          "dynamodb:GetItem",
          "dynamodb:DeleteItem",
          "dynamodb:UpdateItem",
          "dynamodb:Query",
        ],
        Resource = [
          aws_dynamodb_table.change_records.arn,
          "${aws_dynamodb_table.change_records.arn}/index/EpochIndex",
        ],
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = "arn:aws:iam::*:role/infraweave_api_role-${var.environment}"
          }
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = [
              "DESTROY#$${aws:PrincipalAccount}::${var.region}*",
              "APPLY#$${aws:PrincipalAccount}::${var.region}*",
              "PLAN#$${aws:PrincipalAccount}::${var.region}*",
              "MUTATE#$${aws:PrincipalAccount}::${var.region}*",
            ]
          }
        }
      },
      # Allow the ECS runner task to write change records directly.
      {
        Sid    = "AllowDirectRunnerChangeRecordsAccess",
        Effect = "Allow",
        Action = [
          "dynamodb:PutItem",
          "dynamodb:GetItem",
          "dynamodb:DeleteItem",
          "dynamodb:UpdateItem",
          "dynamodb:Query",
        ],
        Resource = [
          aws_dynamodb_table.change_records.arn,
          "${aws_dynamodb_table.change_records.arn}/index/EpochIndex",
        ],
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = local.direct_runner_role_arn
          }
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = [
              "DESTROY#$${aws:PrincipalAccount}::${var.region}*",
              "APPLY#$${aws:PrincipalAccount}::${var.region}*",
              "PLAN#$${aws:PrincipalAccount}::${var.region}*",
              "MUTATE#$${aws:PrincipalAccount}::${var.region}*",
            ]
          }
        }
      }
    ]
  })

  region = var.region
}

resource "aws_dynamodb_table" "deployments" {
  name         = local.dynamodb_table_names.deployments
  billing_mode = "PAY_PER_REQUEST"

  point_in_time_recovery {
    enabled = true
  }

  # Primary Key: Partition Key (PK) and Sort Key (SK)
  hash_key  = "PK"
  range_key = "SK"

  attribute {
    name = "PK"
    type = "S"
  }

  attribute {
    name = "SK"
    type = "S"
  }

  attribute {           // Used in GSI for querying deleted items meanwhile querying for one single module + non-deleted items
    name = "deleted_PK" // Since we can't have multiple range keys, we need to combine the deleted flag and PK as a composite key (e.g. "0|DEPLOYMENT_ID#PROJECT_ID::REGION::ENVIRONMENT::DEPLOYMENT_ID")
    type = "S"
  }

  attribute {
    name = "deleted_PK_base" // Used in GSI for querying deleted items (has to include project_id + region for authorization purposes, e.g. "0|DEPLOYMENT_ID#PROJECT_ID::REGION")
    type = "S"
  }

  attribute {
    name = "epoch"
    type = "N"
  }

  global_secondary_index {
    name            = "EpochIndex"
    hash_key        = "PK"
    range_key       = "epoch"
    projection_type = "ALL"
  }

  global_secondary_index {
    name            = "DeletedIndex"
    hash_key        = "deleted_PK_base"
    range_key       = "PK"
    projection_type = "ALL"
  }

  global_secondary_index {
    name            = "ModuleIndex"
    hash_key        = "module_PK_base"
    range_key       = "deleted_PK"
    projection_type = "ALL"
  }

  global_secondary_index {
    name            = "GlobalModuleIndex"
    hash_key        = "module"
    range_key       = "deleted_PK"
    projection_type = "ALL"
  }

  global_secondary_index {
    name            = "DriftCheckIndex"
    hash_key        = "deleted_SK_base"
    range_key       = "next_drift_check_epoch"
    projection_type = "ALL"
  }

  global_secondary_index {
    name            = "ReverseIndex" # May look weird but need it for leading key condition in IAM policy
    hash_key        = "SK"
    range_key       = "PK"
    projection_type = "ALL"
  }

  attribute {
    name = "module"
    type = "S"
  }

  attribute {
    name = "module_PK_base"
    type = "S"
  }

  attribute {
    name = "deleted_SK_base"
    type = "S"
  }

  attribute {
    name = "next_drift_check_epoch"
    type = "N"
  }

  server_side_encryption {
    enabled     = true
    kms_key_arn = aws_kms_key.central.arn
  }

  tags = {
    Name = "DeploymentsTable"
  }

  region = var.region
}


resource "aws_dynamodb_resource_policy" "deployments" {
  resource_arn = aws_dynamodb_table.deployments.arn

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = [
      {
        Sid    = "AllowReadWriteAccessInWorkloadAccount",
        Effect = "Allow",
        Action = [
          "dynamodb:PutItem",
          "dynamodb:GetItem",
          "dynamodb:DeleteItem",
          "dynamodb:UpdateItem",
          "dynamodb:Query",
        ],
        Resource = [
          aws_dynamodb_table.deployments.arn,
          "${aws_dynamodb_table.deployments.arn}/index/DeletedIndex",
          "${aws_dynamodb_table.deployments.arn}/index/ModuleIndex",
          "${aws_dynamodb_table.deployments.arn}/index/DriftCheckIndex",
          "${aws_dynamodb_table.deployments.arn}/index/ReverseIndex",
          "${aws_dynamodb_table.deployments.arn}/index/EpochIndex",
        ],
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = "arn:aws:iam::*:role/infraweave_api_role-${var.environment}"
          }
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = [
              "DEPLOYMENT#$${aws:PrincipalAccount}::${var.region}*",
              "DEPENDENT#$${aws:PrincipalAccount}::${var.region}*",
              "PLAN#$${aws:PrincipalAccount}::${var.region}*",
              "MUTATE#$${aws:PrincipalAccount}::${var.region}*",
              "0|DEPLOYMENT#$${aws:PrincipalAccount}::${var.region}*", # For DeletedIndex
              "1|DEPLOYMENT#$${aws:PrincipalAccount}::${var.region}*", # For DeletedIndex
              "0|PLAN#$${aws:PrincipalTag/WorkloadAccount}::*",        # For DeletedIndex
              "1|PLAN#$${aws:PrincipalTag/WorkloadAccount}::*",        # For DeletedIndex
              "0|METADATA#$${aws:PrincipalAccount}::${var.region}*",   # For DriftCheckIndex
              "MODULE#$${aws:PrincipalAccount}::${var.region}*",       # For ModuleIndex
              "PROJECT#$${aws:PrincipalAccount}",
              "PROJECTS", // Allow listing all projects (TODO: review this if it's a good idea)
            ]
          }
        }
      },
      # Allow the ECS runner task to read and update its own deployment records directly.
      {
        Sid    = "AllowDirectRunnerDeploymentsAccess",
        Effect = "Allow",
        Action = [
          "dynamodb:PutItem",
          "dynamodb:GetItem",
          "dynamodb:DeleteItem",
          "dynamodb:UpdateItem",
          "dynamodb:Query",
        ],
        Resource = [
          aws_dynamodb_table.deployments.arn,
          "${aws_dynamodb_table.deployments.arn}/index/DeletedIndex",
          "${aws_dynamodb_table.deployments.arn}/index/ModuleIndex",
          "${aws_dynamodb_table.deployments.arn}/index/DriftCheckIndex",
          "${aws_dynamodb_table.deployments.arn}/index/ReverseIndex",
          "${aws_dynamodb_table.deployments.arn}/index/EpochIndex",
        ],
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = local.direct_runner_role_arn
          }
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = [
              "DEPLOYMENT#$${aws:PrincipalAccount}::${var.region}*",
              "DEPENDENT#$${aws:PrincipalAccount}::${var.region}*",
              "PLAN#$${aws:PrincipalAccount}::${var.region}*",
              "MUTATE#$${aws:PrincipalAccount}::${var.region}*",
              "0|DEPLOYMENT#$${aws:PrincipalAccount}::${var.region}*",
              "1|DEPLOYMENT#$${aws:PrincipalAccount}::${var.region}*",
              "0|PLAN#$${aws:PrincipalAccount}::*",
              "1|PLAN#$${aws:PrincipalAccount}::*",
              "0|METADATA#$${aws:PrincipalAccount}::${var.region}*",
              "MODULE#$${aws:PrincipalAccount}::${var.region}*",
              "PROJECT#$${aws:PrincipalAccount}",
              "PROJECTS",
            ]
          }
        }
      },
      {
        Sid    = "AllowCentralAccountFullWriteAccess",
        Effect = "Allow",
        Action = [
          "dynamodb:PutItem",
          "dynamodb:GetItem",
          "dynamodb:DeleteItem",
          "dynamodb:UpdateItem",
          "dynamodb:Query",
        ],
        Resource = [
          aws_dynamodb_table.deployments.arn,
          "${aws_dynamodb_table.deployments.arn}/index/DeletedIndex",
          "${aws_dynamodb_table.deployments.arn}/index/ModuleIndex",
          "${aws_dynamodb_table.deployments.arn}/index/DriftCheckIndex",
          "${aws_dynamodb_table.deployments.arn}/index/ReverseIndex",
          "${aws_dynamodb_table.deployments.arn}/index/EpochIndex",
        ],
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalAccount" = local.central_account_id
          },
          ArnLike = {
            "aws:PrincipalArn" = "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}"
          }
        }
      },
      {
        Sid    = "CentralFullReadAccess",
        Effect = "Allow",
        Action = [
          "dynamodb:GetItem",
          "dynamodb:Query",
        ],
        Resource = [
          aws_dynamodb_table.deployments.arn,
          "${aws_dynamodb_table.deployments.arn}/index/DeletedIndex",
          "${aws_dynamodb_table.deployments.arn}/index/ModuleIndex",
          "${aws_dynamodb_table.deployments.arn}/index/DriftCheckIndex",
          "${aws_dynamodb_table.deployments.arn}/index/EpochIndex",
        ],
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}"
          }
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = [
              "DEPLOYMENT#*::${var.region}*",
              "DEPENDENT#*::${var.region}*",
              "PLAN#*::${var.region}*",
              "0|DEPLOYMENT#*::${var.region}*", # For DeletedIndex
              "1|DEPLOYMENT#*::${var.region}*", # For DeletedIndex
              "0|PLAN#*::${var.region}*",       # For DeletedIndex
              "1|PLAN#*::${var.region}*",       # For DeletedIndex
              "0|METADATA#*::${var.region}*",   # For DriftCheckIndex
              "MODULE#*::${var.region}*",       # For ModuleIndex
              "PROJECTS",
              "PROJECT#*",
            ]
          }
        }
      },
      {
        Sid    = "CentralWriteModuleAndProjectAccess",
        Effect = "Allow",
        Action = [
          "dynamodb:PutItem",
          "dynamodb:GetItem",
          "dynamodb:UpdateItem",
          "dynamodb:Query",
        ],
        Resource = [
          aws_dynamodb_table.deployments.arn,
          "${aws_dynamodb_table.deployments.arn}/index/DeletedIndex",
          "${aws_dynamodb_table.deployments.arn}/index/ModuleIndex",
          "${aws_dynamodb_table.deployments.arn}/index/DriftCheckIndex",
          "${aws_dynamodb_table.deployments.arn}/index/EpochIndex",
        ],
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}"
          }
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = [
              "MODULE#*::${var.region}*", # For ModuleIndex
              "PROJECTS",
              "PROJECT#*",
            ]
          }
        }
      }
    ]
  })

  region = var.region
}

resource "aws_dynamodb_table" "config" {
  name         = "Config-${local.central_account_id}-${var.region}-${var.environment}"
  billing_mode = "PAY_PER_REQUEST"
  hash_key     = "PK"
  range_key    = "SK"

  point_in_time_recovery {
    enabled = true
  }

  attribute {
    name = "PK"
    type = "S"
  }

  attribute {
    name = "SK"
    type = "S"
  }

  server_side_encryption {
    enabled     = true
    kms_key_arn = aws_kms_key.central.arn
  }

  region = var.region
}

resource "aws_dynamodb_table_item" "config" {
  table_name = aws_dynamodb_table.config.name
  hash_key   = "PK"
  range_key  = "SK"
  item = jsonencode({
    PK = { S = "all_regions" },
    SK = { S = "all" },
    data = { M = {
      regions = { L = [for region in var.all_regions : { S = region }] }
    } }
  })

  region = var.region
}

resource "aws_dynamodb_table_item" "all_projects" {
  for_each = { for project in var.all_workload_projects : project.project_id => project }

  table_name = aws_dynamodb_table.config.name
  hash_key   = "PK"
  range_key  = "SK"
  item = jsonencode({
    PK          = { S = "PROJECTS" }
    SK          = { S = "PROJECT#${each.value.project_id}" }
    project_id  = { S = each.value.project_id }
    name        = { S = each.value.name }
    description = { S = each.value.description }
    regions     = { L = [for region in each.value.regions : { S = region }] }
    repositories = { L = concat(
      [for repo in each.value.github_repos_deploy : { M = {
        git_provider    = { S = "github" },
        git_url         = { S = "https://github.com" },
        repository_path = { S = repo },
        type            = { S = "webhook" }

      } }],
      [for repo in each.value.github_repos_oidc : { M = {
        git_provider    = { S = "github" },
        git_url         = { S = "https://github.com" },
        repository_path = { S = repo },
        type            = { S = "oidc" }
      } }]
    ) }
  })

  region = var.region
}

resource "aws_dynamodb_resource_policy" "config" {
  resource_arn = aws_dynamodb_table.config.arn

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = [
      {
        Effect = "Allow",
        Action = [
          "dynamodb:GetItem",
          "dynamodb:Query",
        ],
        Resource = [
          aws_dynamodb_table.config.arn,
        ],
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = [
              "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}",
              local.runner_workload_role_arn,
            ]
          }
        }
      },
      # Allow the ECS runner task to read platform config directly.
      {
        Sid    = "AllowDirectRunnerConfigRead",
        Effect = "Allow",
        Action = [
          "dynamodb:GetItem",
          "dynamodb:Query",
        ],
        Resource = [
          aws_dynamodb_table.config.arn,
        ],
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = local.direct_runner_role_arn
          }
        }
      }
      # TODO: Add deny statement here for modifying the table
    ]
  })

  region = var.region
}

locals {
  # The central buckets refuse requests that don't use TLS, unless
  # deny_insecure_transport is false.
  deny_insecure_transport = {
    for name, arn in {
      modules         = aws_s3_bucket.modules_bucket.arn
      policies        = aws_s3_bucket.policies_bucket.arn
      change_records  = aws_s3_bucket.change_records_bucket.arn
      terraform_state = aws_s3_bucket.terraform_state.arn
      providers       = aws_s3_bucket.providers_bucket.arn
      } : name => [for enabled in [var.deny_insecure_transport] : {
        Sid       = "DenyInsecureTransport",
        Effect    = "Deny",
        Principal = "*",
        Action    = "s3:*",
        Resource  = [arn, "${arn}/*"],
        Condition = {
          Bool = {
            "aws:SecureTransport" = "false"
          }
        }
    } if enabled]
  }
}

#trivy:ignore:aws-s3-enable-bucket-logging
resource "aws_s3_bucket" "modules_bucket" { # NOSONAR: no access logging (see the trivy:ignore above)
  # bucket_prefix = "modules-bucket-${var.region}-${var.environment}"
  bucket = local.bucket_names.modules

  force_destroy = true

  tags = {
    Name        = "ModulesBucket"
    Environment = var.environment
  }

  region = var.region
}

resource "aws_s3_bucket_versioning" "modules_bucket" {
  bucket = aws_s3_bucket.modules_bucket.id
  versioning_configuration {
    status = "Enabled"
  }

  region = var.region
}

resource "aws_s3_bucket_server_side_encryption_configuration" "modules" {
  bucket = aws_s3_bucket.modules_bucket.id

  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm     = "aws:kms"
      kms_master_key_id = aws_kms_key.central.arn
    }
  }

  region = var.region
}

resource "aws_s3_bucket_public_access_block" "modules_bucket" {
  bucket = aws_s3_bucket.modules_bucket.id

  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true

  region = var.region
}

resource "aws_s3_bucket_policy" "modules_bucket" {
  bucket = aws_s3_bucket.modules_bucket.id

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = concat(local.deny_insecure_transport.modules, [
      {
        Sid       = "AllowReadModulesForEveryone",
        Effect    = "Allow",
        Principal = "*",
        Action = [
          "s3:GetObject",
          "s3:ListBucket"
        ],
        Resource = [
          "${aws_s3_bucket.modules_bucket.arn}",  # Bucket-level actions
          "${aws_s3_bucket.modules_bucket.arn}/*" # Object-level actions
        ],
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = [
              "arn:aws:iam::*:role/infraweave_api_role-${var.environment}",
              local.runner_workload_role_arn,
            ]
          }
        }
      },
      # Allow the ECS runner task to download module artifacts directly.
      {
        Sid       = "AllowDirectRunnerReadModules",
        Effect    = "Allow",
        Principal = "*",
        Action = [
          "s3:GetObject",
          "s3:ListBucket"
        ],
        Resource = [
          "${aws_s3_bucket.modules_bucket.arn}",
          "${aws_s3_bucket.modules_bucket.arn}/*"
        ],
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = local.direct_runner_role_arn
          }
        }
      },
      {
        Sid       = "AllowWriteModulesForCentral",
        Effect    = "Allow",
        Principal = "*",
        Action = [
          "s3:GetObject",
          "s3:PutObject",
          "s3:ListBucket"
        ],
        Resource = [
          "${aws_s3_bucket.modules_bucket.arn}",  # Bucket-level actions
          "${aws_s3_bucket.modules_bucket.arn}/*" # Object-level actions
        ],
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}"
          }
        }
      }
    ])
  })

  region = var.region
}

#trivy:ignore:aws-s3-enable-bucket-logging
resource "aws_s3_bucket" "policies_bucket" { # NOSONAR: no access logging (see the trivy:ignore above)
  # bucket_prefix = "policies-bucket-${var.region}-${var.environment}"
  bucket = local.bucket_names.policies

  force_destroy = true

  tags = {
    Name        = "PoliciesBucket"
    Environment = var.environment
  }

  region = var.region
}

resource "aws_s3_bucket_versioning" "policies_bucket" {
  bucket = aws_s3_bucket.policies_bucket.id
  versioning_configuration {
    status = "Enabled"
  }

  region = var.region
}

resource "aws_s3_bucket_server_side_encryption_configuration" "policies" {
  bucket = aws_s3_bucket.policies_bucket.id

  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm     = "aws:kms"
      kms_master_key_id = aws_kms_key.central.arn
    }
  }

  region = var.region
}

resource "aws_s3_bucket_public_access_block" "policies_bucket" {
  bucket = aws_s3_bucket.policies_bucket.id

  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true

  region = var.region
}

resource "aws_s3_bucket_policy" "policies_bucket" {
  bucket = aws_s3_bucket.policies_bucket.id

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = concat(local.deny_insecure_transport.policies, [
      {
        Sid       = "AllowReadPolicyForEveryone",
        Effect    = "Allow",
        Principal = "*",
        Action = [
          "s3:GetObject",
          "s3:ListBucket"
        ],
        Resource = [
          "${aws_s3_bucket.policies_bucket.arn}",  # Bucket-level actions
          "${aws_s3_bucket.policies_bucket.arn}/*" # Object-level actions
        ],
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = [
              "arn:aws:iam::*:role/infraweave_api_role-${var.environment}",
              local.runner_workload_role_arn,
            ]
          }
        }
      },
      # Allow the ECS runner task to download policy artifacts directly.
      {
        Sid       = "AllowDirectRunnerReadPolicies",
        Effect    = "Allow",
        Principal = "*",
        Action = [
          "s3:GetObject",
          "s3:ListBucket"
        ],
        Resource = [
          "${aws_s3_bucket.policies_bucket.arn}",
          "${aws_s3_bucket.policies_bucket.arn}/*"
        ],
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = local.direct_runner_role_arn
          }
        }
      },
      {
        Sid       = "AllowWritePolicyForCentral",
        Effect    = "Allow",
        Principal = "*",
        Action = [
          "s3:GetObject",
          "s3:PutObject",
          "s3:ListBucket"
        ],
        Resource = [
          "${aws_s3_bucket.policies_bucket.arn}",  # Bucket-level actions
          "${aws_s3_bucket.policies_bucket.arn}/*" # Object-level actions
        ],
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}"
          }
        }
      }
    ])
  })

  region = var.region
}

#trivy:ignore:aws-s3-enable-bucket-logging
resource "aws_s3_bucket" "change_records_bucket" { # NOSONAR: no access logging (see the trivy:ignore above)
  # bucket_prefix = "change-records-${var.region}-${var.environment}"
  bucket = local.bucket_names.change_records

  force_destroy = true

  tags = {
    Name        = "ChangeRecordsBucket"
    Environment = var.environment
  }

  region = var.region
}

resource "aws_s3_bucket_versioning" "change_records_bucket" {
  bucket = aws_s3_bucket.change_records_bucket.id
  versioning_configuration {
    status = "Enabled"
  }

  region = var.region
}

resource "aws_s3_bucket_server_side_encryption_configuration" "change_records" {
  bucket = aws_s3_bucket.change_records_bucket.id

  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm     = "aws:kms"
      kms_master_key_id = aws_kms_key.central.arn
    }
  }

  region = var.region
}

resource "aws_s3_bucket_public_access_block" "change_records_bucket" {
  bucket = aws_s3_bucket.change_records_bucket.id

  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true

  region = var.region
}

resource "aws_s3_bucket_policy" "change_records_bucket" {
  bucket = aws_s3_bucket.change_records_bucket.id

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = concat(local.deny_insecure_transport.change_records, [
      {
        Effect    = "Allow",
        Principal = "*",
        Action = [
          "s3:GetObject",
          "s3:PutObject",
          # "s3:DeleteObject",
          "s3:ListBucket"
        ],
        Resource = [
          "${aws_s3_bucket.change_records_bucket.arn}",                           # Bucket-level actions
          "${aws_s3_bucket.change_records_bucket.arn}/$${aws:PrincipalAccount}/*" # Object-level actions
        ],
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = "arn:aws:iam::*:role/infraweave_api_role-${var.environment}"
          }
        }
      },
      # Allow the ECS runner task to upload change record artifacts directly.
      {
        Sid       = "AllowDirectRunnerChangeRecordArtifacts",
        Effect    = "Allow",
        Principal = "*",
        Action = [
          "s3:GetObject",
          "s3:PutObject",
          "s3:ListBucket"
        ],
        Resource = [
          "${aws_s3_bucket.change_records_bucket.arn}",
          "${aws_s3_bucket.change_records_bucket.arn}/$${aws:PrincipalAccount}/*"
        ],
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = local.direct_runner_role_arn
          }
        }
      }
    ])
  })

  region = var.region
}

resource "aws_ssm_parameter" "modules_bucket" {
  name  = "/infraweave/${var.region}/${var.environment}/modules_bucket"
  type  = "String"
  value = resource.aws_s3_bucket.modules_bucket.bucket

  region = var.region
}

resource "aws_ssm_parameter" "policies_bucket" {
  name  = "/infraweave/${var.region}/${var.environment}/policies_bucket"
  type  = "String"
  value = resource.aws_s3_bucket.policies_bucket.bucket

  region = var.region
}

resource "aws_ssm_parameter" "change_records_bucket" {
  name  = "/infraweave/${var.region}/${var.environment}/change_records_bucket"
  type  = "String"
  value = resource.aws_s3_bucket.change_records_bucket.bucket

  region = var.region
}

data "aws_caller_identity" "current" {}

#trivy:ignore:aws-s3-enable-bucket-logging
resource "aws_s3_bucket" "terraform_state" { # NOSONAR: no access logging (see the trivy:ignore above)
  bucket = local.bucket_names.tf_state

  force_destroy = true

  tags = {
    Name = "TerraformStateBucket"
    # Environment = var.environment
    # Region      = var.region
  }

  region = var.region
}

resource "aws_s3_bucket_versioning" "terraform_state" {
  bucket = aws_s3_bucket.terraform_state.id
  versioning_configuration {
    status = "Enabled"
  }

  region = var.region
}

resource "aws_s3_bucket_server_side_encryption_configuration" "terraform_state" {
  bucket = aws_s3_bucket.terraform_state.id

  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm     = "aws:kms"
      kms_master_key_id = aws_kms_key.central.arn
    }
  }

  region = var.region
}

resource "aws_s3_bucket_public_access_block" "terraform_state" {
  bucket = aws_s3_bucket.terraform_state.id

  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true

  region = var.region
}

resource "aws_s3_bucket_policy" "terraform_state" {
  bucket = aws_s3_bucket.terraform_state.id

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = concat(local.deny_insecure_transport.terraform_state, [
      {
        # Bucket-level actions
        Effect    = "Allow",
        Principal = "*",
        Action    = "s3:ListBucket",
        Resource  = "${aws_s3_bucket.terraform_state.arn}",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = concat(
              ["arn:aws:iam::*:role/ecs-infraweave-${var.environment}-service-role"],
              var.terraform_state_additional_role_arns
            )
          }
        }
      },
      {
        # Object-level actions
        Effect    = "Allow",
        Principal = "*",
        Action = [
          "s3:GetObject",
          "s3:PutObject",
        ],
        Resource = "${aws_s3_bucket.terraform_state.arn}/$${aws:PrincipalAccount}/*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = concat(
              ["arn:aws:iam::*:role/ecs-infraweave-${var.environment}-service-role"],
              var.terraform_state_additional_role_arns
            )
          },
        }
      }
    ])
  })

  region = var.region
}

resource "aws_s3_bucket_versioning" "versioning_example" {
  bucket = aws_s3_bucket.terraform_state.id
  versioning_configuration {
    status = "Enabled"
  }

  region = var.region
}

resource "aws_s3_bucket_server_side_encryption_configuration" "example" {
  bucket = aws_s3_bucket.terraform_state.id

  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm     = "aws:kms"
      kms_master_key_id = aws_kms_key.central.arn
    }
  }

  region = var.region
}

#trivy:ignore:aws-s3-enable-bucket-logging
resource "aws_s3_bucket" "providers_bucket" { # NOSONAR: no access logging (see the trivy:ignore above)
  bucket = local.bucket_names.tf_providers

  force_destroy = true

  tags = {
    Name = "TerraformProvidersBucket"
  }

  region = var.region
}

resource "aws_s3_bucket_lifecycle_configuration" "it_default" {
  bucket = aws_s3_bucket.providers_bucket.id

  rule {
    id     = "default-intelligent-tiering"
    status = "Enabled"

    filter {}

    transition {
      days          = 0
      storage_class = "INTELLIGENT_TIERING"
    }
  }

  region = var.region
}

resource "aws_s3_bucket_versioning" "providers_bucket" {
  bucket = aws_s3_bucket.providers_bucket.id
  versioning_configuration {
    status = "Enabled"
  }

  region = var.region
}

resource "aws_s3_bucket_server_side_encryption_configuration" "providers_bucket" {
  bucket = aws_s3_bucket.providers_bucket.id

  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm     = "aws:kms"
      kms_master_key_id = aws_kms_key.central.arn
    }
  }

  region = var.region
}

resource "aws_s3_bucket_public_access_block" "providers_bucket" {
  bucket = aws_s3_bucket.providers_bucket.id

  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true

  region = var.region
}

resource "aws_s3_bucket_policy" "providers_bucket" {
  bucket = aws_s3_bucket.providers_bucket.id

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = concat(local.deny_insecure_transport.providers, [
      {
        Sid       = "AllowReadProvidersForEveryone",
        Effect    = "Allow",
        Principal = "*",
        Action = [
          "s3:GetObject",
          "s3:ListBucket",
        ],
        Resource = [
          "${aws_s3_bucket.providers_bucket.arn}",  # Bucket-level actions
          "${aws_s3_bucket.providers_bucket.arn}/*" # Object-level actions
        ],
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = [
              "arn:aws:iam::*:role/infraweave_api_role-${var.environment}",
              local.runner_workload_role_arn,
            ]
          },
        }
      },
      # Allow the ECS runner task to download provider artifacts directly.
      {
        Sid       = "AllowDirectRunnerReadProviders",
        Effect    = "Allow",
        Principal = "*",
        Action = [
          "s3:GetObject",
          "s3:ListBucket",
        ],
        Resource = [
          "${aws_s3_bucket.providers_bucket.arn}",
          "${aws_s3_bucket.providers_bucket.arn}/*"
        ],
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = local.direct_runner_role_arn
          }
        }
      },
      {
        Sid       = "AllowWriteProvidersForCentral",
        Effect    = "Allow",
        Principal = "*",
        Action = [
          "s3:GetObject",
          "s3:ListBucket",
          "s3:PutObject",
        ],
        Resource = [
          "${aws_s3_bucket.providers_bucket.arn}",  # Bucket-level actions
          "${aws_s3_bucket.providers_bucket.arn}/*" # Object-level actions
        ],
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id
          },
          ArnLike = {
            "aws:PrincipalArn" = "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}"
          }
        }
      }
    ])
  })

  region = var.region
}

resource "aws_dynamodb_table" "terraform_locks" {
  name         = local.dynamodb_table_names.tf_locks
  billing_mode = "PAY_PER_REQUEST"
  hash_key     = "LockID"

  point_in_time_recovery {
    enabled = true
  }

  attribute {
    name = "LockID"
    type = "S"
  }

  # lifecycle {
  #   prevent_destroy = true
  # }

  server_side_encryption {
    enabled     = true
    kms_key_arn = aws_kms_key.central.arn
  }

  tags = {
    Name = "TerraformStateLocks"
    # Environment = var.environment_tag
  }

  region = var.region
}


resource "aws_dynamodb_resource_policy" "terraform_locks" {
  resource_arn = aws_dynamodb_table.terraform_locks.arn

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = [
      {
        Effect = "Allow",
        Action = [
          "dynamodb:PutItem",
          "dynamodb:GetItem",
          "dynamodb:DeleteItem",
          "dynamodb:UpdateItem",
          "dynamodb:Query",
        ],
        Resource = [
          aws_dynamodb_table.terraform_locks.arn,
        ],
        Principal = "*",
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID" = local.organization_id,
          },
          ArnLike = {
            "aws:PrincipalArn" = concat([
              "arn:aws:iam::*:role/ecs-infraweave-${var.environment}-service-role",
            ], var.terraform_state_additional_role_arns)
          }
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = "${local.bucket_names.tf_state}/$${aws:PrincipalAccount}/*"
          }
        }
      }
    ]
  })

  region = var.region
}

# CloudWatch Observability Access Manager (OAM) Sink
locals {
  # Only allow workload accounts that are both configured and members of this AWS Organization.
  configured_workload_account_ids = length(var.workload_account_ids) > 0 ? var.workload_account_ids : [
    for project in var.all_workload_projects : project.project_id
  ]
  organization_account_ids = [
    for account in data.aws_organizations_organization.current_org.accounts : account.id
  ]
  workload_account_ids = tolist(setintersection(
    toset(local.configured_workload_account_ids),
    toset(local.organization_account_ids),
  ))
  workload_log_read_role_arns = [
    for account_id in local.workload_account_ids : "arn:aws:iam::${account_id}:role/infraweave_api_read_log-${var.environment}"
  ]
  workload_runner_launch_role_arns = [
    for account_id in local.workload_account_ids : "arn:aws:iam::${account_id}:role/infraweave_api_execute_runner-${var.environment}"
  ]
}

resource "aws_oam_sink" "central" {
  count = var.enable_observability ? 1 : 0

  name = "infraweave-observability-sink-${var.environment}"

  tags = {
    Name        = "InfraWeave Observability Sink"
    Environment = var.environment
  }

  region = var.region
}

resource "aws_oam_sink_policy" "central" {
  count = var.enable_observability ? 1 : 0

  sink_identifier = aws_oam_sink.central[0].id

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect = "Allow"
        Principal = {
          AWS = [for account_id in local.workload_account_ids : "arn:aws:iam::${account_id}:root"]
        }
        Action = [
          "oam:CreateLink",
          "oam:UpdateLink"
        ]
        Resource = "*"
        Condition = {
          "ForAllValues:StringEquals" = {
            "oam:ResourceTypes" = [
              "AWS::CloudWatch::Metric",
              "AWS::Logs::LogGroup",
              "AWS::XRay::Trace",
              "AWS::ApplicationSignals::Service",
              "AWS::ApplicationSignals::ServiceLevelObjective"
            ]
          }
        }
      }
    ]
  })

  region = var.region
}

# CloudWatch Dashboard for cross-account observability
resource "aws_cloudwatch_dashboard" "observability" {
  count = var.enable_observability && var.is_primary_region ? 1 : 0

  dashboard_name = "infraweave-observability-${var.environment}"

  dashboard_body = jsonencode({
    widgets = concat(
      # Lambda Invocations widget - per region
      [for idx, region in var.all_regions : {
        type = "metric"
        properties = {
          metrics = [
            [{ expression = "SEARCH('{AWS/Lambda,FunctionName} MetricName=\"Invocations\"', 'Sum', 300)", id = "invocations", region = region }]
          ]
          view    = "timeSeries"
          stacked = false
          region  = region
          title   = "Lambda Invocations - ${region} (All Accounts)"
          period  = 300
          yAxis = {
            left = {
              min = 0
            }
          }
        }
        width  = 12
        height = 6
        x      = (idx % 2) * 12
        y      = 0 + floor(idx / 2) * 6
      }],
      # Lambda Errors widget - per region
      [for idx, region in var.all_regions : {
        type = "metric"
        properties = {
          metrics = [
            [{ expression = "SEARCH('{AWS/Lambda,FunctionName} MetricName=\"Errors\"', 'Sum', 300)", id = "errors", region = region }]
          ]
          view    = "timeSeries"
          stacked = false
          region  = region
          title   = "Lambda Errors - ${region} (All Accounts)"
          period  = 300
          yAxis = {
            left = {
              min = 0
            }
          }
        }
        width  = 12
        height = 6
        x      = (idx % 2) * 12
        y      = ceil(length(var.all_regions) / 2.0) * 6 + floor(idx / 2) * 6
      }],
      # Lambda Duration widgets - one per region
      [for idx, region in var.all_regions : {
        type = "metric"
        properties = {
          metrics = [
            [{ expression = "SEARCH('{AWS/Lambda,FunctionName} MetricName=\"Duration\"', 'Average', 300)", id = "avg_duration", region = region, label = "Average" }],
            [{ expression = "SEARCH('{AWS/Lambda,FunctionName} MetricName=\"Duration\"', 'p99', 300)", id = "p99_duration", region = region, label = "P99" }]
          ]
          view    = "timeSeries"
          stacked = false
          region  = region
          title   = "Lambda Duration - ${region} (All Accounts)"
          period  = 300
          yAxis = {
            left = {
              min = 0
            }
          }
        }
        width  = 12
        height = 6
        x      = (idx % 2) * 12
        y      = ceil(length(var.all_regions) / 2.0) * 12 + floor(idx / 2) * 6
      }],
      # Recent Lambda Errors log widget
      [{
        type = "log"
        properties = {
          query   = "SOURCE '/aws/lambda/infraweave-api-${var.environment}' | fields @timestamp, @message, @logStream | filter @message like /ERROR/ or @message like /Error/ | sort @timestamp desc | limit 20"
          region  = var.region
          title   = "Recent Lambda Errors (Primary Region)"
          stacked = false
        }
        width  = 24
        height = 6
        x      = 0
        y      = ceil(length(var.all_regions) / 2.0) * 18
      }]
    )
  })

  region = var.region
}

output "observability_sink_arn" {
  description = "ARN of the CloudWatch Observability Access Manager sink"
  value       = var.enable_observability ? aws_oam_sink.central[0].arn : null
}

output "observability_sink_id" {
  description = "ID of the CloudWatch Observability Access Manager sink"
  value       = var.enable_observability ? aws_oam_sink.central[0].id : null
}

locals {
  custom_policy_dynamodb_arns = {
    events = [
      for region in var.all_regions :
      "arn:aws:dynamodb:${region}:${local.central_account_id}:table/Events-${local.central_account_id}-${region}-${var.environment}"
    ]
    deployments = [
      for region in var.all_regions :
      "arn:aws:dynamodb:${region}:${local.central_account_id}:table/Deployments-${local.central_account_id}-${region}-${var.environment}"
    ]
    deployment_indexes = [
      for region in var.all_regions :
      "arn:aws:dynamodb:${region}:${local.central_account_id}:table/Deployments-${local.central_account_id}-${region}-${var.environment}/index/*"
    ]
    change_records = [
      for region in var.all_regions :
      "arn:aws:dynamodb:${region}:${local.central_account_id}:table/ChangeRecords-${local.central_account_id}-${region}-${var.environment}"
    ]
    change_record_indexes = [
      for region in var.all_regions :
      "arn:aws:dynamodb:${region}:${local.central_account_id}:table/ChangeRecords-${local.central_account_id}-${region}-${var.environment}/index/*"
    ]
    modules = [
      for region in var.all_regions :
      "arn:aws:dynamodb:${region}:${local.central_account_id}:table/Modules-${local.central_account_id}-${region}-${var.environment}"
    ]
    module_indexes = [
      for region in var.all_regions :
      "arn:aws:dynamodb:${region}:${local.central_account_id}:table/Modules-${local.central_account_id}-${region}-${var.environment}/index/*"
    ]
    policies = [
      for region in var.all_regions :
      "arn:aws:dynamodb:${region}:${local.central_account_id}:table/Policies-${local.central_account_id}-${region}-${var.environment}"
    ]
    policy_indexes = [
      for region in var.all_regions :
      "arn:aws:dynamodb:${region}:${local.central_account_id}:table/Policies-${local.central_account_id}-${region}-${var.environment}/index/*"
    ]
  }

  custom_policy_s3_arns = {
    module_artifacts = concat(
      [
        for region in var.all_regions :
        "arn:aws:s3:::tf-modules-${local.central_account_id}-${region}-${var.environment}"
      ],
      [
        for region in var.all_regions :
        "arn:aws:s3:::tf-modules-${local.central_account_id}-${region}-${var.environment}/*"
      ],
    )
    policy_artifacts = concat(
      [
        for region in var.all_regions :
        "arn:aws:s3:::tf-policies-${local.central_account_id}-${region}-${var.environment}"
      ],
      [
        for region in var.all_regions :
        "arn:aws:s3:::tf-policies-${local.central_account_id}-${region}-${var.environment}/*"
      ],
    )
    provider_artifacts = concat(
      [
        for region in var.all_regions :
        "arn:aws:s3:::tf-providers-${local.central_account_id}-${region}-${var.environment}"
      ],
      [
        for region in var.all_regions :
        "arn:aws:s3:::tf-providers-${local.central_account_id}-${region}-${var.environment}/*"
      ],
    )
    module_publish_objects = [
      for region in var.all_regions :
      "arn:aws:s3:::tf-modules-${local.central_account_id}-${region}-${var.environment}/$${aws:PrincipalTag/PublishName}/*"
    ]
    policy_publish_objects = [
      for region in var.all_regions :
      "arn:aws:s3:::tf-policies-${local.central_account_id}-${region}-${var.environment}/$${aws:PrincipalTag/PublishName}/*"
    ]
    provider_publish_objects = [
      for region in var.all_regions :
      "arn:aws:s3:::tf-providers-${local.central_account_id}-${region}-${var.environment}/*"
    ]
    change_record_workload_objects = [
      for region in var.all_regions :
      "arn:aws:s3:::tf-change-records-${local.central_account_id}-${region}-${var.environment}/$${aws:PrincipalTag/WorkloadAccount}/*"
    ]
  }

  workload_policy_leading_keys = {
    deployments_read = [
      "DEPLOYMENT#$${aws:PrincipalTag/WorkloadAccount}::*",
      "DEPENDENT#$${aws:PrincipalTag/WorkloadAccount}::*",
      "PLAN#$${aws:PrincipalTag/WorkloadAccount}::*",
      "MUTATE#$${aws:PrincipalTag/WorkloadAccount}::*",
      "0|DEPLOYMENT#$${aws:PrincipalTag/WorkloadAccount}::*",
      "1|DEPLOYMENT#$${aws:PrincipalTag/WorkloadAccount}::*",
      "0|METADATA#$${aws:PrincipalTag/WorkloadAccount}::*",
      "MODULE#$${aws:PrincipalTag/WorkloadAccount}::*",
      "PROJECT#$${aws:PrincipalTag/WorkloadAccount}",
      "0|PLAN#$${aws:PrincipalTag/WorkloadAccount}::*",
      "1|PLAN#$${aws:PrincipalTag/WorkloadAccount}::*",
    ]
    deployments_write = [
      "DEPLOYMENT#$${aws:PrincipalTag/WorkloadAccount}::*",
      "DEPENDENT#$${aws:PrincipalTag/WorkloadAccount}::*",
      "PLAN#$${aws:PrincipalTag/WorkloadAccount}::*",
      "MUTATE#$${aws:PrincipalTag/WorkloadAccount}::*",
      "0|DEPLOYMENT#$${aws:PrincipalTag/WorkloadAccount}::*",
      "1|DEPLOYMENT#$${aws:PrincipalTag/WorkloadAccount}::*",
      "0|METADATA#$${aws:PrincipalTag/WorkloadAccount}::*",
      "MODULE#$${aws:PrincipalTag/WorkloadAccount}::*",
      "PROJECT#$${aws:PrincipalTag/WorkloadAccount}",
    ]
    change_records = [
      "DESTROY#$${aws:PrincipalTag/WorkloadAccount}::*",
      "APPLY#$${aws:PrincipalTag/WorkloadAccount}::*",
      "PLAN#$${aws:PrincipalTag/WorkloadAccount}::*",
      "MUTATE#$${aws:PrincipalTag/WorkloadAccount}::*",
    ]
    events = [
      "EVENT#$${aws:PrincipalTag/WorkloadAccount}::*",
    ]
  }
}

#trivy:ignore:aws-iam-no-policy-wildcards
resource "aws_iam_policy" "module_read" {
  count = var.is_primary_region ? 1 : 0

  name        = "infraweave-${var.environment}-module-read"
  description = "Read modules catalog (DynamoDB) and module artifacts (S3) plus central config"

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid    = "ModulesCatalog"
        Effect = "Allow"
        Action = [
          "dynamodb:Query",
          "dynamodb:GetItem",
        ]
        Resource = [
          aws_dynamodb_table.config.arn,
          aws_dynamodb_table.modules.arn,
          "${aws_dynamodb_table.modules.arn}/index/*",
          aws_dynamodb_table.policies.arn,
          "${aws_dynamodb_table.policies.arn}/index/*",
        ]
      },
      {
        Sid    = "ModulesArtifacts"
        Effect = "Allow"
        Action = [
          "s3:GetObject",
          "s3:ListBucket",
        ]
        Resource = [
          aws_s3_bucket.modules_bucket.arn,
          "${aws_s3_bucket.modules_bucket.arn}/*",
          aws_s3_bucket.policies_bucket.arn,
          "${aws_s3_bucket.policies_bucket.arn}/*",
          aws_s3_bucket.providers_bucket.arn,
          "${aws_s3_bucket.providers_bucket.arn}/*",
        ]
      },
    ]
  })
}

resource "aws_iam_policy" "module_write" {
  count = var.is_primary_region ? 1 : 0

  name        = "infraweave-${var.environment}-module-write"
  description = "Publish/update modules catalog entries"

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect = "Allow"
        Action = [
          "dynamodb:PutItem",
          "dynamodb:UpdateItem",
          "dynamodb:DeleteItem",
        ]
        Resource = [
          aws_dynamodb_table.modules.arn,
        ]
      },
    ]
  })
}

resource "aws_iam_policy" "publish_access" {
  count = var.is_primary_region ? 1 : 0

  name        = "infraweave-${var.environment}-publish-access"
  description = "Publish/update catalog entries and artifacts, scoped by PublishType and PublishName session tags"

  # TODO: Make latest/current catalog items fully resource-scoped by moving the
  # resource name into the partition key, e.g. LATEST_MODULE#<name>,
  # LATEST_STACK#<name>, LATEST_PROVIDER#<name>, CURRENT_POLICY#<name>.
  # DynamoDB IAM can only restrict item access with dynamodb:LeadingKeys, which
  # evaluates partition keys, not sort keys. The current shared PKs
  # LATEST_MODULE, LATEST_STACK, LATEST_PROVIDER, and CURRENT therefore remain
  # type-scoped here and rely on application-layer publish authorization for
  # name-level enforcement.
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid    = "WriteScopedModuleCatalogItems"
        Effect = "Allow"
        Action = [
          "dynamodb:PutItem",
          "dynamodb:UpdateItem",
          "dynamodb:DeleteItem",
          "dynamodb:TransactWriteItems",
        ]
        Resource = local.custom_policy_dynamodb_arns.modules
        Condition = {
          StringEquals = {
            "aws:PrincipalTag/PublishType" = ["module", "stack"]
          }
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = [
              "MODULE#$${aws:PrincipalTag/PublishTrack}::$${aws:PrincipalTag/PublishName}",
              "LATEST_MODULE",
              "LATEST_STACK",
            ]
          }
        }
      },
      {
        Sid    = "WriteScopedProviderCatalogItems"
        Effect = "Allow"
        Action = [
          "dynamodb:PutItem",
          "dynamodb:UpdateItem",
          "dynamodb:DeleteItem",
          "dynamodb:TransactWriteItems",
        ]
        Resource = local.custom_policy_dynamodb_arns.modules
        Condition = {
          StringEquals = {
            "aws:PrincipalTag/PublishType" = "provider"
          }
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = [
              "PROVIDER#$${aws:PrincipalTag/PublishName}*",
              "LATEST_PROVIDER",
            ]
          }
        }
      },
      {
        Sid    = "WriteScopedPolicyCatalogItems"
        Effect = "Allow"
        Action = [
          "dynamodb:PutItem",
          "dynamodb:UpdateItem",
          "dynamodb:DeleteItem",
          "dynamodb:TransactWriteItems",
        ]
        Resource = local.custom_policy_dynamodb_arns.policies
        Condition = {
          StringEquals = {
            "aws:PrincipalTag/PublishType" = "policy"
          }
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = [
              "POLICY#$${aws:PrincipalTag/PublishName}*",
              "CURRENT",
            ]
          }
        }
      },
      {
        Sid    = "ReadGlobalCatalogForPublishValidation"
        Effect = "Allow"
        Action = [
          "dynamodb:GetItem",
          "dynamodb:Query",
        ]
        Resource = concat(
          [
            aws_dynamodb_table.config.arn,
          ],
          local.custom_policy_dynamodb_arns.modules,
          local.custom_policy_dynamodb_arns.module_indexes,
          local.custom_policy_dynamodb_arns.policies,
          local.custom_policy_dynamodb_arns.policy_indexes,
        )
      },
      {
        Sid    = "WriteScopedModuleArtifacts"
        Effect = "Allow"
        Action = [
          "s3:PutObject",
        ]
        Resource = local.custom_policy_s3_arns.module_publish_objects
        Condition = {
          StringEquals = {
            "aws:PrincipalTag/PublishType" = ["module", "stack", "provider"]
          }
        }
      },
      {
        Sid    = "WriteScopedPolicyArtifacts"
        Effect = "Allow"
        Action = [
          "s3:PutObject",
        ]
        Resource = local.custom_policy_s3_arns.policy_publish_objects
        Condition = {
          StringEquals = {
            "aws:PrincipalTag/PublishType" = "policy"
          }
        }
      },
      {
        Sid    = "WriteProviderCacheArtifacts"
        Effect = "Allow"
        Action = [
          "s3:PutObject",
        ]
        Resource = local.custom_policy_s3_arns.provider_publish_objects
      },
      {
        Sid    = "ReadGlobalArtifactsForPublishValidation"
        Effect = "Allow"
        Action = [
          "s3:GetObject",
          "s3:ListBucket",
        ]
        Resource = concat(
          local.custom_policy_s3_arns.module_artifacts,
          local.custom_policy_s3_arns.policy_artifacts,
          local.custom_policy_s3_arns.provider_artifacts,
        )
      },
      {
        Sid    = "UseCentralKmsForPublishing"
        Effect = "Allow"
        Action = [
          "kms:Decrypt",
          "kms:GenerateDataKey*",
        ]
        Resource = [aws_kms_key.central.arn]
      },
    ]
  })
}

#trivy:ignore:aws-iam-no-policy-wildcards
resource "aws_iam_policy" "workload_read" {
  count = var.is_primary_region ? 1 : 0

  name        = "infraweave-${var.environment}-workload-read"
  description = "Read deployments and change records, scoped to the caller's WorkloadAccount session tag"

  # TODO: Prefer region-specific API hostnames, e.g.
  # us-west-2.api.example.com and eu-west-1.api.example.com, instead of carrying
  # the target region in the request path. That would let each regional API
  # deployment keep these workload policies strictly region-local while any
  # global UI/API layer fans out to regional endpoints for aggregate views.
  # Until then, reads are account-scoped across regions. Writes are temporarily
  # relaxed the same way below for the single-endpoint deployment model.
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid    = "DeploymentsRead"
        Effect = "Allow"
        Action = [
          "dynamodb:Query",
          "dynamodb:GetItem",
        ]
        Resource = concat(
          local.custom_policy_dynamodb_arns.deployments,
          local.custom_policy_dynamodb_arns.deployment_indexes,
        )
        Condition = {
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = local.workload_policy_leading_keys.deployments_read
          }
        }
      },
      {
        Sid    = "ChangeRecordsRead"
        Effect = "Allow"
        Action = [
          "dynamodb:Query",
          "dynamodb:GetItem",
        ]
        Resource = concat(
          local.custom_policy_dynamodb_arns.change_records,
          local.custom_policy_dynamodb_arns.change_record_indexes,
        )
        Condition = {
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = local.workload_policy_leading_keys.change_records
          }
        }
      },
      {
        Sid    = "ModulesCatalogRead"
        Effect = "Allow"
        Action = [
          "dynamodb:Query",
          "dynamodb:GetItem",
        ]
        Resource = concat(
          local.custom_policy_dynamodb_arns.modules,
          local.custom_policy_dynamodb_arns.module_indexes,
        )
      },
      {
        Sid    = "EventsRead"
        Effect = "Allow"
        Action = [
          "dynamodb:Query",
          "dynamodb:GetItem",
        ]
        Resource = local.custom_policy_dynamodb_arns.events
        Condition = {
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = local.workload_policy_leading_keys.events
          }
        }
      },
      {
        Sid    = "UseCentralKmsForWorkloadData"
        Effect = "Allow"
        Action = [
          "kms:Decrypt",
          "kms:GenerateDataKey*",
        ]
        Resource = ["arn:aws:kms:*:${local.central_account_id}:key/*"]
      },
    ]
  })
}

resource "aws_iam_policy" "workload_write" {
  count = var.is_primary_region ? 1 : 0

  name        = "infraweave-${var.environment}-workload-write"
  description = "Write deployments, change records, and events, scoped to the caller's WorkloadAccount session tag"

  # TODO: Re-tighten write leading keys to ::${var.region} once the API is
  # region-routed by hostname/backend. The single public endpoint can currently
  # dispatch mutations for multiple regions, so writes are temporarily
  # account-scoped across regions just like reads.
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid    = "DeploymentsWrite"
        Effect = "Allow"
        Action = [
          "dynamodb:PutItem",
          "dynamodb:UpdateItem",
          "dynamodb:DeleteItem",
          "dynamodb:TransactWriteItems",
        ]
        Resource = local.custom_policy_dynamodb_arns.deployments
        Condition = {
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = local.workload_policy_leading_keys.deployments_write
          }
        }
      },
      {
        Sid    = "ChangeRecordsWrite"
        Effect = "Allow"
        Action = [
          "dynamodb:PutItem",
          "dynamodb:UpdateItem",
          "dynamodb:DeleteItem",
          "dynamodb:TransactWriteItems",
        ]
        Resource = local.custom_policy_dynamodb_arns.change_records
        Condition = {
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = local.workload_policy_leading_keys.change_records
          }
        }
      },
      {
        Sid    = "EventsWrite"
        Effect = "Allow"
        Action = [
          "dynamodb:PutItem",
          "dynamodb:UpdateItem",
          "dynamodb:DeleteItem",
          "dynamodb:TransactWriteItems",
        ]
        Resource = local.custom_policy_dynamodb_arns.events
        Condition = {
          "ForAllValues:StringLike" = {
            "dynamodb:LeadingKeys" = local.workload_policy_leading_keys.events
          }
        }
      },
      {
        Sid    = "ChangeRecordsArtifacts"
        Effect = "Allow"
        Action = [
          "s3:PutObject",
          "s3:GetObject",
        ]
        Resource = local.custom_policy_s3_arns.change_record_workload_objects
      },
      {
        Sid      = "PublishNotifications"
        Effect   = "Allow"
        Action   = ["sns:Publish"]
        Resource = [local.notification_topic_arn]
      },
    ]
  })
}

resource "aws_iam_policy" "workload_launch_runner" {
  count = var.is_primary_region ? 1 : 0

  name        = "infraweave-${var.environment}-workload-launch-runner"
  description = "Allow launching runners, scoped to the caller's WorkloadAccount session tag"

  # TODO: Re-tighten write leading keys to ::${var.region} once the API is
  # region-routed by hostname/backend. The single public endpoint can currently
  # dispatch mutations for multiple regions, so writes are temporarily
  # account-scoped across regions just like reads.
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid    = "AssumeWorkloadRoleForLaunchingRunner"
        Effect = "Allow"
        Action = [
          "sts:AssumeRole",
          "sts:TagSession",
        ]
        Resource = local.workload_runner_launch_role_arns
      },
    ]
  })
}


# assume roles per runner
resource "aws_iam_role" "runner_workload_role" {
  count = var.is_primary_region ? 1 : 0

  name = local.runner_workload_role_name

  # Session must carry a WorkloadAccount tag whose value equals the caller's
  # account id. Identity policies use $${aws:PrincipalTag/WorkloadAccount} in
  # dynamodb:LeadingKeys / S3 prefixes to scope reads/writes to that account.
  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid    = "AssumeWithWorkloadAccountTag"
        Effect = "Allow"
        Action = [
          "sts:AssumeRole",
          "sts:TagSession",
        ]
        Principal = {
          AWS = "*"
        }
        Condition = {
          StringEquals = {
            "aws:PrincipalOrgID"             = local.organization_id
            "aws:RequestTag/WorkloadAccount" = "$${aws:PrincipalAccount}"
          }
          StringLike = {
            "aws:PrincipalArn" = "arn:aws:iam::*:role/ecs-infraweave-${var.environment}-service-role"
          }
          "ForAllValues:StringEquals" = {
            "aws:TagKeys" = ["WorkloadAccount"]
          }
          Null = {
            "aws:RequestTag/WorkloadAccount" = "false"
          }
        }
      },
    ]
  })
}

resource "aws_iam_role_policy_attachment" "runner" {
  for_each = var.is_primary_region ? {
    module_read    = aws_iam_policy.module_read[0].arn
    workload_read  = aws_iam_policy.workload_read[0].arn
    workload_write = aws_iam_policy.workload_write[0].arn
  } : {}

  role       = aws_iam_role.runner_workload_role[0].name
  policy_arn = each.value
}

resource "aws_iam_role" "api_workload_role" {
  count = var.is_primary_region ? 1 : 0

  name = local.api_workload_role_name

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid    = "AssumeWithWorkloadAccountTagFromInternalApi"
        Effect = "Allow"
        Action = [
          "sts:AssumeRole",
          "sts:TagSession",
        ]
        Principal = {
          AWS = "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}"
        }
        Condition = {
          StringEquals = {
            "aws:PrincipalAccount"           = local.central_account_id
            "aws:RequestTag/WorkloadAccount" = local.workload_account_ids
          }
          "ForAllValues:StringEquals" = {
            "aws:TagKeys" = ["WorkloadAccount"]
          }
          Null = {
            "aws:RequestTag/WorkloadAccount" = "false"
          }
        }
      },
    ]
  })
}

resource "aws_iam_role_policy_attachment" "api_workload" {
  for_each = var.is_primary_region ? {
    workload_read          = aws_iam_policy.workload_read[0].arn
    workload_write         = aws_iam_policy.workload_write[0].arn
    workload_launch_runner = aws_iam_policy.workload_launch_runner[0].arn
  } : {}

  role       = aws_iam_role.api_workload_role[0].name
  policy_arn = each.value
}

resource "aws_iam_role" "api_publish_role" {
  count = var.is_primary_region ? 1 : 0

  name = local.api_publish_role_name

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid    = "AssumeWithPublishScopeTagsFromInternalApi"
        Effect = "Allow"
        Action = [
          "sts:AssumeRole",
          "sts:TagSession",
        ]
        Principal = {
          AWS = "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}"
        }
        Condition = {
          StringEquals = {
            "aws:PrincipalAccount"       = local.central_account_id
            "aws:RequestTag/PublishType" = ["module", "stack", "provider", "policy"]
          }
          StringLike = {
            "aws:RequestTag/PublishName"  = "?*"
            "aws:RequestTag/PublishTrack" = "?*"
          }
          "ForAllValues:StringEquals" = {
            "aws:TagKeys" = ["PublishType", "PublishName", "PublishTrack"]
          }
          Null = {
            "aws:RequestTag/PublishType"  = "false"
            "aws:RequestTag/PublishName"  = "false"
            "aws:RequestTag/PublishTrack" = "false"
          }
        }
      },
    ]
  })
}

resource "aws_iam_role_policy_attachment" "api_publish" {
  count = var.is_primary_region ? 1 : 0

  role       = aws_iam_role.api_publish_role[0].name
  policy_arn = aws_iam_policy.publish_access[0].arn
}


# The role the reconciler assumes per project, tagged with the project's
# account. Identity policies use $${aws:PrincipalTag/WorkloadAccount} in
# dynamodb:LeadingKeys / S3 prefixes to scope reads/writes to that account.
resource "aws_iam_role" "reconciler_workload_role" {
  count = var.is_primary_region ? 1 : 0

  name = local.reconciler_workload_role_name

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid    = "AssumeWithWorkloadAccountTagFromReconciler"
        Effect = "Allow"
        Action = [
          "sts:AssumeRole",
          "sts:TagSession",
        ]
        Principal = {
          AWS = module.reconciler.role_arn
        }
        Condition = {
          StringEquals = {
            "aws:PrincipalAccount"           = local.central_account_id
            "aws:RequestTag/WorkloadAccount" = local.workload_account_ids
          }
          "ForAllValues:StringEquals" = {
            "aws:TagKeys" = ["WorkloadAccount"]
          }
          Null = {
            "aws:RequestTag/WorkloadAccount" = "false"
          }
        }
      },
    ]
  })
}

resource "aws_iam_role_policy_attachment" "reconciler" {
  for_each = var.is_primary_region ? {
    workload_read          = aws_iam_policy.workload_read[0].arn # need to read deployments
    workload_write         = aws_iam_policy.workload_write[0].arn
    workload_launch_runner = aws_iam_policy.workload_launch_runner[0].arn
  } : {}

  role       = aws_iam_role.reconciler_workload_role[0].name
  policy_arn = each.value
}
