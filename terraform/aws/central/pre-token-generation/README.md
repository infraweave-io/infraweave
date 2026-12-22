# pre-token-generation

A Cognito Pre Token Generation trigger for the CI token bridge.

A CI job exchanges its own OIDC token at the web API (`POST /api/v1/auth/exchange`). The
API verifies it, decides what the job may do, and requests a client-credentials token
from the user pool with the bridge's confidential app client (the user-pool module's
`enable_m2m_bridge`), passing the decision as `aws_client_metadata`. On
`TokenGeneration_ClientCredentials` this trigger copies a fixed set of keys from that
metadata into the access token:

- `infraweave:principal` (required)
- `infraweave:grants`
- `infraweave:ref`
- `infraweave:workflow_ref`
- the project claim (`claim_name`, `custom:allowed_projects` by default)

Anything else is dropped. Only requests from `m2m_bridge_client_id` get claims; other
clients get their token untouched. A malformed bridge request raises, which refuses the
token.

User sign-ins and refreshes: Cognito puts readable custom attributes in the ID token but
never in the access token, which clients send once it carries `iw/*` scopes (the user-pool
module's `enable_human_api_scopes`). With trigger version V2_0 or V3_0 this trigger copies
the user's stored project attribute (`claim_name`) into the access token, so the API finds
the same projects in either token. It adds nothing else to user tokens and never fails a
sign-in.

Nothing to build: the handler uses the standard library only, so `archive_file` zips
`handler.py` directly.

## Usage

The trigger is attached by the `user-pool` module, not by this one — the
`aws_cognito_user_pool` resource lives there and `lambda_config` can only be set on it.
This module needs the pool's ARN and the bridge client's id, and the pool needs this
module's Lambda ARN. Passing `module.pre_token_generation.lambda_arn` would close a cycle
(Lambda → bridge client → pool → Lambda), so build the ARN from the function's fixed name,
`infraweave-<environment>-pre-token-generation`.

```hcl
module "pre_token_generation" {
  source = "git::https://github.com/infraweave-io/infraweave.git//terraform/aws/central/pre-token-generation?ref=<ref>"

  environment          = local.environment
  region               = local.primary_region
  user_pool_arn        = module.user_pool.user_pool_arn
  m2m_bridge_client_id = module.user_pool.m2m_bridge_client_id
}

module "user_pool" {
  source = "git::https://github.com/infraweave-io/infraweave.git//terraform/aws/central/user-pool?ref=<ref>"

  environment = local.environment
  region      = local.primary_region
  account_id  = local.central_account_id

  user_pool_tier                      = "ESSENTIALS"
  enable_m2m_bridge                   = true
  enable_human_api_scopes             = true
  pre_token_generation_lambda_arn     = "arn:aws:lambda:${local.primary_region}:${local.central_account_id}:function:infraweave-${local.environment}-pre-token-generation"
  pre_token_generation_lambda_version = "V3_0"
}
```

Because the ARN is built rather than read, the pool no longer waits for the function: deploy
the function before attaching it, and before switching `pre_token_generation_lambda_version`.

`var.region` must be the pool's region: a Cognito trigger has to live in the same account
**and region** as the pool it is attached to.

Trigger version **V3_0** is what fires for client-credentials requests, and V2_0 or later is
what lets the trigger change access tokens; both need the Essentials or Plus feature plan.

### First apply

The pool can be updated before the function and its invoke permission exist, and token
requests fail until both do. Leave the `user-pool` module's `pre_token_generation_lambda_arn`
unset for the first apply and set it for a second — everything in this module is created
either way. Subsequent applies have no window.

## Tests

Standard library only — nothing to install:

```bash
python3 -m unittest discover -s pre-token-generation
```

<!-- BEGINNING OF PRE-COMMIT-TERRAFORM DOCS HOOK -->


## Inputs

| Name | Description | Type | Default | Required |
| ---- | ----------- | ---- | ------- | :------: |
| <a name="input_claim_name"></a> [claim\_name](#input\_claim\_name) | Project claim the bridge may set on CI tokens: the claim the web API reads a caller's projects (AWS account ids) from. | `string` | `"custom:allowed_projects"` | no |
| <a name="input_environment"></a> [environment](#input\_environment) | Environment name. Names the function, its roles and its log group. | `string` | n/a | yes |
| <a name="input_m2m_bridge_client_id"></a> [m2m\_bridge\_client\_id](#input\_m2m\_bridge\_client\_id) | App client id of the token bridge's confidential M2M client. Only client-credentials token requests from this client get custom claims, copied from the bridge's aws\_client\_metadata (a fixed set of keys, see M2M\_CLAIM\_KEYS in handler.py). Empty disables the M2M path. Requires the pool's pre token generation lambda\_version to be V3\_0, which needs the Essentials or Plus feature plan. | `string` | `""` | no |
| <a name="input_region"></a> [region](#input\_region) | AWS Region to create the Lambda in. Must be the same region as the user pool: a Cognito trigger has to live in the same account and region as the pool it is attached to. | `string` | n/a | yes |
| <a name="input_user_pool_arn"></a> [user\_pool\_arn](#input\_user\_pool\_arn) | ARN of the Cognito user pool the trigger is attached to. Scopes the Cognito invoke permission. Pass the user-pool module's user\_pool\_arn output. | `string` | n/a | yes |

## Outputs

| Name | Description |
| ---- | ----------- |
| <a name="output_execution_role_arn"></a> [execution\_role\_arn](#output\_execution\_role\_arn) | The Lambda's execution role, in case it needs further grants |
| <a name="output_lambda_arn"></a> [lambda\_arn](#output\_lambda\_arn) | The trigger's ARN. To attach it with the CI bridge, pass the user-pool module an ARN built from the function name instead (see README.md): this output would close a dependency cycle. |
| <a name="output_lambda_function_name"></a> [lambda\_function\_name](#output\_lambda\_function\_name) | Function name, for reading its logs |
| <a name="output_log_group_name"></a> [log\_group\_name](#output\_log\_group\_name) | CloudWatch log group the trigger writes to |

## Providers

| Name | Version |
| ---- | ------- |
| <a name="provider_archive"></a> [archive](#provider\_archive) | >= 2.0 |
| <a name="provider_aws"></a> [aws](#provider\_aws) | ~> 6.0 |

# Examples

Please check out the [how it is used in the bootstrap](https://github.com/infraweave-io/aws-bootstrap/blob/main/central.tf) repository for up-to-date examples if you need a custom solution.

## Resources

| Name | Type |
| ---- | ---- |
| [aws_cloudwatch_log_group.pre_token_generation](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudwatch_log_group) | resource |
| [aws_iam_role.pre_token_generation](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role) | resource |
| [aws_iam_role_policy_attachment.pre_token_generation_logs](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
| [aws_lambda_function.pre_token_generation](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/lambda_function) | resource |
| [aws_lambda_permission.pre_token_generation](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/lambda_permission) | resource |
| [archive_file.pre_token_generation](https://registry.terraform.io/providers/hashicorp/archive/latest/docs/data-sources/file) | data source |
<!-- END OF PRE-COMMIT-TERRAFORM DOCS HOOK -->
