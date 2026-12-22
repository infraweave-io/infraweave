
variable "region" {
  type = string
}

variable "environment" {
  type = string
}

variable "flow_logs_retention_days" {
  type        = number
  description = "Number of days to retain VPC flow logs before expiration"
  default     = 365

  validation {
    condition     = var.flow_logs_retention_days > 90
    error_message = "flow_logs_retention_days must be greater than 90 (objects transition to Glacier IR at 90 days)."
  }
}
