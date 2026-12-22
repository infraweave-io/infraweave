# ──────────────────────────────────────────────────────────────────────────────
# AWS Backup — Immutable backup vault, plan, and selection for DynamoDB + S3
# ──────────────────────────────────────────────────────────────────────────────

# ── IAM Role for AWS Backup ──────────────────────────────────────────────────

resource "aws_iam_role" "backup" {
  name = "infraweave-backup-role-${var.region}-${var.environment}"

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect = "Allow"
        Principal = {
          Service = "backup.amazonaws.com"
        }
        Action = "sts:AssumeRole"
      }
    ]
  })

  tags = {
    Name        = "InfraWeaveBackupRole"
    Environment = var.environment
  }
}

resource "aws_iam_role_policy_attachment" "backup_service" {
  role       = aws_iam_role.backup.name
  policy_arn = "arn:aws:iam::aws:policy/service-role/AWSBackupServiceRolePolicyForBackup"
}

resource "aws_iam_role_policy_attachment" "backup_restores" {
  role       = aws_iam_role.backup.name
  policy_arn = "arn:aws:iam::aws:policy/service-role/AWSBackupServiceRolePolicyForRestores"
}

resource "aws_iam_role_policy_attachment" "backup_s3" {
  role       = aws_iam_role.backup.name
  policy_arn = "arn:aws:iam::aws:policy/AWSBackupServiceRolePolicyForS3Backup"
}

resource "aws_iam_role_policy_attachment" "backup_s3_restores" {
  role       = aws_iam_role.backup.name
  policy_arn = "arn:aws:iam::aws:policy/AWSBackupServiceRolePolicyForS3Restore"
}

# Grant the backup role permission to use the KMS key for encrypted resources
resource "aws_iam_role_policy" "backup_kms" {
  name = "infraweave-backup-kms-${var.region}-${var.environment}"
  role = aws_iam_role.backup.id

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect = "Allow"
        Action = [
          "kms:Decrypt",
          "kms:DescribeKey",
          "kms:GenerateDataKey",
          "kms:ReEncryptFrom",
          "kms:ReEncryptTo",
        ]
        Resource = [var.kms_key_arn]
      }
    ]
  })
}

# ── Backup Vault (encrypted, with vault lock for immutability) ───────────────

resource "aws_backup_vault" "main" {
  name        = "infraweave-backup-vault-${var.region}-${var.environment}"
  kms_key_arn = var.kms_key_arn

  tags = {
    Name        = "InfraWeaveBackupVault"
    Environment = var.environment
  }

  region = var.region
}

# Vault Lock — Compliance mode: once the grace period expires, no one
# (including root) can delete backups before the minimum retention period.
# This is the primary ransomware protection mechanism.
# Disabled in non-production environments to allow tear-down and recreation.
resource "aws_backup_vault_lock_configuration" "main" {
  count = var.enable_vault_lock ? 1 : 0

  backup_vault_name   = aws_backup_vault.main.name
  changeable_for_days = var.vault_lock_changeable_for_days
  min_retention_days  = var.vault_lock_min_retention_days
  max_retention_days  = var.vault_lock_max_retention_days

  region = var.region
}

# Deny deleting the vault and its recovery points, or shortening their
# lifecycle, to everyone. Only applied with the vault lock, so other
# environments can be torn down.
#
# The policy's own management (Put/DeleteBackupVaultAccessPolicy) and the lock's
# (DeleteBackupVaultLockConfiguration) are deliberately not denied: a Deny on
# them would also stop Terraform, so the policy could never be changed and the
# lock never removed, not even during its grace period. After the grace period
# the compliance-mode lock is what makes recovery points undeletable.
resource "aws_backup_vault_policy" "main" {
  count = var.enable_vault_lock ? 1 : 0

  backup_vault_name = aws_backup_vault.main.name

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        # These authorize against recovery point ARNs, not the vault's. This
        # policy is attached to the vault, so "*" means its recovery points.
        Sid    = "DenyDeleteRecoveryPoints"
        Effect = "Deny"
        Principal = {
          AWS = "*"
        }
        Action = [
          "backup:DeleteRecoveryPoint",
          "backup:UpdateRecoveryPointLifecycle",
        ]
        Resource = "*"
      },
      {
        Sid    = "DenyDeleteVault"
        Effect = "Deny"
        Principal = {
          AWS = "*"
        }
        Action   = ["backup:DeleteBackupVault"]
        Resource = aws_backup_vault.main.arn
      },
    ]
  })

  region = var.region
}

# ── Backup Plan ──────────────────────────────────────────────────────────────

resource "aws_backup_plan" "main" {
  name = "infraweave-backup-plan-${var.region}-${var.environment}"

  # Daily backup
  rule {
    rule_name         = "daily-backup"
    target_vault_name = aws_backup_vault.main.name
    schedule          = var.backup_schedule
    start_window      = 60  # minutes
    completion_window = 180 # minutes

    lifecycle {
      delete_after = var.backup_retention_days
    }

    # Enable continuous backup for point-in-time restore (S3)
    enable_continuous_backup = true
  }

  # Monthly backup with longer retention
  rule {
    rule_name         = "monthly-backup"
    target_vault_name = aws_backup_vault.main.name
    schedule          = "cron(0 4 1 * ? *)" # 1st of every month at 04:00 UTC
    start_window      = 60
    completion_window = 180

    lifecycle {
      delete_after = var.monthly_backup_retention_days
    }
  }

  tags = {
    Name        = "InfraWeaveBackupPlan"
    Environment = var.environment
  }

  region = var.region
}

# ── Backup Selections ────────────────────────────────────────────────────────

# Only with resources to select: a selection without any would not mean "none".
resource "aws_backup_selection" "dynamodb" {
  count = length(var.dynamodb_table_arns) > 0 ? 1 : 0

  name         = "infraweave-dynamodb-${var.environment}"
  plan_id      = aws_backup_plan.main.id
  iam_role_arn = aws_iam_role.backup.arn

  resources = var.dynamodb_table_arns

  region = var.region
}

resource "aws_backup_selection" "s3" {
  count = length(var.s3_bucket_arns) > 0 ? 1 : 0

  name         = "infraweave-s3-${var.environment}"
  plan_id      = aws_backup_plan.main.id
  iam_role_arn = aws_iam_role.backup.arn

  resources = var.s3_bucket_arns

  region = var.region
}
