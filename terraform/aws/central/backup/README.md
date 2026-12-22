## Backup Module

This module sets up AWS Backup for DynamoDB tables and S3 buckets with **immutable storage** (ransomware protection).

### Key features

| Feature | Detail |
|---------|--------|
| **Backup Vault Lock** | Compliance-mode vault lock prevents anyone (including root) from deleting backups before the minimum retention period expires |
| **Vault Access Policy** | Explicit deny on `DeleteRecoveryPoint`, `UpdateRecoveryPointLifecycle` and `DeleteBackupVault` |
| **Daily backups** | The given DynamoDB tables and S3 buckets backed up daily (`backup_retention_days`, default 7 days) |
| **Monthly backups** | Monthly backups with longer retention (`monthly_backup_retention_days`, default 90 days) |
| **KMS encryption** | Backup vault encrypted with the same KMS key as the source resources |
| **Continuous backup** | Enabled for S3 to support point-in-time restore |

### Grace period

The vault lock has a configurable grace period (`vault_lock_changeable_for_days`, default 3 days, at least 3) during which you can still modify or remove the lock. After the grace period, the lock becomes **permanent** and cannot be removed — this is by design for compliance/ransomware protection. Setting it to `null` gives a governance-mode lock instead, which can be removed and never becomes permanent.

### Inputs

See [variables.tf](variables.tf).

### Outputs

See [output.tf](output.tf).
<!-- BEGINNING OF PRE-COMMIT-TERRAFORM DOCS HOOK -->


## Inputs

| Name | Description | Type | Default | Required |
| ---- | ----------- | ---- | ------- | :------: |
| <a name="input_backup_retention_days"></a> [backup\_retention\_days](#input\_backup\_retention\_days) | Number of days to retain daily backups | `number` | `7` | no |
| <a name="input_backup_schedule"></a> [backup\_schedule](#input\_backup\_schedule) | Cron expression for daily backup schedule (UTC) | `string` | `"cron(0 3 * * ? *)"` | no |
| <a name="input_dynamodb_table_arns"></a> [dynamodb\_table\_arns](#input\_dynamodb\_table\_arns) | List of DynamoDB table ARNs to back up | `list(string)` | n/a | yes |
| <a name="input_enable_vault_lock"></a> [enable\_vault\_lock](#input\_enable\_vault\_lock) | Enable vault lock (compliance mode) and a deny-delete vault policy: immutable backups, no manual deletion. The lock cannot be removed once its cooling-off period has passed, so turn it on deliberately, for production. | `bool` | `false` | no |
| <a name="input_environment"></a> [environment](#input\_environment) | Environment name (e.g. dev, test, prod) | `string` | n/a | yes |
| <a name="input_kms_key_arn"></a> [kms\_key\_arn](#input\_kms\_key\_arn) | KMS key ARN used to encrypt the backup vault | `string` | n/a | yes |
| <a name="input_monthly_backup_retention_days"></a> [monthly\_backup\_retention\_days](#input\_monthly\_backup\_retention\_days) | Number of days to retain monthly backups | `number` | `90` | no |
| <a name="input_region"></a> [region](#input\_region) | AWS region | `string` | n/a | yes |
| <a name="input_s3_bucket_arns"></a> [s3\_bucket\_arns](#input\_s3\_bucket\_arns) | List of S3 bucket ARNs to back up | `list(string)` | n/a | yes |
| <a name="input_vault_lock_changeable_for_days"></a> [vault\_lock\_changeable\_for\_days](#input\_vault\_lock\_changeable\_for\_days) | Grace period in days before the vault lock becomes immutable (compliance mode); at least 3. During it the lock can still be changed or removed. Null configures the lock without a grace period, which AWS treats as governance mode: removable by principals with the permission to do so, never immutable. | `number` | `3` | no |
| <a name="input_vault_lock_max_retention_days"></a> [vault\_lock\_max\_retention\_days](#input\_vault\_lock\_max\_retention\_days) | Maximum retention days enforced by the vault lock policy (compliance mode) | `number` | `400` | no |
| <a name="input_vault_lock_min_retention_days"></a> [vault\_lock\_min\_retention\_days](#input\_vault\_lock\_min\_retention\_days) | Minimum retention days enforced by the vault lock policy (compliance mode) | `number` | `7` | no |

## Outputs

| Name | Description |
| ---- | ----------- |
| <a name="output_backup_plan_id"></a> [backup\_plan\_id](#output\_backup\_plan\_id) | ID of the backup plan |
| <a name="output_backup_role_arn"></a> [backup\_role\_arn](#output\_backup\_role\_arn) | ARN of the IAM role used by AWS Backup |
| <a name="output_backup_vault_arn"></a> [backup\_vault\_arn](#output\_backup\_vault\_arn) | ARN of the immutable backup vault |
| <a name="output_backup_vault_name"></a> [backup\_vault\_name](#output\_backup\_vault\_name) | Name of the backup vault |

## Providers

| Name | Version |
| ---- | ------- |
| <a name="provider_aws"></a> [aws](#provider\_aws) | ~> 6.0 |

# Examples

Please check out the [how it is used in the bootstrap](https://github.com/infraweave-io/aws-bootstrap/blob/main/central.tf) repository for up-to-date examples if you need a custom solution.

## Resources

| Name | Type |
| ---- | ---- |
| [aws_backup_plan.main](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/backup_plan) | resource |
| [aws_backup_selection.dynamodb](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/backup_selection) | resource |
| [aws_backup_selection.s3](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/backup_selection) | resource |
| [aws_backup_vault.main](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/backup_vault) | resource |
| [aws_backup_vault_lock_configuration.main](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/backup_vault_lock_configuration) | resource |
| [aws_backup_vault_policy.main](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/backup_vault_policy) | resource |
| [aws_iam_role.backup](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role) | resource |
| [aws_iam_role_policy.backup_kms](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy) | resource |
| [aws_iam_role_policy_attachment.backup_restores](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
| [aws_iam_role_policy_attachment.backup_s3](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
| [aws_iam_role_policy_attachment.backup_s3_restores](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
| [aws_iam_role_policy_attachment.backup_service](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
<!-- END OF PRE-COMMIT-TERRAFORM DOCS HOOK -->
