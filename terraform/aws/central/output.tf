output "webserver_frontend_config" {
  description = "Frontend environment variables for React app configuration"
  value = var.enable_api_gw ? try({
    REACT_APP_AWS_REGION      = var.region
    REACT_APP_AUTH_ISSUER_URL = module.api_gw[0].auth_issuer_url
    REACT_APP_AUTH_CLIENT_ID  = module.api_gw[0].auth_client_id
    REACT_APP_AUTH_DOMAIN     = module.api_gw[0].auth_domain
    REACT_APP_API_GATEWAY_URL = module.api_gw[0].api_gateway_url
  }, null) : null
}

output "webserver_auth_issuer_url" {
  description = "OIDC issuer URL"
  value       = var.enable_api_gw ? try(module.api_gw[0].auth_issuer_url, null) : null
}

output "webserver_auth_client_id" {
  description = "OIDC client ID"
  value       = var.enable_api_gw ? try(module.api_gw[0].auth_client_id, null) : null
}

output "webserver_auth_domain" {
  description = "Auth domain for frontend login"
  value       = var.enable_api_gw ? try(module.api_gw[0].auth_domain, null) : null
}

output "webserver_api_gateway_url" {
  description = "API Gateway URL for frontend"
  value       = var.enable_api_gw ? try(module.api_gw[0].api_gateway_url, null) : null
}

output "central_output" {
  value = {
    dynamodb_events_table_name         = resource.aws_dynamodb_table.events.name
    dynamodb_modules_table_name        = resource.aws_dynamodb_table.modules.name
    dynamodb_deployments_table_name    = resource.aws_dynamodb_table.deployments.name
    dynamodb_policies_table_name       = resource.aws_dynamodb_table.policies.name
    dynamodb_change_records_table_name = resource.aws_dynamodb_table.change_records.name
    dynamodb_config_table_name         = resource.aws_dynamodb_table.config.name
    modules_s3_bucket                  = resource.aws_s3_bucket.modules_bucket.bucket
    policies_s3_bucket                 = resource.aws_s3_bucket.policies_bucket.bucket
    change_records_s3_bucket           = resource.aws_s3_bucket.change_records_bucket.bucket
    providers_s3_bucket                = resource.aws_s3_bucket.providers_bucket.bucket
    notification_topic_arn             = local.notification_topic_arn
  }
}

output "webserver_api_custom_domain_target" {
  description = "Regional endpoint host name of the API's custom domain (d-....execute-api.<region>.amazonaws.com), for a latency-based DNS record that the frontend CloudFront uses as origin"
  value       = var.enable_api_gw ? try(module.api_gw[0].custom_domain_target_domain_name, null) : null
}

output "webserver_api_custom_domain_origin_url" {
  description = "Origin URL for the API's custom domain (api_custom_domain_name); pass as api_gateway_url to frontend-hosting together with api_forward_host_header = true"
  value       = var.enable_api_gw ? try(module.api_gw[0].custom_domain_origin_url, null) : null
}

output "api_origin_verify_secret" {
  description = "Secret the frontend CloudFront proxy must send to the web API (api_origin_verify); pass as api_origin_verify_secret to frontend-hosting"
  value       = local.api_origin_verify_secret == "" ? null : local.api_origin_verify_secret
  sensitive   = true
}

output "access_table_name" {
  description = "Name of the web API access table (policies and user entitlements), primary region only; pass as access_table_name to a sign-in trigger that records entitlements. Null outside the primary region."
  value       = var.is_primary_region ? aws_dynamodb_table.access[0].name : null
}

output "access_table_arn" {
  description = "ARN of the web API access table, primary region only. Null outside the primary region."
  value       = var.is_primary_region ? aws_dynamodb_table.access[0].arn : null
}

output "access_table_kms_key_arn" {
  description = "ARN of the KMS key the access table is encrypted with (the central key), primary region only. Null outside the primary region."
  value       = var.is_primary_region ? aws_kms_key.central.arn : null
}

output "frontend_deploy_role_arn" {
  description = "IAM role ARN for the frontend GitHub Actions deploy workflows (set as the AWS_ROLE_ARN repo variable)"
  value       = var.enable_frontend_hosting ? module.frontend_hosting[0].deploy_role_arn : null
}

output "frontend_bucket_name" {
  description = "S3 bucket hosting the frontend assets (set as the S3_BUCKET repo variable)"
  value       = var.enable_frontend_hosting ? module.frontend_hosting[0].bucket_name : null
}

output "frontend_cloudfront_distribution_id" {
  description = "CloudFront distribution ID (set as the CLOUDFRONT_DISTRIBUTION_ID repo variable)"
  value       = var.enable_frontend_hosting ? module.frontend_hosting[0].cloudfront_distribution_id : null
}

output "frontend_cloudfront_domain_name" {
  description = "CloudFront distribution domain — point frontend_domain_name's DNS at this"
  value       = var.enable_frontend_hosting ? module.frontend_hosting[0].cloudfront_domain_name : null
}

output "frontend_site_url" {
  description = "Public URL of the production frontend"
  value       = var.enable_frontend_hosting ? module.frontend_hosting[0].site_url : null
}

output "frontend_cognito_callback_url" {
  description = "Callback URL to register on the Cognito app client for production login"
  value       = var.enable_frontend_hosting ? module.frontend_hosting[0].cognito_callback_url : null
}
