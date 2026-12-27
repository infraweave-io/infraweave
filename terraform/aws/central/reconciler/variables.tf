variable "environment" {
  type = string
}

variable "region" {
  type = string
}

variable "account_id" {
  description = "The central account, where the reconciler runs."
  type        = string
}

variable "is_primary_region" {
  description = "Whether to create the reconciler's role, which is global."
  type        = bool
}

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
  description = "Table of the projects the reconciler checks."
  type        = string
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

variable "workload_role_arn" {
  description = "Central role the reconciler assumes per project, tagged with the project's account (WorkloadAccount)."
  type        = string
}

variable "workload_account_ids" {
  description = "Accounts the reconciler may tag its workload role sessions with."
  type        = list(string)
}

variable "reconciler_image_uri" {
  type = string
}

variable "driftcheck_schedule_expression" {
  type = string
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
