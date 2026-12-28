# terraform-aws-infraweave-central

Alpha version, expect changes to happen

## Human project access

By default (`api_project_access = "claim"`) the web API gives a human any action in the
projects (AWS accounts) listed in their token's `custom:allowed_projects` claim. With
`api_project_access = "entitlements"` plain reads stay that way, but the sensitive reads
(`iw/graph`, `iw/logs`, `iw/changes`, `iw/cost`) and every plan, apply, reapply and destroy
are also put to the access policy (`api_access_rego_policy`, package `infraweave.access`,
default `access.rego`). It sees the permission sets a sign-in trigger recorded for the user
per account (`USER#<username>` items in the access table) and gives the scopes the caller
holds in each project; the route's scope must be among them.

CI tokens from the token bridge are put to the same policy in both modes, so CI needs the
access table either way. Publishing and promoting are decided by `publish_auth_rego_policy`.

Roll it out in this order, one apply per step:

1. Set `access_table_admin_principal_arns` (see below) and apply. Point a sign-in trigger at
   the `access_table_*` outputs so it records entitlements.
2. Once users have signed in again, set `api_project_access = "entitlements"`.
3. Let human logins request `iw/*` scopes (the user-pool module's `enable_human_api_scopes`),
   then set `api_scope_enforcement = "all"` once human sessions carry them.

## Access table lockdown

The access table holds what the API trusts in entitlements mode, so it is locked down
independently of IAM (`access_table.tf`):

| Principal | Items | Table, resource policy |
|-----|-----|-----|
| Sign-in trigger role (`infraweave-<environment>-pre-token-generation-role`, or `access_table_trigger_role_arn`) | write `USER#*` only (entitlements); no reads | nothing |
| Web API role (`infraweave_api_role-<environment>`) | read only (its IAM policy has `GetItem`) | nothing |
| Admin principals (`access_table_admin_principal_arns`) | read; write `AUTHZ#*` only (the Rego policy items) | everything: change or delete the table and its resource policy, backups, restores, exports |
| Everyone else, whatever their IAM policies say | nothing | read-only metadata (`Describe*`, `ListTagsOfResource`, `GetResourcePolicy`) |

- **Resource policy.** Explicit `Deny` statements with `Principal: "*"`, matched on
  `aws:PrincipalArn` (the role behind a session, including its path) and, for writes, on
  `dynamodb:LeadingKeys`. Writes and reads are listed action by action; everything else is
  denied to non-admins by exception (`NotAction`), so DynamoDB actions added later are denied
  by default.
- **KMS key.** The central key (`aws_kms_key.central`). The resource policy above is what
  limits access; the key adds no restriction of its own. The API role can use it through the
  key policy; a trigger role needs an IAM grant for it (the `access_table_kms_key_arn`
  output), through DynamoDB only.
- **Admin principals.** Default: the role running Terraform. That follows whoever applies,
  and a non-admin cannot even plan this module (refreshing the policy item needs `GetItem`), so
  set the list explicitly to your pipeline role and a break-glass role. List role ARNs with
  their path; an SSO role lives under `aws-reserved/sso.amazonaws.com/`.
- **Break glass.** An admin principal changes or deletes the table's resource policy
  (`aws dynamodb put-resource-policy` / `delete-resource-policy`), or updates
  `access_table_admin_principal_arns` and applies. Nobody else can.
- **Unmanageable table.** Removing every admin principal — deleting the roles, or applying a
  list with roles nobody can assume — leaves no IAM principal able to change the table or its
  resource policy. Keep at least one durable break-glass role in the list.
- **Tamper alerts** (`enable_access_table_tamper_alerts`, default off). EventBridge rules on
  CloudTrail management events send changes to the table, its resource policy, the trigger
  Lambda and the trigger role to the
  notification topic (`infraweave-<environment>`). They need CloudTrail management events in
  the account and a topic policy that lets `events.amazonaws.com` publish (the topic is not
  managed here). IAM events are forwarded from us-east-1. The Lambda rule only sees the
  trigger if it runs in the primary region. The rules match every caller, so Terraform's own
  changes (for example `UpdateTimeToLive` when TTL is first enabled) alert too, as do denied
  attempts by anyone else.
- **TTL.** Enabled on `expires_at`, which a sign-in trigger sets on each entitlements item to
  outlive the sign-in session; the policy items have none. Expired items are deleted by
  DynamoDB itself, which is not subject to the resource policy; changing the TTL setting
  (`UpdateTimeToLive`) is admin-only like any other table change.
- **One table, primary region.** Every region's web API reads the table in the primary
  region, so the other regions need `primary_region` set.

## Authorizer on the CI token exchange

`POST /api/v1/auth/exchange` has no API Gateway authorizer by default: the web API verifies the
CI system's OIDC token itself. Set `auth_exchange_authorizer` to have API Gateway check the token
first, so that requests without a valid one never invoke the Lambda:

```hcl
auth_exchange_trusted_issuers = {
  "https://token.actions.githubusercontent.com" = { audience = "infraweave" }
}
auth_exchange_authorizer = {
  issuer_url = "https://token.actions.githubusercontent.com"
  audience   = "infraweave"
}
```

It covers one issuer; tokens from any other trusted issuer are then rejected. The authorizer
proves only that the issuer made the token for this audience, which anyone on a public CI system
can obtain; `api_exchange_rego_policy` still decides who gets access.

API Gateway reads the token from the `Authorization` header, but the `infraweave` CLI sends it only
in the request body. With the authorizer on, `infraweave login --ci`, the automatic CI login and
their renewals get 401. Do the exchange in the workflow instead, and store the result where the CLI
reads it:

```yaml
permissions:
  id-token: write
steps:
  - name: Log in to InfraWeave
    shell: bash
    env:
      API: https://<api>
    run: |
      set -euo pipefail
      oidc=$(curl -fsS -H "Authorization: Bearer $ACTIONS_ID_TOKEN_REQUEST_TOKEN" \
        "$ACTIONS_ID_TOKEN_REQUEST_URL&audience=infraweave" | jq -er .value)
      echo "::add-mask::$oidc"
      token=$(jq -n --arg t "$oidc" '{subject_token: $t}' |
        curl -fsS "$API/api/v1/auth/exchange" -H "Authorization: Bearer $oidc" \
          -H "Content-Type: application/json" --data @- | jq -er .access_token)
      echo "::add-mask::$token"
      umask 077
      mkdir -p ~/.infraweave
      jq -n --arg t "$token" --arg api "$API" \
        '{access_token: $t, id_token: $t, api_endpoint: $api, method: "ci"}' \
        > ~/.infraweave/tokens.json
```

The CLI cannot renew this token: from 60 seconds before it expires, commands fail until the step
runs again.

<!-- BEGIN_TF_DOCS -->

<!-- END_TF_DOCS -->
<!-- BEGINNING OF PRE-COMMIT-TERRAFORM DOCS HOOK -->


## Inputs

| Name | Description | Type | Default | Required |
|------|-------------|------|---------|:--------:|
| <a name="input_access_table_admin_principal_arns"></a> [access\_table\_admin\_principal\_arns](#input\_access\_table\_admin\_principal\_arns) | IAM role (or user) ARNs that administer the access table: the only principals that can change or delete the table and its resource policy, and write the Rego policy item (AUTHZ#*). Use role ARNs as aws:PrincipalArn sees them, i.e. including any path (SSO roles live under aws-reserved/sso.amazonaws.com/). Null (the default) means the role running Terraform (aws\_iam\_session\_context), which changes with whoever applies, so set it explicitly to the role(s) your pipeline and break-glass procedure use. Removing every principal that can still assume one of these roles leaves the table unmanageable. Only used in the primary region. | `list(string)` | `null` | no |
| <a name="input_access_table_trigger_role_arn"></a> [access\_table\_trigger\_role\_arn](#input\_access\_table\_trigger\_role\_arn) | Execution role ARN of the pre-token-generation trigger, the only principal allowed to write entitlements (USER#*) to the access table. Null (the default) derives it from the name the pre-token-generation module gives it: arn:aws:iam::<central account>:role/infraweave-<environment>-pre-token-generation-role. | `string` | `null` | no |
| <a name="input_all_regions"></a> [all\_regions](#input\_all\_regions) | List of all regions that forms the InfraWeave platform | `list(string)` | n/a | yes |
| <a name="input_all_workload_projects"></a> [all\_workload\_projects](#input\_all\_workload\_projects) | List of workload project names to project id + regions, github\_repos should to be set when `enable_webhook_processor` is true | <pre>list(<br/>    object({<br/>      project_id          = string<br/>      name                = string<br/>      description         = string<br/>      regions             = list(string)<br/>      github_repos_deploy = list(string)<br/>      github_repos_oidc   = list(string)<br/>    })<br/>  )</pre> | n/a | yes |
| <a name="input_api_access_rego_policy"></a> [api\_access\_rego\_policy](#input\_api\_access\_rego\_policy) | Rego policy (package infraweave.access) the web API asks what a caller may do in a project; see internal-api/src/access/README.md. Null uses the example policy shipped with this module (access.rego). | `string` | `null` | no |
| <a name="input_api_custom_domain_certificate_arn"></a> [api\_custom\_domain\_certificate\_arn](#input\_api\_custom\_domain\_certificate\_arn) | ACM certificate ARN for api\_custom\_domain\_name, in this region (not us-east-1 unless the API is there). When null, the module creates one; it is validated by the domain's existing ACM DNS validation record (one per domain and account, shared across regions), which must already exist. | `string` | `null` | no |
| <a name="input_api_custom_domain_name"></a> [api\_custom\_domain\_name](#input\_api\_custom\_domain\_name) | Optional custom domain for the web API. Set it to the frontend's domain (frontend\_domain\_name, or the domain of a separately deployed frontend-hosting) so the CloudFront /api/* proxy can forward the Host header, which IAM (SigV4) requests through CloudFront need. DNS stays pointed at CloudFront. | `string` | `null` | no |
| <a name="input_api_exchange_rego_policy"></a> [api\_exchange\_rego\_policy](#input\_api\_exchange\_rego\_policy) | Rego policy (package infraweave.exchange) for exchanging CI OIDC tokens; see internal-api/src/token\_exchange/README.md. Null leaves token exchange unconfigured, so it is refused. | `string` | `null` | no |
| <a name="input_api_lambda_memory_size"></a> [api\_lambda\_memory\_size](#input\_api\_lambda\_memory\_size) | Memory for the web API Lambda in MB. Lambda allocates CPU in proportion (1,769 MB = one vCPU), so this also sets how fast cold starts and new connections are. | `number` | `256` | no |
| <a name="input_api_origin_verify"></a> [api\_origin\_verify](#input\_api\_origin\_verify) | Require web API requests to come through the frontend CloudFront proxy (and its WAF), proven by a secret header CloudFront adds:<br/>  off     - no secret.<br/>  send    - generate the secret; CloudFront sends it, nothing checks it.<br/>  enforce - the API Lambda also rejects HTTP requests without it.<br/>Go off -> send -> enforce in separate applies: CloudFront takes minutes to deploy, and enforcing first would reject browser traffic until it has. Pass the api\_origin\_verify\_secret output to a separately deployed frontend-hosting. | `string` | `"off"` | no |
| <a name="input_api_project_access"></a> [api\_project\_access](#input\_api\_project\_access) | Where the web API gets a human's project access (AUTH\_PROJECT\_ACCESS). "claim" (the default): the custom:allowed\_projects claim, any action. "entitlements": plain reads still need only the account in that claim; the sensitive reads (graph, logs, changes, cost) and every plan, apply, reapply and destroy also need the route's scope among the caller's scopes in that account, as decided by api\_access\_rego\_policy from the user's permission sets there (USER# items in the access table, written by a sign-in trigger). CI tokens are put to api\_access\_rego\_policy for those requests in both modes (from their project claim, scopes and deploy grants), so CI needs the access table either way (secondary regions: primary\_region set). | `string` | `"claim"` | no |
| <a name="input_api_scope_enforcement"></a> [api\_scope\_enforcement](#input\_api\_scope\_enforcement) | OAuth scope checks on the web API routes. "bridge" (the default): the API Lambda checks the scopes of CI tokens minted by the token bridge only; human tokens are not checked. "all": API Gateway requires a route scope on every JWT route and the Lambda checks every caller, which rejects any token without a scope claim, Cognito ID tokens included. Switch to "all" only once human logins send access tokens with iw/* scopes. | `string` | `"bridge"` | no |
| <a name="input_api_throttle_burst_limit"></a> [api\_throttle\_burst\_limit](#input\_api\_throttle\_burst\_limit) | Burst limit for the whole web API stage, shared by all callers. | `number` | `5000` | no |
| <a name="input_api_throttle_rate_limit"></a> [api\_throttle\_rate\_limit](#input\_api\_throttle\_rate\_limit) | Steady-state requests per second for the whole web API stage, shared by all callers. Lower it so the API Lambda cannot use up the account's shared Lambda concurrency. Per-client limits are the WAF's (waf\_rate\_limit\_per\_ip, or the frontend-hosting module's). | `number` | `10000` | no |
| <a name="input_auth_config"></a> [auth\_config](#input\_auth\_config) | Required OIDC authentication configuration for the web API. Works with any JWT-compatible provider (Cognito, Okta, Auth0, etc.) | <pre>object({<br/>    issuer_url   = string           # Full OIDC issuer URL (e.g., https://cognito-idp.us-west-2.amazonaws.com/us-west-2_xxx, https://dev-123.okta.com/oauth2/default)<br/>    client_id    = string           # OIDC client/application ID (audience for JWT validation)<br/>    domain       = optional(string) # Auth domain for frontend login redirects (e.g., myapp.auth.us-west-2.amazoncognito.com, dev-123.okta.com)<br/>    user_pool_id = optional(string) # Cognito User Pool ID — only needed when using Cognito for admin API operations<br/>  })</pre> | n/a | yes |
| <a name="input_auth_exchange_authorizer"></a> [auth\_exchange\_authorizer](#input\_auth\_exchange\_authorizer) | JWT authorizer on POST /api/v1/auth/exchange. Null (the default) means authorization NONE: the web API alone verifies the CI token. When set, API Gateway also checks it first, so tokens from any other issuer are rejected before they reach the web API. issuer\_url and audience must match an entry in auth\_exchange\_trusted\_issuers, and API Gateway must be able to reach the issuer's OIDC discovery document. Clients must send the CI token as Authorization: Bearer as well as in the body; the infraweave CLI only does the latter, so its CI login gets 401 (see the README). Only used when m2m\_bridge\_client\_id is set. | <pre>object({<br/>    issuer_url = string<br/>    audience   = string<br/>  })</pre> | `null` | no |
| <a name="input_auth_exchange_throttle_burst_limit"></a> [auth\_exchange\_throttle\_burst\_limit](#input\_auth\_exchange\_throttle\_burst\_limit) | Burst limit for POST /api/v1/auth/exchange, shared by all callers. Only used when m2m\_bridge\_client\_id is set. | `number` | `20` | no |
| <a name="input_auth_exchange_throttle_rate_limit"></a> [auth\_exchange\_throttle\_rate\_limit](#input\_auth\_exchange\_throttle\_rate\_limit) | Steady-state requests per second for POST /api/v1/auth/exchange, shared by all callers. Only used when m2m\_bridge\_client\_id is set. | `number` | `10` | no |
| <a name="input_auth_exchange_trusted_issuers"></a> [auth\_exchange\_trusted\_issuers](#input\_auth\_exchange\_trusted\_issuers) | OIDC issuers whose tokens POST /api/v1/auth/exchange accepts, keyed by issuer URL, with the audience the token must carry and the allowed signing algorithms. E.g. { "https://token.actions.githubusercontent.com" = { audience = "infraweave" } }. Empty (the default) trusts no issuer. | <pre>map(object({<br/>    audience   = string<br/>    algorithms = optional(list(string), ["RS256"])<br/>  }))</pre> | `{}` | no |
| <a name="input_chat_api_endpoint"></a> [chat\_api\_endpoint](#input\_chat\_api\_endpoint) | Fallback API Gateway invoke URL to set as INFRAWEAVE\_API\_ENDPOINT on the Chat Lambda when enable\_api\_gw is false. | `string` | `""` | no |
| <a name="input_chat_bedrock_model_id"></a> [chat\_bedrock\_model\_id](#input\_chat\_bedrock\_model\_id) | Bedrock model ID or inference profile ID the chat Lambda invokes, set as BEDROCK\_MODEL\_ID. | `string` | `"us.amazon.nova-pro-v1:0"` | no |
| <a name="input_cors_allow_origins"></a> [cors\_allow\_origins](#input\_cors\_allow\_origins) | List of allowed origins for the web API CORS configuration. Must be explicit origins (e.g. https://app.example.com); "*" is rejected because it is unsafe combined with the Authorization header. | `list(string)` | <pre>[<br/>  "http://localhost:3000"<br/>]</pre> | no |
| <a name="input_create_github_oidc_provider"></a> [create\_github\_oidc\_provider](#input\_create\_github\_oidc\_provider) | n/a | `bool` | `true` | no |
| <a name="input_deny_insecure_transport"></a> [deny\_insecure\_transport](#input\_deny\_insecure\_transport) | Deny requests to the central buckets that don't use TLS. Turn off only for an endpoint that serves plain HTTP, such as an emulator. | `bool` | `true` | no |
| <a name="input_enable_access_table_tamper_alerts"></a> [enable\_access\_table\_tamper\_alerts](#input\_enable\_access\_table\_tamper\_alerts) | Send changes to the access table, its resource policy, the trigger Lambda and the trigger role to the notification topic (EventBridge rules on CloudTrail management events; IAM events are forwarded from us-east-1). Needs CloudTrail management events in the account and a topic policy that lets events.amazonaws.com publish. Only used in the primary region. | `bool` | `false` | no |
| <a name="input_enable_api_gw"></a> [enable\_api\_gw](#input\_enable\_api\_gw) | Enable the web API Gateway with JWT authentication. Requires auth\_config to be set when enabled. | `bool` | `true` | no |
| <a name="input_enable_api_write_routes"></a> [enable\_api\_write\_routes](#input\_enable\_api\_write\_routes) | Expose the web API's write routes: publish (module, stack, provider, policy), deprecate (module, stack) and deployment operations (apply, plan, destroy, reapply). When false API Gateway returns 404 for them; reads, chat, auth/token and provider download are unaffected. Only used when enable\_api\_gw is true. | `bool` | `true` | no |
| <a name="input_enable_chat"></a> [enable\_chat](#input\_enable\_chat) | Create the Chat Lambda and its API route. Turn off in regions where chat should not run; the frontend CloudFront can send /api/v1/chat to the primary region instead (frontend-hosting api\_chat\_origin\_url). | `bool` | `true` | no |
| <a name="input_enable_frontend_hosting"></a> [enable\_frontend\_hosting](#input\_enable\_frontend\_hosting) | Host the InfraWeave frontend SPA on S3 + CloudFront. Serves production at the root and PR previews under /pr-<N>/ prefixes, with a GitHub OIDC deploy role. | `bool` | `false` | no |
| <a name="input_enable_observability"></a> [enable\_observability](#input\_enable\_observability) | Enable CloudWatch cross-account observability with OAM sink and dashboard | `bool` | `true` | no |
| <a name="input_enable_service_level_objectives"></a> [enable\_service\_level\_objectives](#input\_enable\_service\_level\_objectives) | Create CloudWatch Application Signals SLOs for this account's services. | `bool` | `false` | no |
| <a name="input_enable_transaction_search"></a> [enable\_transaction\_search](#input\_enable\_transaction\_search) | Enable X-Ray Transaction Search for this account and region, which is what populates the Traces tab in CloudWatch Application Signals. Spans go to a dedicated aws/spans log group, not the service log groups. Off by default because it is account-wide; set telemetry\_exporter to "xray-otlp" alongside it, since the OTLP endpoint that feeds Transaction Search requires it. | `bool` | `false` | no |
| <a name="input_enable_waf"></a> [enable\_waf](#input\_enable\_waf) | Attach an AWS WAFv2 web ACL (managed rules + per-IP rate limit) to the web API Gateway. Disabled by default to avoid the ~$5/Web ACL + ~$1/rule monthly cost per region; enable for production. | `bool` | `false` | no |
| <a name="input_enable_webhook_processor"></a> [enable\_webhook\_processor](#input\_enable\_webhook\_processor) | Create a webhook processor for the region, should be enabled in all regions if enabled in primary | `bool` | `false` | no |
| <a name="input_enable_webhook_processor_endpoint"></a> [enable\_webhook\_processor\_endpoint](#input\_enable\_webhook\_processor\_endpoint) | Create a public webhook endpoint for the region for GitHub application or Gitlab Webhook integration. Only needed for primary, however, it can be enabled in secondary regions as well if you need redundancy. Messages will be routed to the correct region based on the project\_map anyway. | `bool` | `false` | no |
| <a name="input_environment"></a> [environment](#input\_environment) | Environment for InfraWeave, e.g. dev, test, prod | `string` | n/a | yes |
| <a name="input_frontend_acm_certificate_arn"></a> [frontend\_acm\_certificate\_arn](#input\_frontend\_acm\_certificate\_arn) | ARN of a validated ACM certificate (in us-east-1) for frontend\_domain\_name. Required when enable\_frontend\_hosting is true. See frontend-hosting/README.md for the one-time creation step. | `string` | `""` | no |
| <a name="input_frontend_domain_name"></a> [frontend\_domain\_name](#input\_frontend\_domain\_name) | Custom domain the frontend is served from, e.g. app.example.com. Required when enable\_frontend\_hosting is true. | `string` | `""` | no |
| <a name="input_frontend_enable_api_proxy"></a> [frontend\_enable\_api\_proxy](#input\_frontend\_enable\_api\_proxy) | Proxy /api/* on the frontend distribution to the web API Gateway, so browser API calls are same-origin and pass through the frontend WAF. Requires enable\_api\_gw in the same region; then set the frontend's API URL to https://frontend_domain_name. | `bool` | `false` | no |
| <a name="input_frontend_enable_waf"></a> [frontend\_enable\_waf](#input\_frontend\_enable\_waf) | Attach a CLOUDFRONT-scoped WAF (in us-east-1) that blocks by default and only allows requests from frontend\_waf\_allowed\_ip\_cidrs, plus AWS managed protections. | `bool` | `false` | no |
| <a name="input_frontend_github_repos"></a> [frontend\_github\_repos](#input\_frontend\_github\_repos) | GitHub repos (owner/name) allowed to assume the frontend deploy role via OIDC, e.g. ["infraweave-io/infraweave-frontend"]. | `list(string)` | `[]` | no |
| <a name="input_frontend_waf_allowed_ip_cidrs"></a> [frontend\_waf\_allowed\_ip\_cidrs](#input\_frontend\_waf\_allowed\_ip\_cidrs) | IPv4 CIDRs allowed to reach the frontend when frontend\_enable\_waf is true, e.g. ["203.0.113.4/32"]. Everything else is blocked. | `list(string)` | `[]` | no |
| <a name="input_frontend_waf_ci_allowed_ip_cidrs"></a> [frontend\_waf\_ci\_allowed\_ip\_cidrs](#input\_frontend\_waf\_ci\_allowed\_ip\_cidrs) | IPv4 CIDRs of CI runners, e.g. the "actions" IPv4 ranges from https://api.github.com/meta. Requests from them reach /api/* through the frontend WAF only with an x-infraweave-ci header matching frontend\_waf\_ci\_header\_values. | `list(string)` | `[]` | no |
| <a name="input_frontend_waf_ci_header_values"></a> [frontend\_waf\_ci\_header\_values](#input\_frontend\_waf\_ci\_header\_values) | Accepted x-infraweave-ci header values for requests from frontend\_waf\_ci\_allowed\_ip\_cidrs. Give CI jobs the value via INFRAWEAVE\_CI\_HEADER. List two only while rotating. | `list(string)` | `[]` | no |
| <a name="input_frontend_waf_rate_limit"></a> [frontend\_waf\_rate\_limit](#input\_frontend\_waf\_rate\_limit) | Maximum /api/* requests per Authorization token in a 5-minute window before the frontend WAF blocks that token's requests. | `number` | `2000` | no |
| <a name="input_internal_api_image_uri"></a> [internal\_api\_image\_uri](#input\_internal\_api\_image\_uri) | Container image of the internal-api (webserver-api) Lambda. | `string` | `"infraweave/internal-api"` | no |
| <a name="input_internal_api_telemetry_exporter"></a> [internal\_api\_telemetry\_exporter](#input\_internal\_api\_telemetry\_exporter) | Telemetry exporter for the internal-api (webserver-api) Lambda. Defaults to "otlp-http" because the internal-api image bundles an OpenTelemetry collector extension (localhost:4318) that forwards to X-Ray. Use "aws" for direct export or "none" to disable. | `string` | `"otlp-http"` | no |
| <a name="input_is_primary_region"></a> [is\_primary\_region](#input\_is\_primary\_region) | Whether this region is the primary region for global resources such as roles and OIDC provider | `bool` | `false` | no |
| <a name="input_m2m_bridge_client_id"></a> [m2m\_bridge\_client\_id](#input\_m2m\_bridge\_client\_id) | App client id of the Cognito CI bridge client (user-pool module output m2m\_bridge\_client\_id). When set, the web API can mint CI tokens, the JWT authorizer accepts them, and POST /api/v1/auth/exchange is created. Empty (the default) disables all of it. | `string` | `""` | no |
| <a name="input_m2m_bridge_client_secret_parameter_name"></a> [m2m\_bridge\_client\_secret\_parameter\_name](#input\_m2m\_bridge\_client\_secret\_parameter\_name) | Name of the SSM SecureString holding the CI bridge client secret (user-pool module output m2m\_bridge\_client\_secret\_parameter\_name). Required when m2m\_bridge\_client\_id is set. Read by the web API Lambda in its own region. | `string` | `""` | no |
| <a name="input_oidc_allowed_github_repos"></a> [oidc\_allowed\_github\_repos](#input\_oidc\_allowed\_github\_repos) | List of allowed GitHub repositories in format ["SomeOrg/repo", "AnotherOrg/another-repo"] for access to the platform | `list(string)` | `[]` | no |
| <a name="input_primary_region"></a> [primary\_region](#input\_primary\_region) | The primary region. Required in the other regions: their web API reads the access table there, and with api\_origin\_verify enabled the shared origin secret from the primary region's SSM parameter. | `string` | `null` | no |
| <a name="input_publish_auth_rego_policy"></a> [publish\_auth\_rego\_policy](#input\_publish\_auth\_rego\_policy) | Rego policy (package infraweave.publish) the web API asks whether a caller may publish; see internal-api/src/publish\_auth/README.md. The default denies every publish. | `string` | `"package infraweave.publish\n\ndefault allow := false\n"` | no |
| <a name="input_region"></a> [region](#input\_region) | AWS region | `string` | n/a | yes |
| <a name="input_slo_availability_attainment"></a> [slo\_availability\_attainment](#input\_slo\_availability\_attainment) | Ratio of good periods required over the rolling window. Loose on purpose until there is enough data to derive a real target. | `number` | `99` | no |
| <a name="input_slo_availability_threshold"></a> [slo\_availability\_threshold](#input\_slo\_availability\_threshold) | Percentage of successful invocations a period must reach to count as good. | `number` | `99` | no |
| <a name="input_slo_availability_warning"></a> [slo\_availability\_warning](#input\_slo\_availability\_warning) | Attainment level at which the SLO is flagged as at risk. | `number` | `99.5` | no |
| <a name="input_slo_latency_threshold_ms"></a> [slo\_latency\_threshold\_ms](#input\_slo\_latency\_threshold\_ms) | p90 latency in milliseconds a period must stay under to count as good. Observed p90 is ~200ms; cold starts land in p99 and are deliberately excluded. | `number` | `500` | no |
| <a name="input_telemetry_environment"></a> [telemetry\_environment](#input\_telemetry\_environment) | Value for the deployment.environment resource attribute, e.g. project1-prod. Application Signals builds a service identity from name, type and environment; unset, every account shares the platform default (lambda:default / ecs:default) and its services become indistinguishable in the console and in dashboard series labels. | `string` | `""` | no |
| <a name="input_telemetry_exporter"></a> [telemetry\_exporter](#input\_telemetry\_exporter) | Telemetry exporter for InfraWeave services that export directly (api-chat). Use "none" to disable span export or "aws" to export traces directly to AWS X-Ray via OTLP HTTP. api-chat has no collector, so "otlp-http" is not valid here; see internal\_api\_telemetry\_exporter for the collector-backed Lambda. | `string` | `"none"` | no |
| <a name="input_terraform_state_additional_role_arns"></a> [terraform\_state\_additional\_role\_arns](#input\_terraform\_state\_additional\_role\_arns) | Additional IAM role ARN patterns to allow access to the Terraform state bucket of its own account id within the same organization | `list(string)` | <pre>[<br/>  "arn:aws:iam::*:role/aws-reserved/sso.amazonaws.com/*/AWSReservedSSO_AdministratorAccess_*"<br/>]</pre> | no |
| <a name="input_transaction_search_indexing_percentage"></a> [transaction\_search\_indexing\_percentage](#input\_transaction\_search\_indexing\_percentage) | Percentage of spans Transaction Search indexes for attribute search. Indexing is the billed portion; at 0 spans are still stored and viewable, just not searchable by attribute. | `number` | `0` | no |
| <a name="input_waf_rate_limit_per_ip"></a> [waf\_rate\_limit\_per\_ip](#input\_waf\_rate\_limit\_per\_ip) | WAF rate-based rule limit: max requests per 5-minute window per source IP before blocking. Only used when enable\_waf is true. | `number` | `2000` | no |
| <a name="input_workload_account_ids"></a> [workload\_account\_ids](#input\_workload\_account\_ids) | List of workload account IDs to share the observability sink with. Defaults to extracting from all\_workload\_projects if not provided. | `list(string)` | `[]` | no |

## Outputs

| Name | Description |
|------|-------------|
| <a name="output_access_table_arn"></a> [access\_table\_arn](#output\_access\_table\_arn) | ARN of the web API access table, primary region only. Null outside the primary region. |
| <a name="output_access_table_kms_key_arn"></a> [access\_table\_kms\_key\_arn](#output\_access\_table\_kms\_key\_arn) | ARN of the KMS key the access table is encrypted with (the central key), primary region only. Null outside the primary region. |
| <a name="output_access_table_name"></a> [access\_table\_name](#output\_access\_table\_name) | Name of the web API access table (policies and user entitlements), primary region only; pass as access\_table\_name to a sign-in trigger that records entitlements. Null outside the primary region. |
| <a name="output_api_origin_verify_secret"></a> [api\_origin\_verify\_secret](#output\_api\_origin\_verify\_secret) | Secret the frontend CloudFront proxy must send to the web API (api\_origin\_verify); pass as api\_origin\_verify\_secret to frontend-hosting |
| <a name="output_central_output"></a> [central\_output](#output\_central\_output) | n/a |
| <a name="output_frontend_bucket_name"></a> [frontend\_bucket\_name](#output\_frontend\_bucket\_name) | S3 bucket hosting the frontend assets (set as the S3\_BUCKET repo variable) |
| <a name="output_frontend_cloudfront_distribution_id"></a> [frontend\_cloudfront\_distribution\_id](#output\_frontend\_cloudfront\_distribution\_id) | CloudFront distribution ID (set as the CLOUDFRONT\_DISTRIBUTION\_ID repo variable) |
| <a name="output_frontend_cloudfront_domain_name"></a> [frontend\_cloudfront\_domain\_name](#output\_frontend\_cloudfront\_domain\_name) | CloudFront distribution domain — point frontend\_domain\_name's DNS at this |
| <a name="output_frontend_cognito_callback_url"></a> [frontend\_cognito\_callback\_url](#output\_frontend\_cognito\_callback\_url) | Callback URL to register on the Cognito app client for production login |
| <a name="output_frontend_deploy_role_arn"></a> [frontend\_deploy\_role\_arn](#output\_frontend\_deploy\_role\_arn) | IAM role ARN for the frontend GitHub Actions deploy workflows (set as the AWS\_ROLE\_ARN repo variable) |
| <a name="output_frontend_site_url"></a> [frontend\_site\_url](#output\_frontend\_site\_url) | Public URL of the production frontend |
| <a name="output_observability_sink_arn"></a> [observability\_sink\_arn](#output\_observability\_sink\_arn) | ARN of the CloudWatch Observability Access Manager sink |
| <a name="output_observability_sink_id"></a> [observability\_sink\_id](#output\_observability\_sink\_id) | ID of the CloudWatch Observability Access Manager sink |
| <a name="output_oidc_role_arn"></a> [oidc\_role\_arn](#output\_oidc\_role\_arn) | n/a |
| <a name="output_webhook_endpoint"></a> [webhook\_endpoint](#output\_webhook\_endpoint) | n/a |
| <a name="output_webserver_api_custom_domain_origin_url"></a> [webserver\_api\_custom\_domain\_origin\_url](#output\_webserver\_api\_custom\_domain\_origin\_url) | Origin URL for the API's custom domain (api\_custom\_domain\_name); pass as api\_gateway\_url to frontend-hosting together with api\_forward\_host\_header = true |
| <a name="output_webserver_api_custom_domain_target"></a> [webserver\_api\_custom\_domain\_target](#output\_webserver\_api\_custom\_domain\_target) | Regional endpoint host name of the API's custom domain (d-....execute-api.<region>.amazonaws.com), for a latency-based DNS record that the frontend CloudFront uses as origin |
| <a name="output_webserver_api_gateway_url"></a> [webserver\_api\_gateway\_url](#output\_webserver\_api\_gateway\_url) | API Gateway URL for frontend |
| <a name="output_webserver_auth_client_id"></a> [webserver\_auth\_client\_id](#output\_webserver\_auth\_client\_id) | OIDC client ID |
| <a name="output_webserver_auth_domain"></a> [webserver\_auth\_domain](#output\_webserver\_auth\_domain) | Auth domain for frontend login |
| <a name="output_webserver_auth_issuer_url"></a> [webserver\_auth\_issuer\_url](#output\_webserver\_auth\_issuer\_url) | OIDC issuer URL |
| <a name="output_webserver_frontend_config"></a> [webserver\_frontend\_config](#output\_webserver\_frontend\_config) | Frontend environment variables for React app configuration |

## Providers

| Name | Version |
|------|---------|
| <a name="provider_aws"></a> [aws](#provider\_aws) | 5.77.0 |

# Examples

Please check out the [how it is used in the bootstrap](https://github.com/infraweave-io/aws-bootstrap/blob/main/central.tf) repository for up-to-date examples if you need a custom solution.

## Resources

| Name | Type |
|------|------|
| [aws_cloudcontrolapi_resource.availability](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudcontrolapi_resource) | resource |
| [aws_cloudcontrolapi_resource.central_api_latency](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudcontrolapi_resource) | resource |
| [aws_cloudwatch_dashboard.observability](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudwatch_dashboard) | resource |
| [aws_cloudwatch_event_rule.access_tamper](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudwatch_event_rule) | resource |
| [aws_cloudwatch_event_rule.access_tamper_iam_forward](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudwatch_event_rule) | resource |
| [aws_cloudwatch_event_target.access_tamper](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudwatch_event_target) | resource |
| [aws_cloudwatch_event_target.access_tamper_iam_forward](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudwatch_event_target) | resource |
| [aws_cloudwatch_log_resource_policy.transaction_search](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudwatch_log_resource_policy) | resource |
| [aws_dynamodb_resource_policy.access](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_resource_policy) | resource |
| [aws_dynamodb_resource_policy.change_records](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_resource_policy) | resource |
| [aws_dynamodb_resource_policy.config](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_resource_policy) | resource |
| [aws_dynamodb_resource_policy.deployments](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_resource_policy) | resource |
| [aws_dynamodb_resource_policy.events](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_resource_policy) | resource |
| [aws_dynamodb_resource_policy.modules](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_resource_policy) | resource |
| [aws_dynamodb_resource_policy.policies](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_resource_policy) | resource |
| [aws_dynamodb_resource_policy.terraform_locks](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_resource_policy) | resource |
| [aws_dynamodb_table.access](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table) | resource |
| [aws_dynamodb_table.change_records](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table) | resource |
| [aws_dynamodb_table.config](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table) | resource |
| [aws_dynamodb_table.deployments](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table) | resource |
| [aws_dynamodb_table.events](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table) | resource |
| [aws_dynamodb_table.modules](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table) | resource |
| [aws_dynamodb_table.policies](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table) | resource |
| [aws_dynamodb_table.terraform_locks](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table) | resource |
| [aws_dynamodb_table_item.access_policy](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table_item) | resource |
| [aws_dynamodb_table_item.all_projects](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table_item) | resource |
| [aws_dynamodb_table_item.config](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table_item) | resource |
| [aws_dynamodb_table_item.exchange_policy](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table_item) | resource |
| [aws_dynamodb_table_item.publish_policy](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/dynamodb_table_item) | resource |
| [aws_iam_policy.module_read](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_policy) | resource |
| [aws_iam_policy.module_write](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_policy) | resource |
| [aws_iam_policy.publish_access](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_policy) | resource |
| [aws_iam_policy.workload_launch_runner](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_policy) | resource |
| [aws_iam_policy.workload_read](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_policy) | resource |
| [aws_iam_policy.workload_write](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_policy) | resource |
| [aws_iam_role.access_tamper_iam_forward](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role) | resource |
| [aws_iam_role.api_publish_role](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role) | resource |
| [aws_iam_role.api_workload_role](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role) | resource |
| [aws_iam_role.reconciler_workload_role](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role) | resource |
| [aws_iam_role.runner_workload_role](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role) | resource |
| [aws_iam_role_policy.access_tamper_iam_forward](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy) | resource |
| [aws_iam_role_policy_attachment.api_publish](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
| [aws_iam_role_policy_attachment.api_workload](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
| [aws_iam_role_policy_attachment.reconciler](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
| [aws_iam_role_policy_attachment.runner](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
| [aws_kms_alias.central_alias](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/kms_alias) | resource |
| [aws_kms_key.central](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/kms_key) | resource |
| [aws_oam_sink.central](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/oam_sink) | resource |
| [aws_oam_sink_policy.central](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/oam_sink_policy) | resource |
| [aws_s3_bucket.change_records_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket) | resource |
| [aws_s3_bucket.modules_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket) | resource |
| [aws_s3_bucket.policies_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket) | resource |
| [aws_s3_bucket.providers_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket) | resource |
| [aws_s3_bucket.terraform_state](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket) | resource |
| [aws_s3_bucket_lifecycle_configuration.it_default](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_lifecycle_configuration) | resource |
| [aws_s3_bucket_policy.change_records_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_policy) | resource |
| [aws_s3_bucket_policy.modules_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_policy) | resource |
| [aws_s3_bucket_policy.policies_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_policy) | resource |
| [aws_s3_bucket_policy.providers_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_policy) | resource |
| [aws_s3_bucket_policy.terraform_state](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_policy) | resource |
| [aws_s3_bucket_public_access_block.change_records_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_public_access_block) | resource |
| [aws_s3_bucket_public_access_block.modules_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_public_access_block) | resource |
| [aws_s3_bucket_public_access_block.policies_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_public_access_block) | resource |
| [aws_s3_bucket_public_access_block.providers_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_public_access_block) | resource |
| [aws_s3_bucket_public_access_block.terraform_state](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_public_access_block) | resource |
| [aws_s3_bucket_server_side_encryption_configuration.change_records](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_server_side_encryption_configuration) | resource |
| [aws_s3_bucket_server_side_encryption_configuration.example](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_server_side_encryption_configuration) | resource |
| [aws_s3_bucket_server_side_encryption_configuration.modules](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_server_side_encryption_configuration) | resource |
| [aws_s3_bucket_server_side_encryption_configuration.policies](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_server_side_encryption_configuration) | resource |
| [aws_s3_bucket_server_side_encryption_configuration.providers_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_server_side_encryption_configuration) | resource |
| [aws_s3_bucket_server_side_encryption_configuration.terraform_state](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_server_side_encryption_configuration) | resource |
| [aws_s3_bucket_versioning.change_records_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_versioning) | resource |
| [aws_s3_bucket_versioning.modules_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_versioning) | resource |
| [aws_s3_bucket_versioning.policies_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_versioning) | resource |
| [aws_s3_bucket_versioning.providers_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_versioning) | resource |
| [aws_s3_bucket_versioning.terraform_state](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_versioning) | resource |
| [aws_s3_bucket_versioning.versioning_example](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_versioning) | resource |
| [aws_ssm_parameter.api_origin_verify](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/ssm_parameter) | resource |
| [aws_ssm_parameter.change_records_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/ssm_parameter) | resource |
| [aws_ssm_parameter.dynamodb_events_table_name](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/ssm_parameter) | resource |
| [aws_ssm_parameter.modules_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/ssm_parameter) | resource |
| [aws_ssm_parameter.modules_table_name](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/ssm_parameter) | resource |
| [aws_ssm_parameter.policies_bucket](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/ssm_parameter) | resource |
| [aws_xray_indexing_rule.default](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/xray_indexing_rule) | resource |
| [aws_xray_trace_segment_destination.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/xray_trace_segment_destination) | resource |
| [random_password.api_origin_verify](https://registry.terraform.io/providers/hashicorp/random/latest/docs/resources/password) | resource |
| [terraform_data.access_policy_version](https://registry.terraform.io/providers/hashicorp/terraform/latest/docs/resources/data) | resource |
| [terraform_data.exchange_policy_version](https://registry.terraform.io/providers/hashicorp/terraform/latest/docs/resources/data) | resource |
| [terraform_data.publish_policy_version](https://registry.terraform.io/providers/hashicorp/terraform/latest/docs/resources/data) | resource |
| [aws_caller_identity.current](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/caller_identity) | data source |
| [aws_iam_policy_document.transaction_search_logs](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/iam_policy_document) | data source |
| [aws_iam_session_context.current](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/iam_session_context) | data source |
| [aws_organizations_organization.current_org](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/organizations_organization) | data source |
| [aws_partition.transaction_search](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/partition) | data source |
| [aws_ssm_parameter.api_origin_verify](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/ssm_parameter) | data source |
<!-- END OF PRE-COMMIT-TERRAFORM DOCS HOOK -->
