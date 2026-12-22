
variable "environment" {
  type        = string
  description = "Environment for InfraWeave, e.g. dev, test, prod"
}

variable "region" {
  type        = string
  description = "AWS region for the S3 bucket hosting the frontend assets"
}

variable "account_id" {
  type        = string
  description = "AWS account ID hosting the frontend bucket and distribution"
}

variable "domain_name" {
  type        = string
  description = "Custom domain the frontend is served from, e.g. app.example.com. Must match the ACM certificate and is used as the CloudFront alias and the Cognito callback origin."
}

variable "acm_certificate_arn" {
  type        = string
  description = "ARN of an ACM certificate for domain_name. Must live in us-east-1 (CloudFront requirement) and be validated. See README for the one-time creation step."

  validation {
    condition     = can(regex("^arn:aws:acm:us-east-1:", var.acm_certificate_arn))
    error_message = "acm_certificate_arn must be an ACM certificate in us-east-1 (required by CloudFront)."
  }
}

variable "oidc_allowed_github_repos" {
  type        = list(string)
  description = "GitHub repos (owner/name) allowed to assume the deploy role via OIDC, e.g. [\"infraweave-io/infraweave-frontend\"]."
  default     = []
}

variable "create_github_oidc_provider" {
  type        = bool
  description = "Create the GitHub OIDC provider in this module. Set false to reuse an existing token.actions.githubusercontent.com provider in the account (e.g. the one created by the oidc module)."
  default     = false
}

variable "enable_s3_force_destroy" {
  type        = bool
  description = "Allow Terraform to destroy the bucket even when it still contains objects (previews / assets)."
  default     = false
}

variable "price_class" {
  type        = string
  description = "CloudFront price class controlling edge-location coverage."
  default     = "PriceClass_100"
}

variable "enable_waf" {
  type        = bool
  description = "Attach a CLOUDFRONT-scoped WAF that blocks by default and only allows requests from waf_allowed_ip_cidrs (plus AWS managed protections)."
  default     = false
}

variable "waf_allowed_ip_cidrs" {
  type        = list(string)
  description = "IPv4 CIDRs allowed to reach the frontend when enable_waf is true, e.g. [\"203.0.113.4/32\", \"198.51.100.0/24\"]. Everything else is blocked."
  default     = []

  validation {
    condition     = !var.enable_waf || length(var.waf_allowed_ip_cidrs) > 0
    error_message = "waf_allowed_ip_cidrs must contain at least one CIDR when enable_waf is true (otherwise the default-block WAF locks everyone out)."
  }
}

variable "waf_ci_allowed_ip_cidrs" {
  type        = list(string)
  description = "IPv4 CIDRs of CI runners, e.g. the \"actions\" IPv4 ranges from https://api.github.com/meta. Requests from them reach /api/* only with an x-infraweave-ci header matching waf_ci_header_values. Both must be set to enable this; at most 10000 entries."
  default     = []

  validation {
    condition     = length(var.waf_ci_allowed_ip_cidrs) <= 10000
    error_message = "waf_ci_allowed_ip_cidrs can hold at most 10000 CIDRs (the WAF IP set limit)."
  }
}

variable "waf_ci_header_values" {
  type        = list(string)
  description = "Accepted values of the x-infraweave-ci header for requests from waf_ci_allowed_ip_cidrs. Give CI jobs the value via INFRAWEAVE_CI_HEADER. List two only while rotating."
  default     = []
  sensitive   = true

  validation {
    condition     = length(var.waf_ci_header_values) <= 2 && alltrue([for v in var.waf_ci_header_values : can(regex("^[A-Za-z0-9_-]{32,190}$", v))])
    error_message = "waf_ci_header_values takes at most 2 values, each 32-190 characters of [A-Za-z0-9_-]."
  }
}

variable "enable_api_proxy" {
  type        = bool
  description = "Proxy /api/* on this distribution to the web API Gateway at api_gateway_url, so browser API calls are same-origin and pass through the same WAF as the frontend. The frontend's API URL must then be https://<domain_name>."
  default     = false
}

variable "api_gateway_url" {
  type        = string
  description = "Invoke URL of the web API Gateway $default stage, e.g. https://abc123.execute-api.us-west-2.amazonaws.com/. Required when enable_api_proxy is true."
  default     = null

  validation {
    condition     = !var.enable_api_proxy || can(regex("^https://[^/]+/?$", var.api_gateway_url))
    error_message = "api_gateway_url must be an https:// URL with no path (the $default stage invoke URL) when enable_api_proxy is true."
  }
}

variable "api_forward_host_header" {
  type        = bool
  description = "Forward the viewer's Host header to the API origin. Requires api_gateway_url to be the regional endpoint of an API Gateway custom domain named domain_name; lets IAM (SigV4) requests through the proxy pass signature validation."
  default     = false
}

variable "api_origin_verify_secret" {
  type        = string
  description = "Secret sent to the API origin in the x-origin-verify header, so the API can reject requests that did not come through this distribution. Null sends no header."
  default     = null
  sensitive   = true
}

variable "waf_rate_limit" {
  type        = number
  description = "Maximum /api/* requests per Authorization token in a 5-minute window before the WAF blocks that token's requests."
  default     = 2000

  validation {
    condition     = var.waf_rate_limit >= 10
    error_message = "waf_rate_limit must be at least 10 (the WAF minimum)."
  }
}

variable "api_chat_origin_url" {
  type        = string
  description = "Optional separate origin for /api/v1/chat, e.g. the primary region's API when api_gateway_url routes to the closest of several regions but chat runs in one. Same form as api_gateway_url (https://host, no path). When api_forward_host_header is true, this must be the primary region's regional endpoint of the same API custom domain as api_gateway_url (the Host header is forwarded to it, and API Gateway needs it to find the custom domain), not a plain invoke URL."
  default     = null

  validation {
    condition     = var.api_chat_origin_url == null || can(regex("^https://[^/]+/?$", var.api_chat_origin_url))
    error_message = "api_chat_origin_url must be an https:// URL with no path."
  }
}
