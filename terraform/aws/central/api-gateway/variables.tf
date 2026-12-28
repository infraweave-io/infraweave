variable "events_table_name" {
  type = string
}

variable "modules_table_name" {
  type = string
}

variable "deployments_table_name" {
  type = string
}

variable "policies_table_name" {
  type = string
}

variable "change_records_table_name" {
  type = string
}

variable "config_table_name" {
  type = string
}

variable "region" {
  type = string
}

variable "account_id" {
  type = string
}

variable "environment" {
  type = string
}

variable "modules_s3_bucket" {
  type = string
}

variable "policies_s3_bucket" {
  type = string
}

variable "change_records_s3_bucket" {
  type = string
}

variable "providers_s3_bucket" {
  type = string
}

variable "central_account_id" {
  type = string
}

variable "notification_topic_arn" {
  type = string
}

// variable "is_primary_region" removed

// variable "identity_center_enabled" removed

// variable "identity_center_metadata_url" removed

variable "auth_issuer_url" {
  description = "OIDC issuer URL for JWT validation (e.g., https://cognito-idp.us-west-2.amazonaws.com/us-west-2_xxx)"
  type        = string
}

variable "auth_client_id" {
  description = "OIDC client ID used as the JWT audience"
  type        = string
}

variable "m2m_bridge_client_id" {
  description = "App client id of the Cognito CI bridge client. When set, it is added to the JWT authorizer's audience. Empty (the default) adds nothing. Set it together with enable_auth_exchange."
  type        = string
  default     = ""
}

variable "enable_auth_exchange" {
  description = "Create the POST /api/v1/auth/exchange route. A separate flag rather than derived from m2m_bridge_client_id, which is unknown at plan time while the bridge client is being created and so cannot drive count."
  type        = bool
  default     = false
}

variable "auth_exchange_authorizer" {
  description = "JWT authorizer (issuer and audience) on POST /api/v1/auth/exchange. Null (the default) means authorization NONE. When set, clients must send the CI token as Authorization: Bearer as well as in the body. Only used when enable_auth_exchange is true."
  type = object({
    issuer_url = string
    audience   = string
  })
  default = null
}

variable "auth_exchange_throttle_burst_limit" {
  description = "Burst limit for POST /api/v1/auth/exchange, shared by all callers. Only used when enable_auth_exchange is true."
  type        = number
  default     = 20
}

variable "auth_exchange_throttle_rate_limit" {
  description = "Steady-state requests per second for POST /api/v1/auth/exchange, shared by all callers. Only used when enable_auth_exchange is true."
  type        = number
  default     = 10
}

variable "auth_domain" {
  description = "Auth domain for frontend login redirects"
  type        = string
  default     = ""
}

variable "cors_allow_origins" {
  description = "List of allowed origins for CORS. Must be explicit origins; \"*\" is rejected because it is unsafe combined with the Authorization header."
  type        = list(string)

  validation {
    condition     = length(var.cors_allow_origins) > 0 && !contains(var.cors_allow_origins, "*")
    error_message = "cors_allow_origins must contain at least one explicit origin and may not include \"*\"."
  }
}

variable "identity_center_instance_arn" {
  description = "IAM Identity Center instance ARN (if in different region)"
  type        = string
  default     = ""
}

variable "identity_center_region" {
  description = "AWS region where IAM Identity Center is enabled"
  type        = string
  default     = ""
}

variable "identity_center_identity_store_id" {
  description = "IAM Identity Center Identity Store ID (e.g., d-xxxxxxxxxx)"
  type        = string
  default     = ""
}

variable "api_lambda_function_name" {
  description = "Name of the API Lambda function to invoke for backend operations"
  type        = string
}

variable "chat_lambda_function_name" {
  description = "Name of the Chat Lambda function to invoke for Bedrock-powered chat"
  type        = string
}

variable "user_pool_domain" {
  description = "Deprecated: Use auth_domain instead."
  type        = string
  default     = ""
}

variable "enable_write_routes" {
  description = "Create the API's write routes: publish (module, stack, provider, policy), deprecate (module, stack) and deployment operations (apply, plan, destroy, reapply). When false they are not created and API Gateway returns 404 for them; reads, chat, auth/token and provider download are unaffected."
  type        = bool
  default     = false
}

variable "throttle_rate_limit" {
  description = "Steady-state requests per second for the whole API stage, shared by all callers. Lower it so the API Lambda cannot use up the account's shared Lambda concurrency."
  type        = number
  default     = 10000
}

variable "throttle_burst_limit" {
  description = "Burst limit for the whole API stage, shared by all callers."
  type        = number
  default     = 5000
}

variable "custom_domain_name" {
  description = "Optional custom domain for the API. Set it to the frontend's domain to let the CloudFront /api/* proxy forward the Host header, which IAM (SigV4) requests through CloudFront need. DNS stays pointed at CloudFront."
  type        = string
  default     = null
}

variable "custom_domain_certificate_arn" {
  description = "ACM certificate ARN for custom_domain_name, in the API's region. When null, the module creates one, validated by the domain's existing ACM DNS validation record."
  type        = string
  default     = null
}

variable "enable_chat" {
  description = "Create the POST /api/v1/chat route to the Chat Lambda. Turn off in regions without the Chat Lambda."
  type        = bool
  default     = true
}

variable "enforce_route_scopes" {
  description = "Set authorization_scopes on every JWT route (one scope per route, e.g. iw/read, iw/changes, iw/apply or iw/module:publish; see the route_scopes local). A token then needs the route's scope, so this locks out every caller whose token has no scope claim, which includes Cognito ID tokens. Enable only once human callers send tokens with scopes."
  type        = bool
  default     = false
}

variable "enable_waf" {
  description = "Attach an AWS WAFv2 web ACL (managed rules + per-IP rate limit) to the API Gateway stage. Disabled by default to avoid the ~$5/Web ACL + ~$1/rule monthly cost; enable for production."
  type        = bool
  default     = false
}

variable "waf_rate_limit_per_ip" {
  description = "WAF rate-based rule limit: max requests per 5-minute window per source IP before blocking. Only used when enable_waf is true."
  type        = number
  default     = 2000

  validation {
    condition     = var.waf_rate_limit_per_ip >= 100 && var.waf_rate_limit_per_ip <= 2000000000
    error_message = "waf_rate_limit_per_ip must be between 100 and 2,000,000,000 (AWS WAF limits)."
  }
}
