# api

<!-- BEGINNING OF PRE-COMMIT-TERRAFORM DOCS HOOK -->


## Inputs

| Name | Description | Type | Default | Required |
|------|-------------|------|---------|:--------:|
| <a name="input_account_id"></a> [account\_id](#input\_account\_id) | n/a | `string` | n/a | yes |
| <a name="input_api_lambda_function_name"></a> [api\_lambda\_function\_name](#input\_api\_lambda\_function\_name) | Name of the API Lambda function to invoke for backend operations | `string` | n/a | yes |
| <a name="input_auth_client_id"></a> [auth\_client\_id](#input\_auth\_client\_id) | OIDC client ID used as the JWT audience | `string` | n/a | yes |
| <a name="input_auth_domain"></a> [auth\_domain](#input\_auth\_domain) | Auth domain for frontend login redirects | `string` | `""` | no |
| <a name="input_auth_exchange_authorizer"></a> [auth\_exchange\_authorizer](#input\_auth\_exchange\_authorizer) | JWT authorizer (issuer and audience) on POST /api/v1/auth/exchange. Null (the default) means authorization NONE. When set, clients must send the CI token as Authorization: Bearer as well as in the body. Only used when enable\_auth\_exchange is true. | <pre>object({<br/>    issuer_url = string<br/>    audience   = string<br/>  })</pre> | `null` | no |
| <a name="input_auth_exchange_throttle_burst_limit"></a> [auth\_exchange\_throttle\_burst\_limit](#input\_auth\_exchange\_throttle\_burst\_limit) | Burst limit for POST /api/v1/auth/exchange, shared by all callers. Only used when enable\_auth\_exchange is true. | `number` | `20` | no |
| <a name="input_auth_exchange_throttle_rate_limit"></a> [auth\_exchange\_throttle\_rate\_limit](#input\_auth\_exchange\_throttle\_rate\_limit) | Steady-state requests per second for POST /api/v1/auth/exchange, shared by all callers. Only used when enable\_auth\_exchange is true. | `number` | `10` | no |
| <a name="input_auth_issuer_url"></a> [auth\_issuer\_url](#input\_auth\_issuer\_url) | OIDC issuer URL for JWT validation (e.g., https://cognito-idp.us-west-2.amazonaws.com/us-west-2_xxx) | `string` | n/a | yes |
| <a name="input_central_account_id"></a> [central\_account\_id](#input\_central\_account\_id) | n/a | `string` | n/a | yes |
| <a name="input_change_records_s3_bucket"></a> [change\_records\_s3\_bucket](#input\_change\_records\_s3\_bucket) | n/a | `string` | n/a | yes |
| <a name="input_change_records_table_name"></a> [change\_records\_table\_name](#input\_change\_records\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_chat_lambda_function_name"></a> [chat\_lambda\_function\_name](#input\_chat\_lambda\_function\_name) | Name of the Chat Lambda function to invoke for Bedrock-powered chat | `string` | n/a | yes |
| <a name="input_config_table_name"></a> [config\_table\_name](#input\_config\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_cors_allow_origins"></a> [cors\_allow\_origins](#input\_cors\_allow\_origins) | List of allowed origins for CORS. Must be explicit origins; "*" is rejected because it is unsafe combined with the Authorization header. | `list(string)` | n/a | yes |
| <a name="input_custom_domain_certificate_arn"></a> [custom\_domain\_certificate\_arn](#input\_custom\_domain\_certificate\_arn) | ACM certificate ARN for custom\_domain\_name, in the API's region. When null, the module creates one, validated by the domain's existing ACM DNS validation record. | `string` | `null` | no |
| <a name="input_custom_domain_name"></a> [custom\_domain\_name](#input\_custom\_domain\_name) | Optional custom domain for the API. Set it to the frontend's domain to let the CloudFront /api/* proxy forward the Host header, which IAM (SigV4) requests through CloudFront need. DNS stays pointed at CloudFront. | `string` | `null` | no |
| <a name="input_deployments_table_name"></a> [deployments\_table\_name](#input\_deployments\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_enable_auth_exchange"></a> [enable\_auth\_exchange](#input\_enable\_auth\_exchange) | Create the POST /api/v1/auth/exchange route. A separate flag rather than derived from m2m\_bridge\_client\_id, which is unknown at plan time while the bridge client is being created and so cannot drive count. | `bool` | `false` | no |
| <a name="input_enable_chat"></a> [enable\_chat](#input\_enable\_chat) | Create the POST /api/v1/chat route to the Chat Lambda. Turn off in regions without the Chat Lambda. | `bool` | `true` | no |
| <a name="input_enable_waf"></a> [enable\_waf](#input\_enable\_waf) | Attach an AWS WAFv2 web ACL (managed rules + per-IP rate limit) to the API Gateway stage. Disabled by default to avoid the ~$5/Web ACL + ~$1/rule monthly cost; enable for production. | `bool` | `false` | no |
| <a name="input_enable_write_routes"></a> [enable\_write\_routes](#input\_enable\_write\_routes) | Create the API's write routes: publish (module, stack, provider, policy), deprecate (module, stack) and deployment operations (apply, plan, destroy, reapply). When false they are not created and API Gateway returns 404 for them; reads, chat, auth/token and provider download are unaffected. | `bool` | `false` | no |
| <a name="input_enforce_route_scopes"></a> [enforce\_route\_scopes](#input\_enforce\_route\_scopes) | Set authorization\_scopes on every JWT route (one scope per route, e.g. iw/read, iw/changes, iw/apply or iw/module:publish; see the route\_scopes local). A token then needs the route's scope, so this locks out every caller whose token has no scope claim, which includes Cognito ID tokens. Enable only once human callers send tokens with scopes. | `bool` | `false` | no |
| <a name="input_environment"></a> [environment](#input\_environment) | n/a | `string` | n/a | yes |
| <a name="input_events_table_name"></a> [events\_table\_name](#input\_events\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_identity_center_identity_store_id"></a> [identity\_center\_identity\_store\_id](#input\_identity\_center\_identity\_store\_id) | IAM Identity Center Identity Store ID (e.g., d-xxxxxxxxxx) | `string` | `""` | no |
| <a name="input_identity_center_instance_arn"></a> [identity\_center\_instance\_arn](#input\_identity\_center\_instance\_arn) | IAM Identity Center instance ARN (if in different region) | `string` | `""` | no |
| <a name="input_identity_center_region"></a> [identity\_center\_region](#input\_identity\_center\_region) | AWS region where IAM Identity Center is enabled | `string` | `""` | no |
| <a name="input_m2m_bridge_client_id"></a> [m2m\_bridge\_client\_id](#input\_m2m\_bridge\_client\_id) | App client id of the Cognito CI bridge client. When set, it is added to the JWT authorizer's audience. Empty (the default) adds nothing. Set it together with enable\_auth\_exchange. | `string` | `""` | no |
| <a name="input_modules_s3_bucket"></a> [modules\_s3\_bucket](#input\_modules\_s3\_bucket) | n/a | `string` | n/a | yes |
| <a name="input_modules_table_name"></a> [modules\_table\_name](#input\_modules\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_notification_topic_arn"></a> [notification\_topic\_arn](#input\_notification\_topic\_arn) | n/a | `string` | n/a | yes |
| <a name="input_policies_s3_bucket"></a> [policies\_s3\_bucket](#input\_policies\_s3\_bucket) | n/a | `string` | n/a | yes |
| <a name="input_policies_table_name"></a> [policies\_table\_name](#input\_policies\_table\_name) | n/a | `string` | n/a | yes |
| <a name="input_providers_s3_bucket"></a> [providers\_s3\_bucket](#input\_providers\_s3\_bucket) | n/a | `string` | n/a | yes |
| <a name="input_region"></a> [region](#input\_region) | n/a | `string` | n/a | yes |
| <a name="input_throttle_burst_limit"></a> [throttle\_burst\_limit](#input\_throttle\_burst\_limit) | Burst limit for the whole API stage, shared by all callers. | `number` | `5000` | no |
| <a name="input_throttle_rate_limit"></a> [throttle\_rate\_limit](#input\_throttle\_rate\_limit) | Steady-state requests per second for the whole API stage, shared by all callers. Lower it so the API Lambda cannot use up the account's shared Lambda concurrency. | `number` | `10000` | no |
| <a name="input_user_pool_domain"></a> [user\_pool\_domain](#input\_user\_pool\_domain) | Deprecated: Use auth\_domain instead. | `string` | `""` | no |
| <a name="input_waf_rate_limit_per_ip"></a> [waf\_rate\_limit\_per\_ip](#input\_waf\_rate\_limit\_per\_ip) | WAF rate-based rule limit: max requests per 5-minute window per source IP before blocking. Only used when enable\_waf is true. | `number` | `2000` | no |

## Outputs

| Name | Description |
|------|-------------|
| <a name="output_api_gateway_execution_arn"></a> [api\_gateway\_execution\_arn](#output\_api\_gateway\_execution\_arn) | HTTP API Gateway execution ARN |
| <a name="output_api_gateway_url"></a> [api\_gateway\_url](#output\_api\_gateway\_url) | HTTP API Gateway invoke URL |
| <a name="output_auth_client_id"></a> [auth\_client\_id](#output\_auth\_client\_id) | OIDC client ID (audience) |
| <a name="output_auth_domain"></a> [auth\_domain](#output\_auth\_domain) | Auth domain for frontend login redirects |
| <a name="output_auth_issuer_url"></a> [auth\_issuer\_url](#output\_auth\_issuer\_url) | OIDC issuer URL used for JWT validation |
| <a name="output_custom_domain_origin_url"></a> [custom\_domain\_origin\_url](#output\_custom\_domain\_origin\_url) | https:// URL of the custom domain's regional endpoint, for a CloudFront origin that forwards the Host header. Null without custom\_domain\_name. |
| <a name="output_custom_domain_target_domain_name"></a> [custom\_domain\_target\_domain\_name](#output\_custom\_domain\_target\_domain\_name) | Regional endpoint host name of the custom domain (d-....execute-api.<region>.amazonaws.com), for DNS records pointing at it. Null without custom\_domain\_name. |
| <a name="output_frontend_config"></a> [frontend\_config](#output\_frontend\_config) | Environment variables for frontend configuration |

## Providers

| Name | Version |
|------|---------|
| <a name="provider_aws"></a> [aws](#provider\_aws) | n/a |

# Examples

Please check out the [how it is used in the bootstrap](https://github.com/infraweave-io/aws-bootstrap/blob/main/central.tf) repository for up-to-date examples if you need a custom solution.

## Resources

| Name | Type |
|------|------|
| [aws_acm_certificate.custom_domain](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/acm_certificate) | resource |
| [aws_acm_certificate_validation.custom_domain](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/acm_certificate_validation) | resource |
| [aws_apigatewayv2_api.main](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_api) | resource |
| [aws_apigatewayv2_api_mapping.main](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_api_mapping) | resource |
| [aws_apigatewayv2_authorizer.auth_exchange](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_authorizer) | resource |
| [aws_apigatewayv2_authorizer.jwt](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_authorizer) | resource |
| [aws_apigatewayv2_domain_name.main](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_domain_name) | resource |
| [aws_apigatewayv2_integration.chat](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_integration) | resource |
| [aws_apigatewayv2_integration.lambda](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_integration) | resource |
| [aws_apigatewayv2_route.apply_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.auth_access_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.auth_exchange_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.auth_token_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.change_record_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.change_record_graph_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.change_records_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.chat_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.cost_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.cost_resources_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.cost_tags_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.costs_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.deployment_describe_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.deployment_graph_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.deployments_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.deployments_history_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.deployments_module_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.deployments_module_global_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.destroy_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.events_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.fleet_deployments_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.get_catch_all](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.logs_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.meta_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.module_deprecate_put](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.module_download_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.module_promote_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.module_publish_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.module_publish_status_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.module_version_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.module_versions_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.modules_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.mutation_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.mutations_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.plan_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.plans_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.policies_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.policy_publish_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.policy_version_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.projects_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.provider_download_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.provider_download_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.provider_publish_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.provider_version_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.providers_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.reapply_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.stack_deprecate_put](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.stack_download_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.stack_promote_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.stack_publish_post](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.stack_version_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.stack_versions_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_route.stacks_get](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_route) | resource |
| [aws_apigatewayv2_stage.default](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/apigatewayv2_stage) | resource |
| [aws_cloudwatch_log_group.api_gateway](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudwatch_log_group) | resource |
| [aws_lambda_permission.api_gateway](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/lambda_permission) | resource |
| [aws_wafv2_web_acl.api](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/wafv2_web_acl) | resource |
| [aws_wafv2_web_acl_association.api](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/wafv2_web_acl_association) | resource |
<!-- END OF PRE-COMMIT-TERRAFORM DOCS HOOK -->
