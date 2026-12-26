# reconciler

The drift-check reconciler: one Lambda per central region, run on a schedule, that starts
the drift checks due in every project. Per project it assumes the central workload role
(`infraweave-<environment>-workload-assume-role-reconciler`) tagged with the project's
account, then that account's runner launch role, as the internal-api does per request.

<!-- BEGINNING OF PRE-COMMIT-TERRAFORM DOCS HOOK -->
## Inputs

| Name | Description | Type | Default | Required |
|------|-------------|------|---------|:--------:|
| <a name="input_account_id"></a> [account\_id](#input\_account\_id) | The central account, where the reconciler runs. | `string` | n/a | yes |
| <a name="input_change_records_s3_bucket"></a> [change\_records\_s3\_bucket](#input\_change\_records\_s3\_bucket) | n/a | `string` | n/a | yes |
| <a name="input_change_records_table_name"></a> [change\_records\_table\_name](#input\_change\_records\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_config_table_name"></a> [config\_table\_name](#input\_config\_table\_name) | Table of the projects the reconciler checks. | `string` | n/a | yes |
| <a name="input_deployments_table_name"></a> [deployments\_table\_name](#input\_deployments\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_driftcheck_schedule_expression"></a> [driftcheck\_schedule\_expression](#input\_driftcheck\_schedule\_expression) | n/a | `string` | n/a | yes |
| <a name="input_environment"></a> [environment](#input\_environment) | n/a | `string` | n/a | yes |
| <a name="input_events_table_name"></a> [events\_table\_name](#input\_events\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_is_primary_region"></a> [is\_primary\_region](#input\_is\_primary\_region) | Whether to create the reconciler's role, which is global. | `bool` | n/a | yes |
| <a name="input_modules_s3_bucket"></a> [modules\_s3\_bucket](#input\_modules\_s3\_bucket) | n/a | `string` | n/a | yes |
| <a name="input_modules_table_name"></a> [modules\_table\_name](#input\_modules\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_policies_s3_bucket"></a> [policies\_s3\_bucket](#input\_policies\_s3\_bucket) | n/a | `string` | n/a | yes |
| <a name="input_policies_table_name"></a> [policies\_table\_name](#input\_policies\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_reconciler_image_uri"></a> [reconciler\_image\_uri](#input\_reconciler\_image\_uri) | n/a | `string` | n/a | yes |
| <a name="input_region"></a> [region](#input\_region) | n/a | `string` | n/a | yes |
| <a name="input_telemetry_environment"></a> [telemetry\_environment](#input\_telemetry\_environment) | Value for the deployment.environment resource attribute, e.g. project1-prod. Application Signals builds a service identity from name, type and environment; unset, every account shares the platform default (lambda:default / ecs:default) and its services become indistinguishable in the console and in dashboard series labels. | `string` | `""` | no |
| <a name="input_telemetry_exporter"></a> [telemetry\_exporter](#input\_telemetry\_exporter) | Telemetry exporter for Rust services. Use "none" or "aws". | `string` | `"none"` | no |
| <a name="input_workload_account_ids"></a> [workload\_account\_ids](#input\_workload\_account\_ids) | Accounts the reconciler may tag its workload role sessions with. | `list(string)` | n/a | yes |
| <a name="input_workload_role_arn"></a> [workload\_role\_arn](#input\_workload\_role\_arn) | Central role the reconciler assumes per project, tagged with the project's account (WorkloadAccount). | `string` | n/a | yes |

## Outputs

| Name | Description |
|------|-------------|
| <a name="output_function_name"></a> [function\_name](#output\_function\_name) | n/a |
| <a name="output_role_arn"></a> [role\_arn](#output\_role\_arn) | The reconciler Lambda's role; null outside the primary region. |
<!-- END OF PRE-COMMIT-TERRAFORM DOCS HOOK -->
