variable "environment" {
  type        = string
  description = "Environment for InfraWeave, e.g. dev, test, prod"
}

variable "region" {
  type        = string
  description = "AWS region"
}

variable "enable_webhook_processor" {
  description = "Create a webhook processor for the region, should be enabled in all regions if enabled in primary"
  type        = bool
  default     = false
}

variable "enable_webhook_processor_endpoint" {
  description = "Create a public webhook endpoint for the region for GitHub application or Gitlab Webhook integration. Only needed for primary, however, it can be enabled in secondary regions as well if you need redundancy. Messages will be routed to the correct region based on the project_map anyway."
  type        = bool
  default     = false
}

variable "oidc_allowed_github_repos" {
  type        = list(string)
  description = "List of allowed GitHub repositories in format [\"SomeOrg/repo\", \"AnotherOrg/another-repo\"] for access to the platform"
  default     = []
}

variable "all_regions" {
  description = "List of all regions that forms the InfraWeave platform"
  type        = list(string)
}

variable "all_workload_projects" {
  description = "List of workload project names to project id + regions, github_repos should to be set when `enable_webhook_processor` is true"
  type = list(
    object({
      project_id          = string
      name                = string
      description         = string
      regions             = list(string)
      github_repos_deploy = list(string)
      github_repos_oidc   = list(string)
    })
  )
}

variable "create_github_oidc_provider" {
  type    = bool
  default = true
}

variable "terraform_state_additional_role_arns" {
  description = "Additional IAM role ARN patterns to allow access to the Terraform state bucket of its own account id within the same organization"
  type        = list(string)
  default = [
    "arn:aws:iam::*:role/aws-reserved/sso.amazonaws.com/*/AWSReservedSSO_AdministratorAccess_*",
  ]
}

variable "is_primary_region" {
  type        = bool
  default     = false
  description = "Whether this region is the primary region for global resources such as roles and OIDC provider"
}

variable "enable_observability" {
  type        = bool
  default     = true
  description = "Enable CloudWatch cross-account observability with OAM sink and dashboard"
}

variable "telemetry_exporter" {
  type        = string
  default     = "none"
  description = "Telemetry exporter for InfraWeave services that export directly (api-chat). Use \"none\" to disable span export or \"aws\" to export traces directly to AWS X-Ray via OTLP HTTP. api-chat has no collector, so \"otlp-http\" is not valid here; see internal_api_telemetry_exporter for the collector-backed Lambda."

  validation {
    condition     = contains(["none", "xray", "xray-otlp", "aws", "otlp-http", "otlp-grpc"], var.telemetry_exporter)
    error_message = "telemetry_exporter must be one of: none, xray, xray-otlp, aws, otlp-http, otlp-grpc."
  }
}

variable "internal_api_telemetry_exporter" {
  type        = string
  default     = "otlp-http"
  description = "Telemetry exporter for the internal-api (webserver-api) Lambda. Defaults to \"otlp-http\" because the internal-api image bundles an OpenTelemetry collector extension (localhost:4318) that forwards to X-Ray. Use \"aws\" for direct export or \"none\" to disable."

  validation {
    condition     = contains(["none", "xray", "xray-otlp", "aws", "otlp-http", "otlp-grpc"], var.internal_api_telemetry_exporter)
    error_message = "internal_api_telemetry_exporter must be one of: none, xray, xray-otlp, aws, otlp-http, otlp-grpc."
  }
}

variable "workload_account_ids" {
  type        = list(string)
  default     = []
  description = "List of workload account IDs to share the observability sink with. Defaults to extracting from all_workload_projects if not provided."
}

variable "enable_api_gw" {
  description = "Enable the web API Gateway with JWT authentication. Requires auth_config to be set when enabled."
  type        = bool
  default     = true
}

variable "enable_waf" {
  description = "Attach an AWS WAFv2 web ACL (managed rules + per-IP rate limit) to the web API Gateway. Disabled by default to avoid the ~$5/Web ACL + ~$1/rule monthly cost per region; enable for production."
  type        = bool
  default     = false
}

variable "waf_rate_limit_per_ip" {
  description = "WAF rate-based rule limit: max requests per 5-minute window per source IP before blocking. Only used when enable_waf is true."
  type        = number
  default     = 2000
}

variable "cors_allow_origins" {
  description = "List of allowed origins for the web API CORS configuration. Must be explicit origins (e.g. https://app.example.com); \"*\" is rejected because it is unsafe combined with the Authorization header."
  type        = list(string)
  default     = ["http://localhost:3000"]

  validation {
    condition     = length(var.cors_allow_origins) > 0 && !contains(var.cors_allow_origins, "*")
    error_message = "cors_allow_origins must contain at least one explicit origin and may not include \"*\"."
  }
}

variable "auth_config" {
  description = "Required OIDC authentication configuration for the web API. Works with any JWT-compatible provider (Cognito, Okta, Auth0, etc.)"
  type = object({
    issuer_url   = string           # Full OIDC issuer URL (e.g., https://cognito-idp.us-west-2.amazonaws.com/us-west-2_xxx, https://dev-123.okta.com/oauth2/default)
    client_id    = string           # OIDC client/application ID (audience for JWT validation)
    domain       = optional(string) # Auth domain for frontend login redirects (e.g., myapp.auth.us-west-2.amazoncognito.com, dev-123.okta.com)
    user_pool_id = optional(string) # Cognito User Pool ID — only needed when using Cognito for admin API operations
  })
}

variable "publish_auth_rego_policy" {
  description = "Rego policy (package infraweave.publish) the web API asks whether a caller may publish; see internal-api/src/publish_auth/README.md. The default denies every publish."
  type        = string
  default     = <<-EOT
    package infraweave.publish

    default allow := false
  EOT
}

variable "api_access_rego_policy" {
  description = "Rego policy (package infraweave.access) the web API asks what a caller may do in a project; see internal-api/src/access/README.md. Null uses the example policy shipped with this module (access.rego)."
  type        = string
  default     = null
}

variable "api_exchange_rego_policy" {
  description = "Rego policy (package infraweave.exchange) for exchanging CI OIDC tokens; see internal-api/src/token_exchange/README.md. Null leaves token exchange unconfigured, so it is refused."
  type        = string
  default     = null
}

variable "chat_api_endpoint" {
  description = "Fallback API Gateway invoke URL to set as INFRAWEAVE_API_ENDPOINT on the Chat Lambda when enable_api_gw is false."
  type        = string
  default     = ""
}

variable "enable_transaction_search" {
  type        = bool
  default     = false
  description = "Enable X-Ray Transaction Search for this account and region, which is what populates the Traces tab in CloudWatch Application Signals. Spans go to a dedicated aws/spans log group, not the service log groups. Off by default because it is account-wide; set telemetry_exporter to \"xray-otlp\" alongside it, since the OTLP endpoint that feeds Transaction Search requires it."
}

variable "transaction_search_indexing_percentage" {
  type        = number
  default     = 0
  description = "Percentage of spans Transaction Search indexes for attribute search. Indexing is the billed portion; at 0 spans are still stored and viewable, just not searchable by attribute."

  validation {
    condition     = var.transaction_search_indexing_percentage >= 0 && var.transaction_search_indexing_percentage <= 100
    error_message = "transaction_search_indexing_percentage must be between 0 and 100."
  }
}

variable "enable_service_level_objectives" {
  description = "Create CloudWatch Application Signals SLOs for this account's services."
  type        = bool
  default     = false
}

variable "slo_availability_threshold" {
  description = "Percentage of successful invocations a period must reach to count as good."
  type        = number
  default     = 99
}

variable "slo_availability_attainment" {
  description = "Ratio of good periods required over the rolling window. Loose on purpose until there is enough data to derive a real target."
  type        = number
  default     = 99
}

variable "slo_availability_warning" {
  description = "Attainment level at which the SLO is flagged as at risk."
  type        = number
  default     = 99.5
}

variable "slo_latency_threshold_ms" {
  description = "p90 latency in milliseconds a period must stay under to count as good. Observed p90 is ~200ms; cold starts land in p99 and are deliberately excluded."
  type        = number
  default     = 500
}

variable "telemetry_environment" {
  description = "Value for the deployment.environment resource attribute, e.g. project1-prod. Application Signals builds a service identity from name, type and environment; unset, every account shares the platform default (lambda:default / ecs:default) and its services become indistinguishable in the console and in dashboard series labels."
  type        = string
  default     = ""
}
