# HTTP API (API Gateway v2)
resource "aws_apigatewayv2_api" "main" {
  name          = "infraweave-webserver-api-${var.environment}"
  protocol_type = "HTTP"
  description   = "HTTP API Gateway for Infraweave"

  # API Gateway answers CORS preflights itself from this config, so there are no
  # OPTIONS routes and preflights never invoke the Lambda.
  cors_configuration {
    allow_origins  = var.cors_allow_origins
    allow_methods  = ["GET", "POST", "PUT", "OPTIONS"]
    allow_headers  = ["content-type", "authorization"]
    max_age        = 300
    expose_headers = ["X-Trace-Id", "X-Next-Token"]
  }

  region = var.region
}

# JWT Authorizer
resource "aws_apigatewayv2_authorizer" "jwt" {
  api_id           = aws_apigatewayv2_api.main.id
  authorizer_type  = "JWT"
  identity_sources = ["$request.header.Authorization"]
  name             = "jwt-authorizer"

  # Cognito access tokens carry no aud; API Gateway matches their client_id
  # against this list instead. The CI bridge client is added so the tokens it
  # mints (POST /api/v1/auth/exchange) pass the same authorizer as user tokens.
  jwt_configuration {
    audience = concat([var.auth_client_id], compact([var.m2m_bridge_client_id]))
    issuer   = var.auth_issuer_url
  }

  region = var.region
}

# Optional JWT authorizer for POST /api/v1/auth/exchange only: it checks the CI
# system's own OIDC token (e.g. GitHub Actions), not one of ours.
resource "aws_apigatewayv2_authorizer" "auth_exchange" {
  count = var.enable_auth_exchange && var.auth_exchange_authorizer != null ? 1 : 0

  api_id           = aws_apigatewayv2_api.main.id
  authorizer_type  = "JWT"
  identity_sources = ["$request.header.Authorization"]
  name             = "auth-exchange-jwt-authorizer"

  jwt_configuration {
    audience = [var.auth_exchange_authorizer.audience]
    issuer   = var.auth_exchange_authorizer.issuer_url
  }

  # When it is removed, the route is updated to NONE before this is deleted.
  lifecycle {
    create_before_destroy = true
  }

  region = var.region
}

# OAuth scope each JWT route requires: exactly one per route. Names are the
# user-pool module's resource server scopes (identifier "iw"), and the
# same mapping the API Lambda applies (internal-api route_scopes.rs). Null, i.e.
# no scope check at the gateway, until enforce_route_scopes: Cognito ID tokens
# have no scope claim, so turning this on rejects them on every route. Paths
# without a route of their own (e.g. GET /api/v1/plan/...) reach the Lambda
# through GET /{proxy+} with read only; the Lambda then checks their own scope.
locals {
  route_scope_names = {
    "read"             = ["iw/read"]
    "graph"            = ["iw/graph"]
    "logs"             = ["iw/logs"]
    "changes"          = ["iw/changes"]
    "cost"             = ["iw/cost"]
    "plan"             = ["iw/plan"]
    "apply"            = ["iw/apply"]
    "reapply"          = ["iw/reapply"]
    "destroy"          = ["iw/destroy"]
    "module:publish"   = ["iw/module:publish"]
    "module:promote"   = ["iw/module:promote"]
    "module:deprecate" = ["iw/module:deprecate"]
    "stack:publish"    = ["iw/stack:publish"]
    "stack:promote"    = ["iw/stack:promote"]
    "stack:deprecate"  = ["iw/stack:deprecate"]
    "provider:publish" = ["iw/provider:publish"]
    "policy:publish"   = ["iw/policy:publish"]
  }
  route_scopes = {
    for name, scopes in local.route_scope_names : name => var.enforce_route_scopes ? scopes : null
  }
}

# Lambda Integration - connects to the existing API Lambda
resource "aws_apigatewayv2_integration" "lambda" {
  api_id           = aws_apigatewayv2_api.main.id
  integration_type = "AWS_PROXY"
  integration_uri  = "arn:aws:lambda:${var.region}:${var.account_id}:function:${var.api_lambda_function_name}"

  payload_format_version = "2.0"

  region = var.region
}

# Lambda Integration - connects to the Chat Lambda
resource "aws_apigatewayv2_integration" "chat" {
  count = var.enable_chat ? 1 : 0

  api_id           = aws_apigatewayv2_api.main.id
  integration_type = "AWS_PROXY"
  integration_uri  = "arn:aws:lambda:${var.region}:${var.account_id}:function:${var.chat_lambda_function_name}"

  payload_format_version = "2.0"

  region = var.region
}

# GET /api/v1/modules Route with Authorization
resource "aws_apigatewayv2_route" "modules_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/modules"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/providers Route with Authorization
resource "aws_apigatewayv2_route" "providers_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/providers"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/provider/{track}/{provider_name}/{provider_version} Route with Authorization
resource "aws_apigatewayv2_route" "provider_version_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/provider/{track}/{provider_name}/{provider_version}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/provider/{track}/{provider_name}/{provider_version}/download Route with Authorization
resource "aws_apigatewayv2_route" "provider_download_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/provider/{track}/{provider_name}/{provider_version}/download"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# POST /api/v1/module/publish Route with JWT Authorization
resource "aws_apigatewayv2_route" "module_publish_post" {
  count = var.enable_write_routes ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "POST /api/v1/module/publish"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["module:publish"]

  region = var.region
}

# PUT /api/v1/module/{track}/{module}/{version}/deprecate Route with JWT Authorization
resource "aws_apigatewayv2_route" "module_deprecate_put" {
  count = var.enable_write_routes ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "PUT /api/v1/module/{track}/{module}/{version}/deprecate"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["module:deprecate"]

  region = var.region
}

# POST /api/v1/module/promote Route with JWT Authorization
resource "aws_apigatewayv2_route" "module_promote_post" {
  count = var.enable_write_routes ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "POST /api/v1/module/promote"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["module:promote"]

  region = var.region
}

# GET /api/v1/module/publish/{job_id} Route with AWS_IAM Authorization (for internal/CLI access) - uses API Lambda for read-only status check
resource "aws_apigatewayv2_route" "module_publish_status_get" {
  api_id             = aws_apigatewayv2_api.main.id
  route_key          = "GET /api/v1/module/publish/{job_id}"
  target             = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type = "AWS_IAM"

  region = var.region
}

# GET /api/v1/projects Route with Authorization
resource "aws_apigatewayv2_route" "projects_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/projects"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/stacks Route with Authorization
resource "aws_apigatewayv2_route" "stacks_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/stacks"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/deployments/{project}/{region} Route with Authorization
resource "aws_apigatewayv2_route" "deployments_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/deployments/{project}/{region}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/deployments/history/{project}/{region} Route with Authorization
resource "aws_apigatewayv2_route" "deployments_history_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/deployments/history/{project}/{region}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/deployments/module/{project}/{region}/{module} Route with Authorization
resource "aws_apigatewayv2_route" "deployments_module_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/deployments/module/{project}/{region}/{module}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/deployments/module/{region}/{module} Route with Authorization
# The same lookup without a project list: it reads GlobalModuleIndex, which spans accounts,
# and the Lambda scopes the result to the projects in the caller's token.
resource "aws_apigatewayv2_route" "deployments_module_global_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/deployments/module/{region}/{module}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/fleet/deployments/{region} Route with Authorization
# Every deployment in the region as a summary, for the observability overview: one
# ReverseIndex query instead of one per module. Scoped to the caller's token like the
# route above.
resource "aws_apigatewayv2_route" "fleet_deployments_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/fleet/deployments/{region}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# POST /api/v1/apply Route with Authorization
resource "aws_apigatewayv2_route" "apply_post" {
  count = var.enable_write_routes ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "POST /api/v1/apply"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["apply"]

  region = var.region
}

# POST /api/v1/plan Route with Authorization
resource "aws_apigatewayv2_route" "plan_post" {
  count = var.enable_write_routes ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "POST /api/v1/plan"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["plan"]

  region = var.region
}

# POST /api/v1/destroy Route with Authorization
resource "aws_apigatewayv2_route" "destroy_post" {
  count = var.enable_write_routes ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "POST /api/v1/destroy"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["destroy"]

  region = var.region
}

# POST /api/v1/reapply Route with Authorization
resource "aws_apigatewayv2_route" "reapply_post" {
  count = var.enable_write_routes ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "POST /api/v1/reapply"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["reapply"]

  region = var.region
}

# GET /api/v1/deployment/{project}/{region}/{proxy+} Route with Authorization (greedy for environment/deployment_id with slashes)
resource "aws_apigatewayv2_route" "deployment_describe_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/deployment/{project}/{region}/{proxy+}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/events/{project}/{region}/{proxy+} Route with Authorization (greedy for environment/deployment_id with slashes)
resource "aws_apigatewayv2_route" "events_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/events/{project}/{region}/{proxy+}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/change_record/{project}/{region}/{proxy+} Route with Authorization (greedy for environment/deployment_id/job_id/change_type with slashes)
resource "aws_apigatewayv2_route" "change_record_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/change_record/{project}/{region}/{proxy+}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["changes"]

  region = var.region
}

# GET /api/v1/change_records/{project}/{region}/{proxy+} Route with Authorization (greedy for owner/resource with slashes)
resource "aws_apigatewayv2_route" "change_records_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/change_records/{project}/{region}/{proxy+}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["changes"]

  region = var.region
}

# GET /api/v1/mutation/{project}/{region}/{proxy+} Route with Authorization
resource "aws_apigatewayv2_route" "mutation_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/mutation/{project}/{region}/{proxy+}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["changes"]

  region = var.region
}

# GET /api/v1/mutations/{project}/{region}/{proxy+} Route with Authorization
resource "aws_apigatewayv2_route" "mutations_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/mutations/{project}/{region}/{proxy+}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["changes"]

  region = var.region
}

# GET /api/v1/plans/{project}/{region}/{proxy+} Route with Authorization
resource "aws_apigatewayv2_route" "plans_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/plans/{project}/{region}/{proxy+}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["changes"]

  region = var.region
}

# GET /api/v1/cost/{project}/{region}/{proxy+} Route with Authorization (greedy for environment/deployment_id with slashes)
resource "aws_apigatewayv2_route" "cost_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/cost/{project}/{region}/{proxy+}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["cost"]

  region = var.region
}

# GET /api/v1/costs/{project}/{region} Route with Authorization (cost of every deployment in the account)
resource "aws_apigatewayv2_route" "costs_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/costs/{project}/{region}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["cost"]

  region = var.region
}

# GET /api/v1/cost_tags/{project}/{region} Route with Authorization (cost allocation tag keys)
resource "aws_apigatewayv2_route" "cost_tags_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/cost_tags/{project}/{region}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["cost"]

  region = var.region
}

# GET /api/v1/cost_resources/{project}/{region} Route with Authorization (cost per resource)
resource "aws_apigatewayv2_route" "cost_resources_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/cost_resources/{project}/{region}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["cost"]

  region = var.region
}

# GET /api/v1/logs/{project}/{region}/{job_id} Route with Authorization
resource "aws_apigatewayv2_route" "logs_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/logs/{project}/{region}/{job_id}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["logs"]

  region = var.region
}

# GET /api/v1/module/{track}/{module_name}/{module_version} Route with Authorization
resource "aws_apigatewayv2_route" "module_version_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/module/{track}/{module_name}/{module_version}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/module/{track}/{module_name}/{module_version}/download Route with Authorization
resource "aws_apigatewayv2_route" "module_download_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/module/{track}/{module_name}/{module_version}/download"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/stack/{track}/{stack_name}/{stack_version} Route with Authorization
resource "aws_apigatewayv2_route" "stack_version_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/stack/{track}/{stack_name}/{stack_version}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/stack/{track}/{stack_name}/{stack_version}/download Route with Authorization
resource "aws_apigatewayv2_route" "stack_download_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/stack/{track}/{stack_name}/{stack_version}/download"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/policy/{environment}/{policy_name}/{policy_version} Route with Authorization
resource "aws_apigatewayv2_route" "policy_version_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/policy/{environment}/{policy_name}/{policy_version}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/modules/versions/{track}/{module} Route with Authorization
resource "aws_apigatewayv2_route" "module_versions_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/modules/versions/{track}/{module}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/stacks/versions/{track}/{stack} Route with Authorization
resource "aws_apigatewayv2_route" "stack_versions_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/stacks/versions/{track}/{stack}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/policies/{environment} Route with Authorization
resource "aws_apigatewayv2_route" "policies_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/policies/{environment}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# POST /api/v1/auth/token Route with AWS_IAM Authorization
resource "aws_apigatewayv2_route" "auth_token_post" {
  api_id             = aws_apigatewayv2_api.main.id
  route_key          = "POST /api/v1/auth/token"
  target             = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type = "AWS_IAM"

  region = var.region
}

# POST /api/v1/auth/exchange Route without Authorization, unless
# auth_exchange_authorizer is set
# CI workload login: the caller presents its own OIDC token (e.g. GitHub
# Actions) in the request, which the Lambda verifies against its trusted
# issuers before minting a Cognito token, with or without the authorizer. No
# authorization_scopes: a CI system's token has no iw/* scopes. Only created
# with the bridge client.
# Throttled separately on the stage below.
resource "aws_apigatewayv2_route" "auth_exchange_post" {
  count = var.enable_auth_exchange ? 1 : 0

  api_id             = aws_apigatewayv2_api.main.id
  route_key          = "POST /api/v1/auth/exchange"
  target             = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type = var.auth_exchange_authorizer == null ? "NONE" : "JWT"
  authorizer_id      = one(aws_apigatewayv2_authorizer.auth_exchange[*].id)

  region = var.region
}

# GET /api/v1/auth/access Route with Authorization
# The caller's identity and the scopes it may use in each project (account).
resource "aws_apigatewayv2_route" "auth_access_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/auth/access"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# GET /api/v1/change_record_graph/{project}/{region}/{proxy+} Route with Authorization
resource "aws_apigatewayv2_route" "change_record_graph_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/change_record_graph/{project}/{region}/{proxy+}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["graph"]

  region = var.region
}

# GET /api/v1/deployment_graph/{project}/{region}/{proxy+} Route with Authorization
resource "aws_apigatewayv2_route" "deployment_graph_get" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /api/v1/deployment_graph/{project}/{region}/{proxy+}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["graph"]

  region = var.region
}

# GET /api/v1/meta Route without Authorization
resource "aws_apigatewayv2_route" "meta_get" {
  api_id             = aws_apigatewayv2_api.main.id
  route_key          = "GET /api/v1/meta"
  target             = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type = "NONE"

  region = var.region
}

# POST /api/v1/provider/download Route with JWT Authorization
resource "aws_apigatewayv2_route" "provider_download_post" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "POST /api/v1/provider/download"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

# POST /api/v1/chat Route with JWT Authorization
resource "aws_apigatewayv2_route" "chat_post" {
  count = var.enable_chat ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "POST /api/v1/chat"
  target               = "integrations/${aws_apigatewayv2_integration.chat[0].id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

moved {
  from = aws_apigatewayv2_integration.chat
  to   = aws_apigatewayv2_integration.chat[0]
}

moved {
  from = aws_apigatewayv2_route.chat_post
  to   = aws_apigatewayv2_route.chat_post[0]
}

# GET-only catch-all instead of $default: non-GET requests reach the Lambda only
# through explicit routes, so disabled writes and internal app routes return 404.
resource "aws_apigatewayv2_route" "get_catch_all" {
  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "GET /{proxy+}"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["read"]

  region = var.region
}

moved {
  from = aws_apigatewayv2_route.default
  to   = aws_apigatewayv2_route.get_catch_all
}

# The write routes are created with enable_write_routes, so they moved into
# count.

moved {
  from = aws_apigatewayv2_route.module_publish_post
  to   = aws_apigatewayv2_route.module_publish_post[0]
}

moved {
  from = aws_apigatewayv2_route.module_deprecate_put
  to   = aws_apigatewayv2_route.module_deprecate_put[0]
}

moved {
  from = aws_apigatewayv2_route.apply_post
  to   = aws_apigatewayv2_route.apply_post[0]
}

moved {
  from = aws_apigatewayv2_route.plan_post
  to   = aws_apigatewayv2_route.plan_post[0]
}

moved {
  from = aws_apigatewayv2_route.destroy_post
  to   = aws_apigatewayv2_route.destroy_post[0]
}

moved {
  from = aws_apigatewayv2_route.reapply_post
  to   = aws_apigatewayv2_route.reapply_post[0]
}

# Write routes that previously reached the Lambda through $default.

# POST /api/v1/stack/publish Route with JWT Authorization
resource "aws_apigatewayv2_route" "stack_publish_post" {
  count = var.enable_write_routes ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "POST /api/v1/stack/publish"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["stack:publish"]

  region = var.region
}

# POST /api/v1/provider/publish Route with JWT Authorization
resource "aws_apigatewayv2_route" "provider_publish_post" {
  count = var.enable_write_routes ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "POST /api/v1/provider/publish"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["provider:publish"]

  region = var.region
}

# POST /api/v1/policy/publish Route with JWT Authorization
resource "aws_apigatewayv2_route" "policy_publish_post" {
  count = var.enable_write_routes ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "POST /api/v1/policy/publish"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["policy:publish"]

  region = var.region
}

# PUT /api/v1/stack/{track}/{stack}/{version}/deprecate Route with JWT Authorization
resource "aws_apigatewayv2_route" "stack_deprecate_put" {
  count = var.enable_write_routes ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "PUT /api/v1/stack/{track}/{stack}/{version}/deprecate"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["stack:deprecate"]

  region = var.region
}

# POST /api/v1/stack/promote Route with JWT Authorization
resource "aws_apigatewayv2_route" "stack_promote_post" {
  count = var.enable_write_routes ? 1 : 0

  api_id               = aws_apigatewayv2_api.main.id
  route_key            = "POST /api/v1/stack/promote"
  target               = "integrations/${aws_apigatewayv2_integration.lambda.id}"
  authorization_type   = "JWT"
  authorizer_id        = aws_apigatewayv2_authorizer.jwt.id
  authorization_scopes = local.route_scopes["stack:promote"]

  region = var.region
}

# API Stage
resource "aws_apigatewayv2_stage" "default" {
  api_id      = aws_apigatewayv2_api.main.id
  name        = "$default"
  auto_deploy = true

  access_log_settings {
    destination_arn = aws_cloudwatch_log_group.api_gateway.arn
    format = jsonencode({
      requestId               = "$context.requestId"
      ip                      = "$context.identity.sourceIp"
      userAgent               = "$context.identity.userAgent"
      requestTime             = "$context.requestTime"
      httpMethod              = "$context.httpMethod"
      routeKey                = "$context.routeKey"
      path                    = "$context.path"
      status                  = "$context.status"
      protocol                = "$context.protocol"
      responseLength          = "$context.responseLength"
      responseLatency         = "$context.responseLatency"
      integrationStatus       = "$context.integrationStatus"
      integrationErrorMessage = "$context.integrationErrorMessage"
      authorizerError         = "$context.authorizer.error"
      errorMessage            = "$context.error.message"
      errorResponseType       = "$context.error.responseType"
      # JWT routes only ("-" elsewhere). Shows who still calls without iw/*
      # scopes before api_scope_enforcement = "all".
      tokenUse = "$context.authorizer.claims.token_use"
      clientId = "$context.authorizer.claims.client_id"
      scope    = "$context.authorizer.claims.scope"
    })
  }

  # One bucket shared by all callers; per-client limits are the WAF's
  # rate-based rules (enable_waf here, or the frontend-hosting module's WAF).
  default_route_settings {
    throttling_burst_limit = var.throttle_burst_limit
    throttling_rate_limit  = var.throttle_rate_limit
  }

  # Tighter limits for the routes that invoke the Lambda without one of our
  # tokens: meta, and the CI auth exchange when enabled (unauthenticated unless
  # auth_exchange_authorizer is set).
  route_settings {
    route_key              = aws_apigatewayv2_route.meta_get.route_key
    throttling_burst_limit = 10
    throttling_rate_limit  = 5
  }

  dynamic "route_settings" {
    for_each = aws_apigatewayv2_route.auth_exchange_post[*].route_key

    content {
      route_key              = route_settings.value
      throttling_burst_limit = var.auth_exchange_throttle_burst_limit
      throttling_rate_limit  = var.auth_exchange_throttle_rate_limit
    }
  }

  region = var.region
}

# Certificate for the custom domain when the caller does not pass one. It is
# validated by a DNS record that must already exist: ACM issues one validation
# CNAME per domain and account, shared across regions, so a certificate for the
# same name elsewhere (e.g. CloudFront's in us-east-1) has already created it.
resource "aws_acm_certificate" "custom_domain" {
  count = var.custom_domain_name != null && var.custom_domain_certificate_arn == null ? 1 : 0

  domain_name       = var.custom_domain_name
  validation_method = "DNS"

  lifecycle {
    create_before_destroy = true
  }

  region = var.region
}

resource "aws_acm_certificate_validation" "custom_domain" {
  count = var.custom_domain_name != null && var.custom_domain_certificate_arn == null ? 1 : 0

  certificate_arn = aws_acm_certificate.custom_domain[0].arn

  # Fail well before the 75-minute default if the validation record is missing.
  timeouts {
    create = "15m"
  }

  region = var.region
}

# Optional custom domain, named like the frontend so CloudFront can forward the
# viewer's Host header to it. SigV4 signatures cover Host, so without this an
# IAM-signed request through CloudFront fails signature validation.
resource "aws_apigatewayv2_domain_name" "main" {
  count = var.custom_domain_name != null ? 1 : 0

  domain_name = var.custom_domain_name

  domain_name_configuration {
    certificate_arn = coalesce(var.custom_domain_certificate_arn, one(aws_acm_certificate_validation.custom_domain[*].certificate_arn))
    endpoint_type   = "REGIONAL"
    security_policy = "TLS_1_2"
  }

  region = var.region
}

resource "aws_apigatewayv2_api_mapping" "main" {
  count = var.custom_domain_name != null ? 1 : 0

  api_id      = aws_apigatewayv2_api.main.id
  domain_name = aws_apigatewayv2_domain_name.main[0].id
  stage       = aws_apigatewayv2_stage.default.id

  region = var.region
}

# CloudWatch Log Group for API Gateway
# trivy:ignore:AVD-AWS-0017 Access logs contain only request metadata (IP, path, status, latency); AWS-managed encryption at rest is sufficient.
resource "aws_cloudwatch_log_group" "api_gateway" {
  name              = "/aws/apigateway/infraweave-webserver-${var.environment}"
  retention_in_days = 30

  region = var.region
}

# Lambda Permission for HTTP API
resource "aws_lambda_permission" "api_gateway" {
  statement_id  = "AllowAPIGatewayInvoke"
  action        = "lambda:InvokeFunction"
  function_name = var.api_lambda_function_name
  principal     = "apigateway.amazonaws.com"
  source_arn    = "${aws_apigatewayv2_api.main.execution_arn}/*/*"

  region = var.region
}

# WAFv2 Web ACL for the HTTP API
resource "aws_wafv2_web_acl" "api" {
  count = var.enable_waf ? 1 : 0

  name        = "infraweave-webserver-${var.environment}"
  description = "WAF for Infraweave web API (${var.environment})"
  scope       = "REGIONAL"

  default_action {
    allow {}
  }

  rule {
    name     = "AWSManagedRulesCommonRuleSet"
    priority = 1

    override_action {
      none {}
    }

    statement {
      managed_rule_group_statement {
        name        = "AWSManagedRulesCommonRuleSet"
        vendor_name = "AWS"
      }
    }

    visibility_config {
      cloudwatch_metrics_enabled = true
      metric_name                = "AWSManagedRulesCommonRuleSet"
      sampled_requests_enabled   = true
    }
  }

  rule {
    name     = "AWSManagedRulesKnownBadInputsRuleSet"
    priority = 2

    override_action {
      none {}
    }

    statement {
      managed_rule_group_statement {
        name        = "AWSManagedRulesKnownBadInputsRuleSet"
        vendor_name = "AWS"
      }
    }

    visibility_config {
      cloudwatch_metrics_enabled = true
      metric_name                = "AWSManagedRulesKnownBadInputsRuleSet"
      sampled_requests_enabled   = true
    }
  }

  rule {
    name     = "AWSManagedRulesAmazonIpReputationList"
    priority = 3

    override_action {
      none {}
    }

    statement {
      managed_rule_group_statement {
        name        = "AWSManagedRulesAmazonIpReputationList"
        vendor_name = "AWS"
      }
    }

    visibility_config {
      cloudwatch_metrics_enabled = true
      metric_name                = "AWSManagedRulesAmazonIpReputationList"
      sampled_requests_enabled   = true
    }
  }

  rule {
    name     = "RateLimitPerIP"
    priority = 10

    action {
      block {}
    }

    statement {
      rate_based_statement {
        limit              = var.waf_rate_limit_per_ip
        aggregate_key_type = "IP"
      }
    }

    visibility_config {
      cloudwatch_metrics_enabled = true
      metric_name                = "RateLimitPerIP"
      sampled_requests_enabled   = true
    }
  }

  visibility_config {
    cloudwatch_metrics_enabled = true
    metric_name                = "infraweave-webserver-${var.environment}"
    sampled_requests_enabled   = true
  }

  region = var.region
}

resource "aws_wafv2_web_acl_association" "api" {
  count = var.enable_waf ? 1 : 0

  resource_arn = aws_apigatewayv2_stage.default.arn
  web_acl_arn  = aws_wafv2_web_acl.api[0].arn

  region = var.region
}
