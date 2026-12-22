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

variable "workload_role_arn" {
  type = string
}

variable "publish_role_arn" {
  type = string
}

variable "workload_account_ids" {
  type        = list(string)
  description = "Allowed workload account IDs the web API may request in STS session tags."
}

variable "workload_log_read_role_arns" {
  type        = list(string)
  description = "Allowed workload log-read role ARNs the web API may assume."
}

variable "workload_runner_launch_role_arns" {
  type        = list(string)
  description = "Allowed workload runner-launch role ARNs the web API may assume."
}

variable "access_table_name" {
  description = "Table holding the web API's authorization policies (AUTHZ#publish, AUTHZ#access, AUTHZ#exchange)."
  type        = string
}

variable "access_table_region" {
  description = "Region of the access table: the primary region."
  type        = string
}

variable "is_primary_region" {
  type = bool
}

variable "user_pool_id" {
  type        = string
  description = "The ID of the Cognito User Pool"
  default     = ""
}

variable "cognito_domain" {
  type        = string
  description = "The Cognito domain (e.g., your-domain.auth.us-west-2.amazoncognito.com)"
  default     = ""
}

variable "cognito_client_id" {
  type        = string
  description = "The Cognito User Pool Client ID"
  default     = ""
}

variable "ecs_cluster" {
  type        = string
  description = "The ECS cluster name"
  default     = ""
}

variable "internal_api_image_uri" {
  type        = string
  description = "Container image of the internal-api (webserver-api) Lambda."
}

variable "telemetry_exporter" {
  type        = string
  description = "Telemetry exporter for Rust services. Use \"none\" or \"aws\"."
  default     = "none"
}

variable "telemetry_environment" {
  description = "Value for the deployment.environment resource attribute, e.g. project1-prod. Application Signals builds a service identity from name, type and environment; unset, every account shares the platform default (lambda:default / ecs:default) and its services become indistinguishable in the console and in dashboard series labels."
  type        = string
  default     = ""
}

variable "scope_enforcement" {
  description = "AUTH_SCOPE_ENFORCEMENT of the web API Lambda: \"bridge\" checks the route scopes of CI tokens from the token bridge only, \"all\" of every JWT caller."
  type        = string
  default     = "bridge"
}

variable "m2m_bridge_client_id" {
  description = "App client id of the Cognito CI bridge client. Empty disables minting CI tokens."
  type        = string
  default     = ""
}

variable "m2m_bridge_client_secret_parameter_name" {
  description = "Name of the SSM SecureString holding the CI bridge client secret."
  type        = string
  default     = ""
}

variable "auth_exchange_trusted_issuers" {
  description = "OIDC issuers whose tokens POST /api/v1/auth/exchange accepts, keyed by issuer URL."
  type = map(object({
    audience   = string
    algorithms = optional(list(string), ["RS256"])
  }))
  default = {}
}

variable "api_origin_verify_secret" {
  description = "Secret the frontend CloudFront proxy adds in the x-origin-verify header. When set, the web API Lambda rejects HTTP requests without it. Empty disables the check."
  type        = string
  default     = ""
  sensitive   = true
}

variable "project_access" {
  description = "AUTH_PROJECT_ACCESS of the web API Lambda: \"claim\" or \"entitlements\"."
  type        = string
  default     = "claim"
}

variable "webserver_memory_size" {
  description = "Memory of the web API Lambda in MB."
  type        = number
  default     = 256
}
