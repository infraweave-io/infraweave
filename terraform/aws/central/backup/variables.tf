variable "region" {
  description = "AWS region"
  type        = string
}

variable "environment" {
  description = "Environment name (e.g. dev, test, prod)"
  type        = string
}

variable "kms_key_arn" {
  description = "KMS key ARN used to encrypt the backup vault"
  type        = string
}

variable "dynamodb_table_arns" {
  description = "List of DynamoDB table ARNs to back up"
  type        = list(string)
}

variable "s3_bucket_arns" {
  description = "List of S3 bucket ARNs to back up"
  type        = list(string)
}

variable "backup_schedule" {
  description = "Cron expression for daily backup schedule (UTC)"
  type        = string
  default     = "cron(0 3 * * ? *)" # Daily at 03:00 UTC
}

variable "backup_retention_days" {
  description = "Number of days to retain daily backups"
  type        = number
  default     = 7
}

variable "monthly_backup_retention_days" {
  description = "Number of days to retain monthly backups"
  type        = number
  default     = 90
}

variable "enable_vault_lock" {
  description = "Enable vault lock (compliance mode) and a deny-delete vault policy: immutable backups, no manual deletion. The lock cannot be removed once its cooling-off period has passed, so turn it on deliberately, for production."
  type        = bool
  default     = false
}

variable "vault_lock_min_retention_days" {
  description = "Minimum retention days enforced by the vault lock policy (compliance mode)"
  type        = number
  default     = 7
}

variable "vault_lock_max_retention_days" {
  description = "Maximum retention days enforced by the vault lock policy (compliance mode)"
  type        = number
  default     = 400
}

variable "vault_lock_changeable_for_days" {
  description = "Grace period in days before the vault lock becomes immutable (compliance mode); at least 3. During it the lock can still be changed or removed. Null configures the lock without a grace period, which AWS treats as governance mode: removable by principals with the permission to do so, never immutable."
  type        = number
  default     = 3

  validation {
    condition     = var.vault_lock_changeable_for_days == null || coalesce(var.vault_lock_changeable_for_days, 3) >= 3
    error_message = "vault_lock_changeable_for_days must be null (governance mode) or at least 3 (compliance mode)."
  }
}
