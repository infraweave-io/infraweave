# api

<!-- BEGINNING OF PRE-COMMIT-TERRAFORM DOCS HOOK -->


## Inputs

| Name | Description | Type | Default | Required |
|------|-------------|------|---------|:--------:|
| <a name="input_access_table_name"></a> [access\_table\_name](#input\_access\_table\_name) | Table holding the web API's authorization policies (AUTHZ#publish, AUTHZ#access, AUTHZ#exchange). | `string` | n/a | yes |
| <a name="input_access_table_region"></a> [access\_table\_region](#input\_access\_table\_region) | Region of the access table: the primary region. | `string` | n/a | yes |
| <a name="input_account_id"></a> [account\_id](#input\_account\_id) | n/a | `string` | n/a | yes |
| <a name="input_api_origin_verify_secret"></a> [api\_origin\_verify\_secret](#input\_api\_origin\_verify\_secret) | Secret the frontend CloudFront proxy adds in the x-origin-verify header. When set, the web API Lambda rejects HTTP requests without it. Empty disables the check. | `string` | `""` | no |
| <a name="input_auth_exchange_trusted_issuers"></a> [auth\_exchange\_trusted\_issuers](#input\_auth\_exchange\_trusted\_issuers) | OIDC issuers whose tokens POST /api/v1/auth/exchange accepts, keyed by issuer URL. | <pre>map(object({<br/>    audience   = string<br/>    algorithms = optional(list(string), ["RS256"])<br/>  }))</pre> | `{}` | no |
| <a name="input_central_account_id"></a> [central\_account\_id](#input\_central\_account\_id) | n/a | `string` | n/a | yes |
| <a name="input_change_records_s3_bucket"></a> [change\_records\_s3\_bucket](#input\_change\_records\_s3\_bucket) | n/a | `string` | n/a | yes |
| <a name="input_change_records_table_name"></a> [change\_records\_table\_name](#input\_change\_records\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_cognito_client_id"></a> [cognito\_client\_id](#input\_cognito\_client\_id) | The Cognito User Pool Client ID | `string` | `""` | no |
| <a name="input_cognito_domain"></a> [cognito\_domain](#input\_cognito\_domain) | The Cognito domain (e.g., your-domain.auth.us-west-2.amazoncognito.com) | `string` | `""` | no |
| <a name="input_config_table_name"></a> [config\_table\_name](#input\_config\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_deployments_table_name"></a> [deployments\_table\_name](#input\_deployments\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_ecs_cluster"></a> [ecs\_cluster](#input\_ecs\_cluster) | The ECS cluster name | `string` | `""` | no |
| <a name="input_environment"></a> [environment](#input\_environment) | n/a | `string` | n/a | yes |
| <a name="input_events_table_name"></a> [events\_table\_name](#input\_events\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_internal_api_image_uri"></a> [internal\_api\_image\_uri](#input\_internal\_api\_image\_uri) | Container image of the internal-api (webserver-api) Lambda. | `string` | n/a | yes |
| <a name="input_is_primary_region"></a> [is\_primary\_region](#input\_is\_primary\_region) | n/a | `bool` | n/a | yes |
| <a name="input_m2m_bridge_client_id"></a> [m2m\_bridge\_client\_id](#input\_m2m\_bridge\_client\_id) | App client id of the Cognito CI bridge client. Empty disables minting CI tokens. | `string` | `""` | no |
| <a name="input_m2m_bridge_client_secret_parameter_name"></a> [m2m\_bridge\_client\_secret\_parameter\_name](#input\_m2m\_bridge\_client\_secret\_parameter\_name) | Name of the SSM SecureString holding the CI bridge client secret. | `string` | `""` | no |
| <a name="input_modules_s3_bucket"></a> [modules\_s3\_bucket](#input\_modules\_s3\_bucket) | n/a | `string` | n/a | yes |
| <a name="input_modules_table_name"></a> [modules\_table\_name](#input\_modules\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_notification_topic_arn"></a> [notification\_topic\_arn](#input\_notification\_topic\_arn) | n/a | `string` | n/a | yes |
| <a name="input_policies_s3_bucket"></a> [policies\_s3\_bucket](#input\_policies\_s3\_bucket) | n/a | `string` | n/a | yes |
| <a name="input_policies_table_name"></a> [policies\_table\_name](#input\_policies\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_project_access"></a> [project\_access](#input\_project\_access) | AUTH\_PROJECT\_ACCESS of the web API Lambda: "claim" or "entitlements". | `string` | `"claim"` | no |
| <a name="input_providers_s3_bucket"></a> [providers\_s3\_bucket](#input\_providers\_s3\_bucket) | n/a | `string` | n/a | yes |
| <a name="input_publish_role_arn"></a> [publish\_role\_arn](#input\_publish\_role\_arn) | n/a | `string` | n/a | yes |
| <a name="input_region"></a> [region](#input\_region) | n/a | `string` | n/a | yes |
| <a name="input_scope_enforcement"></a> [scope\_enforcement](#input\_scope\_enforcement) | AUTH\_SCOPE\_ENFORCEMENT of the web API Lambda: "bridge" checks the route scopes of CI tokens from the token bridge only, "all" of every JWT caller. | `string` | `"bridge"` | no |
| <a name="input_telemetry_environment"></a> [telemetry\_environment](#input\_telemetry\_environment) | Value for the deployment.environment resource attribute, e.g. project1-prod. Application Signals builds a service identity from name, type and environment; unset, every account shares the platform default (lambda:default / ecs:default) and its services become indistinguishable in the console and in dashboard series labels. | `string` | `""` | no |
| <a name="input_telemetry_exporter"></a> [telemetry\_exporter](#input\_telemetry\_exporter) | Telemetry exporter for Rust services. Use "none" or "aws". | `string` | `"none"` | no |
| <a name="input_user_pool_id"></a> [user\_pool\_id](#input\_user\_pool\_id) | The ID of the Cognito User Pool | `string` | `""` | no |
| <a name="input_webserver_memory_size"></a> [webserver\_memory\_size](#input\_webserver\_memory\_size) | Memory of the web API Lambda in MB. | `number` | `256` | no |
| <a name="input_workload_account_ids"></a> [workload\_account\_ids](#input\_workload\_account\_ids) | Allowed workload account IDs the web API may request in STS session tags. | `list(string)` | n/a | yes |
| <a name="input_workload_log_read_role_arns"></a> [workload\_log\_read\_role\_arns](#input\_workload\_log\_read\_role\_arns) | Allowed workload log-read role ARNs the web API may assume. | `list(string)` | n/a | yes |
| <a name="input_workload_role_arn"></a> [workload\_role\_arn](#input\_workload\_role\_arn) | n/a | `string` | n/a | yes |
| <a name="input_workload_runner_launch_role_arns"></a> [workload\_runner\_launch\_role\_arns](#input\_workload\_runner\_launch\_role\_arns) | Allowed workload runner-launch role ARNs the web API may assume. | `list(string)` | n/a | yes |

## Outputs

| Name | Description |
|------|-------------|
| <a name="output_api_function_arn"></a> [api\_function\_arn](#output\_api\_function\_arn) | n/a |
| <a name="output_lambda_function_name"></a> [lambda\_function\_name](#output\_lambda\_function\_name) | n/a |
| <a name="output_webserver_function_arn"></a> [webserver\_function\_arn](#output\_webserver\_function\_arn) | n/a |
| <a name="output_webserver_function_name"></a> [webserver\_function\_name](#output\_webserver\_function\_name) | n/a |

## Providers

| Name | Version |
|------|---------|
| <a name="provider_archive"></a> [archive](#provider\_archive) | n/a |
| <a name="provider_aws"></a> [aws](#provider\_aws) | n/a |

# Examples

Please check out the [how it is used in the bootstrap](https://github.com/infraweave-io/aws-bootstrap/blob/main/central.tf) repository for up-to-date examples if you need a custom solution.

## Resources

| Name | Type |
|------|------|
| [aws_iam_policy.lambda_policy](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_policy) | resource |
| [aws_iam_policy.webserver_lambda_policy](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_policy) | resource |
| [aws_iam_role.iam_for_lambda](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role) | resource |
| [aws_iam_role_policy_attachment.lambda_policy_attachment](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
| [aws_iam_role_policy_attachment.lambda_xray_policy](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
| [aws_iam_role_policy_attachment.webserver_lambda_policy_attachment](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
| [aws_lambda_function.api](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/lambda_function) | resource |
| [aws_lambda_function.webserver-api](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/lambda_function) | resource |
| [archive_file.lambda](https://registry.terraform.io/providers/hashicorp/archive/latest/docs/data-sources/file) | data source |
| [aws_iam_policy_document.assume_role](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/iam_policy_document) | data source |
| [aws_iam_policy_document.lambda_policy_document](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/iam_policy_document) | data source |
| [aws_iam_policy_document.webserver_lambda_policy_document](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/iam_policy_document) | data source |
<!-- END OF PRE-COMMIT-TERRAFORM DOCS HOOK -->
