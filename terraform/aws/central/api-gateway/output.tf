
output "api_gateway_url" {
  description = "HTTP API Gateway invoke URL"
  value       = aws_apigatewayv2_stage.default.invoke_url
}

output "api_gateway_execution_arn" {
  description = "HTTP API Gateway execution ARN"
  value       = aws_apigatewayv2_api.main.execution_arn
}

output "auth_issuer_url" {
  description = "OIDC issuer URL used for JWT validation"
  value       = var.auth_issuer_url
}

output "auth_client_id" {
  description = "OIDC client ID (audience)"
  value       = var.auth_client_id
}

output "auth_domain" {
  description = "Auth domain for frontend login redirects"
  value       = var.auth_domain
}

output "frontend_config" {
  description = "Environment variables for frontend configuration"
  value = {
    REACT_APP_AWS_REGION      = var.region
    REACT_APP_AUTH_ISSUER_URL = var.auth_issuer_url
    REACT_APP_AUTH_CLIENT_ID  = var.auth_client_id
    REACT_APP_AUTH_DOMAIN     = var.auth_domain
    REACT_APP_API_GATEWAY_URL = aws_apigatewayv2_stage.default.invoke_url
  }
}

output "custom_domain_origin_url" {
  description = "https:// URL of the custom domain's regional endpoint, for a CloudFront origin that forwards the Host header. Null without custom_domain_name."
  value       = var.custom_domain_name != null ? "https://${aws_apigatewayv2_domain_name.main[0].domain_name_configuration[0].target_domain_name}" : null
}

output "custom_domain_target_domain_name" {
  description = "Regional endpoint host name of the custom domain (d-....execute-api.<region>.amazonaws.com), for DNS records pointing at it. Null without custom_domain_name."
  value       = var.custom_domain_name != null ? aws_apigatewayv2_domain_name.main[0].domain_name_configuration[0].target_domain_name : null
}
