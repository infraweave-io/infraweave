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

variable "publish_auth_rego_policy" {
  description = "Rego policy used by the web API to authorize publish requests."
  type        = string
  default     = <<-EOT
    package infraweave.authz

    default allow := false
  EOT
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
