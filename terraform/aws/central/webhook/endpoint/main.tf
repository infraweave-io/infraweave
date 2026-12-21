
terraform {
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
}

data "aws_organizations_organization" "current_org" {}
data "aws_caller_identity" "current" {}
data "aws_region" "current" {}

resource "aws_apigatewayv2_api" "http_api" {
  name          = "github-webhook-api-${var.infraweave_env}"
  protocol_type = "HTTP"

  region = var.region
}

resource "aws_apigatewayv2_integration" "lambda_integration" {
  api_id                 = aws_apigatewayv2_api.http_api.id
  integration_type       = "AWS_PROXY"
  integration_uri        = var.validator_lambda_invoke_arn
  payload_format_version = "2.0"

  region = var.region
}

resource "aws_apigatewayv2_route" "default_route" { # NOSONAR: GitHub calls it unauthenticated; the validator Lambda checks the webhook signature
  api_id    = aws_apigatewayv2_api.http_api.id
  route_key = "POST /webhook"
  target    = "integrations/${aws_apigatewayv2_integration.lambda_integration.id}"

  region = var.region
}

resource "aws_apigatewayv2_deployment" "api_deployment" {
  api_id = aws_apigatewayv2_api.http_api.id

  depends_on = [aws_apigatewayv2_route.default_route]

  region = var.region
}

resource "aws_apigatewayv2_stage" "api_stage" {
  api_id      = aws_apigatewayv2_api.http_api.id
  name        = "$default"
  auto_deploy = true

  access_log_settings {
    destination_arn = aws_cloudwatch_log_group.api_access.arn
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
      errorMessage            = "$context.error.message"
    })
  }

  region = var.region
}

# trivy:ignore:AVD-AWS-0017 Access logs contain only request metadata (IP, path, status, latency); AWS-managed encryption at rest is sufficient.
resource "aws_cloudwatch_log_group" "api_access" {
  name              = "/aws/apigateway/github-webhook-api-${var.infraweave_env}"
  retention_in_days = 30

  region = var.region
}

resource "aws_lambda_permission" "apigw_lambda" {
  statement_id  = "AllowAPIGatewayInvoke"
  action        = "lambda:InvokeFunction"
  function_name = var.validator_lambda_function_name
  principal     = "apigateway.amazonaws.com"
  source_arn    = "${aws_apigatewayv2_api.http_api.execution_arn}/$default/POST/webhook"

  region = var.region
}
