
output "bucket_name" {
  description = "Name of the S3 bucket hosting the frontend assets"
  value       = aws_s3_bucket.frontend.bucket
}

output "cloudfront_distribution_id" {
  description = "CloudFront distribution ID (used by CI for cache invalidation)"
  value       = aws_cloudfront_distribution.frontend.id
}

output "cloudfront_domain_name" {
  description = "CloudFront distribution domain (point domain_name's DNS at this)"
  value       = aws_cloudfront_distribution.frontend.domain_name
}

output "site_url" {
  description = "Public URL of the production site"
  value       = "https://${var.domain_name}"
}

output "cognito_callback_url" {
  description = "Callback URL to register on the Cognito app client for production login"
  value       = "https://${var.domain_name}/callback"
}

output "deploy_role_arn" {
  description = "IAM role ARN for the GitHub Actions deploy workflows (AWS_ROLE_ARN variable)"
  value       = aws_iam_role.deploy.arn
}

output "waf_web_acl_arn" {
  description = "ARN of the CLOUDFRONT-scoped WAF web ACL attached to the distribution (null when enable_waf is false)"
  value       = var.enable_waf ? aws_wafv2_web_acl.frontend[0].arn : null
}

output "api_base_url" {
  description = "Base URL the frontend should use for API calls when enable_api_proxy is true (null otherwise)"
  value       = var.enable_api_proxy ? "https://${var.domain_name}" : null
}
