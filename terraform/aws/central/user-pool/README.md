# user-pool

<!-- BEGINNING OF PRE-COMMIT-TERRAFORM DOCS HOOK -->


## Inputs

| Name | Description | Type | Default | Required |
| ---- | ----------- | ---- | ------- | :------: |
| <a name="input_account_id"></a> [account\_id](#input\_account\_id) | AWS Account ID | `string` | n/a | yes |
| <a name="input_allow_self_signup"></a> [allow\_self\_signup](#input\_allow\_self\_signup) | Let anyone register a Cognito account through the hosted UI. False leaves user creation to admins and SAML federation. | `bool` | `true` | no |
| <a name="input_cognito_callback_urls"></a> [cognito\_callback\_urls](#input\_cognito\_callback\_urls) | List of allowed callback URLs for Cognito | `list(string)` | <pre>[<br/>  "https://localhost:3000/callback"<br/>]</pre> | no |
| <a name="input_cognito_logout_urls"></a> [cognito\_logout\_urls](#input\_cognito\_logout\_urls) | List of allowed logout URLs for Cognito | `list(string)` | <pre>[<br/>  "https://localhost:3000/logout"<br/>]</pre> | no |
| <a name="input_enable_human_api_scopes"></a> [enable\_human\_api\_scopes](#input\_enable\_human\_api\_scopes) | Let the web client (aws\_cognito\_user\_pool\_client.main) request the "iw" resource server scopes (read, graph, logs, changes, cost, plan, apply, reapply, destroy, module:publish, module:promote, module:deprecate, stack:publish, stack:promote, stack:deprecate, provider:publish, policy:publish), so human access tokens can carry them. Creates the resource server if enable\_m2m\_bridge has not. The portal and CLI request iw/* scopes at login, and requesting a scope the client does not allow fails the login, so apply this first. Clients then send the access token, which Cognito issues without custom attributes, so this needs a V2\_0 or V3\_0 trigger that puts custom:allowed\_projects into it (for example the pre-token-generation module). | `bool` | `false` | no |
| <a name="input_enable_m2m_bridge"></a> [enable\_m2m\_bridge](#input\_enable\_m2m\_bridge) | Create the CI workload login bridge: an "iw" resource server (scopes read, graph, logs, changes, cost, plan, apply, reapply, destroy, module:publish, module:promote, module:deprecate, stack:publish, stack:promote, stack:deprecate, provider:publish, policy:publish), a confidential client-credentials app client and an SSM SecureString holding its secret. Pass the m2m\_bridge\_* outputs to the central module and m2m\_bridge\_client\_id to the pre-token-generation module. Needs pre\_token\_generation\_lambda\_version V3\_0 for the bridge's claims to reach the token. | `bool` | `false` | no |
| <a name="input_environment"></a> [environment](#input\_environment) | Environment name | `string` | n/a | yes |
| <a name="input_identity_center_enabled"></a> [identity\_center\_enabled](#input\_identity\_center\_enabled) | Deprecated: use saml\_enabled. | `bool` | `false` | no |
| <a name="input_identity_center_metadata_url"></a> [identity\_center\_metadata\_url](#input\_identity\_center\_metadata\_url) | Deprecated: use saml\_metadata\_url. | `string` | `""` | no |
| <a name="input_pre_token_generation_lambda_arn"></a> [pre\_token\_generation\_lambda\_arn](#input\_pre\_token\_generation\_lambda\_arn) | ARN of a Pre Token Generation Lambda to invoke on every token issuance. For example the pre-token-generation module, which adds the CI bridge's claims to its client-credentials tokens and the user's projects to user access tokens; pass an ARN built from its function name (see its README). Empty (the default) leaves the pool with no trigger. | `string` | `""` | no |
| <a name="input_pre_token_generation_lambda_version"></a> [pre\_token\_generation\_lambda\_version](#input\_pre\_token\_generation\_lambda\_version) | Event version the Pre Token Generation trigger is invoked with. V1\_0 customizes the ID token only; V2\_0 adds access tokens and V3\_0 adds machine-to-machine (client credentials) tokens, which the M2M bridge needs. V2\_0/V3\_0 require user\_pool\_tier ESSENTIALS or PLUS. Deploy a handler that understands the version before switching. Only used when pre\_token\_generation\_lambda\_arn is set. | `string` | `"V1_0"` | no |
| <a name="input_refresh_token_validity_days"></a> [refresh\_token\_validity\_days](#input\_refresh\_token\_validity\_days) | Refresh token lifetime of the web client in days: the longest a sign-in session can be renewed without signing in again. | `number` | `30` | no |
| <a name="input_region"></a> [region](#input\_region) | AWS Region | `string` | n/a | yes |
| <a name="input_saml_enabled"></a> [saml\_enabled](#input\_saml\_enabled) | Enable SAML federation to an external IdP (IAM Identity Center, Okta, Entra ID, ...). | `bool` | `false` | no |
| <a name="input_saml_metadata_url"></a> [saml\_metadata\_url](#input\_saml\_metadata\_url) | SAML 2.0 metadata URL of the IdP's application. | `string` | `""` | no |
| <a name="input_saml_only"></a> [saml\_only](#input\_saml\_only) | When the SAML provider exists, let the app client sign in through it only: the hosted UI redirects straight to the IdP with no password form. False keeps Cognito username/password sign-in next to it. | `bool` | `false` | no |
| <a name="input_saml_provider_name"></a> [saml\_provider\_name](#input\_saml\_provider\_name) | Name of the Cognito SAML identity provider. Surfaces in the hosted-UI IdP button and in the idp\_identifier, and federated usernames start with it ("<name>\_<subject>"). Changing it replaces the provider. | `string` | `"IdentityCenter"` | no |
| <a name="input_user_pool_tier"></a> [user\_pool\_tier](#input\_user\_pool\_tier) | Feature plan of the user pool: LITE, ESSENTIALS or PLUS. Null (the default) leaves it unmanaged. Pre token generation lambda\_version V2\_0/V3\_0, and so the M2M bridge, need ESSENTIALS or PLUS. | `string` | `null` | no |

## Outputs

| Name | Description |
| ---- | ----------- |
| <a name="output_issuer_url"></a> [issuer\_url](#output\_issuer\_url) | OIDC issuer URL used for JWT validation |
| <a name="output_m2m_bridge_client_id"></a> [m2m\_bridge\_client\_id](#output\_m2m\_bridge\_client\_id) | App client id of the CI bridge client. Pass to the central module's m2m\_bridge\_client\_id and the pre-token-generation module's m2m\_bridge\_client\_id. Empty when enable\_m2m\_bridge is false. |
| <a name="output_m2m_bridge_client_secret_parameter_arn"></a> [m2m\_bridge\_client\_secret\_parameter\_arn](#output\_m2m\_bridge\_client\_secret\_parameter\_arn) | ARN of the SSM SecureString holding the CI bridge client secret. Null when enable\_m2m\_bridge is false. |
| <a name="output_m2m_bridge_client_secret_parameter_name"></a> [m2m\_bridge\_client\_secret\_parameter\_name](#output\_m2m\_bridge\_client\_secret\_parameter\_name) | Name of the SSM SecureString holding the CI bridge client secret. Pass to the central module's m2m\_bridge\_client\_secret\_parameter\_name. Empty when enable\_m2m\_bridge is false. |
| <a name="output_m2m_scopes"></a> [m2m\_scopes](#output\_m2m\_scopes) | Full scope identifiers of the iw resource server (e.g. iw/read). Empty when neither enable\_m2m\_bridge nor enable\_human\_api\_scopes is set. |
| <a name="output_refresh_token_validity_seconds"></a> [refresh\_token\_validity\_seconds](#output\_refresh\_token\_validity\_seconds) | Refresh token lifetime of the web client (aws\_cognito\_user\_pool\_client.main) in seconds: the longest a sign-in session lasts without signing in again. For anything that has to outlive a session, such as per-user state a sign-in trigger stores. |
| <a name="output_saml_acs_url"></a> [saml\_acs\_url](#output\_saml\_acs\_url) | SAML Assertion Consumer Service (ACS) URL — set as the app's ACS / Single sign-on URL in the IdP |
| <a name="output_saml_entity_id"></a> [saml\_entity\_id](#output\_saml\_entity\_id) | SAML Audience / SP Entity ID — set as the app's Audience URI in the IdP |
| <a name="output_user_pool_arn"></a> [user\_pool\_arn](#output\_user\_pool\_arn) | n/a |
| <a name="output_user_pool_client_id"></a> [user\_pool\_client\_id](#output\_user\_pool\_client\_id) | n/a |
| <a name="output_user_pool_domain"></a> [user\_pool\_domain](#output\_user\_pool\_domain) | n/a |
| <a name="output_user_pool_endpoint"></a> [user\_pool\_endpoint](#output\_user\_pool\_endpoint) | n/a |
| <a name="output_user_pool_id"></a> [user\_pool\_id](#output\_user\_pool\_id) | n/a |

## Providers

| Name | Version |
| ---- | ------- |
| <a name="provider_aws"></a> [aws](#provider\_aws) | ~> 6.0 |

# Examples

Please check out the [how it is used in the bootstrap](https://github.com/infraweave-io/aws-bootstrap/blob/main/central.tf) repository for up-to-date examples if you need a custom solution.

## Resources

| Name | Type |
| ---- | ---- |
| [aws_cognito_identity_provider.saml](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cognito_identity_provider) | resource |
| [aws_cognito_resource_server.infraweave](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cognito_resource_server) | resource |
| [aws_cognito_user_pool.main](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cognito_user_pool) | resource |
| [aws_cognito_user_pool_client.m2m_bridge](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cognito_user_pool_client) | resource |
| [aws_cognito_user_pool_client.main](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cognito_user_pool_client) | resource |
| [aws_cognito_user_pool_domain.main](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cognito_user_pool_domain) | resource |
| [aws_ssm_parameter.m2m_bridge_client_secret](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/ssm_parameter) | resource |
<!-- END OF PRE-COMMIT-TERRAFORM DOCS HOOK -->
