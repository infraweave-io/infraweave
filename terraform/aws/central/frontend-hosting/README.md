# frontend-hosting

Hosts the InfraWeave frontend SPA on a private S3 bucket served through CloudFront
(Origin Access Control). Production is served from the bucket root; PR previews are
served from `/pr-<N>/` prefixes in the same bucket. A GitHub OIDC role lets the
frontend repo's CI sync assets and invalidate the distribution without long-lived keys.

The site holds **no secrets** — everything shipped to the browser (API Gateway URL,
Cognito domain + clientId) is public, and auth uses PKCE.

## What this creates

- Private S3 bucket `infraweave-frontend-<account>-<region>-<env>` (public access blocked).
- CloudFront distribution with OAC, HTTPS-only, a custom-domain alias, and a
  CloudFront Function (`cloudfront-router.js`) that rewrites extensionless paths to the
  correct `index.html` (prod root or `/pr-<N>/`).
- IAM deploy role `infraweave-frontend-deploy-<env>` scoped to `s3:PutObject/DeleteObject/GetObject`
  + `s3:ListBucket` on this bucket and `cloudfront:CreateInvalidation` on this distribution.

## One-time prerequisite: ACM certificate (us-east-1)

CloudFront requires the certificate in **us-east-1**. There is no Route53 in this repo,
so create and validate the cert once (any method), then pass its ARN as
`frontend_acm_certificate_arn`:

```bash
aws acm request-certificate --region us-east-1 \
  --domain-name app.example.com \
  --validation-method DNS
# Add the returned CNAME to DNS, wait for status ISSUED, then use the cert ARN.
```

## After apply

1. Point `frontend_domain_name`'s DNS (ALIAS/CNAME) at the `frontend_cloudfront_domain_name` output.
2. Add the `frontend_cognito_callback_url` output to the Cognito app client's allowed
   callback URLs, and add `https://<domain>` to `cors_allow_origins` for the web API.
3. Set the frontend repo's GitHub **Variables** from the root outputs:
   `AWS_ROLE_ARN` (`frontend_deploy_role_arn`), `S3_BUCKET` (`frontend_bucket_name`),
   `CLOUDFRONT_DISTRIBUTION_ID` (`frontend_cloudfront_distribution_id`),
   `PREVIEW_BASE_URL` (`frontend_site_url`).

## Optional: web API behind the same WAF

The web API is an API Gateway HTTP API, which cannot carry a WAF web ACL. Set
`enable_api_proxy = true` and `api_gateway_url` (the `$default` stage invoke URL)
to add an `/api/*` behavior that proxies to it, so the browser's API calls pass
through this distribution's WAF and IP allowlist:

- No caching (TTL 0); `Authorization` and all query strings are forwarded, and
  every viewer header except `Host` (managed `AllViewerExceptHostHeader` policy).
- The AWS Common Rule Set's `*_BODY` rules are switched to count, because API
  request bodies (chat transcripts, claims) exceed its 8 KB limit and contain
  paths and URLs. Header, URI and query-string rules still block.
- Point the frontend's `REACT_APP_API_URL` at `https://<domain_name>` (the
  `api_base_url` output). Calls are then same-origin, so CORS is no longer
  involved for the hosted site.

The `execute-api` URL itself stays reachable: the chat Lambda and SigV4-signed
`AWS_IAM` routes call it directly (a signature covers the `Host` header, so those
calls cannot go through CloudFront). Browser traffic is what this protects.

## Optional: CI runners through the WAF

GitHub-hosted runners have too many, shared egress IPs for `waf_allowed_ip_cidrs`.
Set `waf_ci_allowed_ip_cidrs` (e.g. the IPv4 `actions` ranges from
`https://api.github.com/meta`) and `waf_ci_header_values` (a random secret of
32+ `[A-Za-z0-9_-]` characters). `/api/*` requests from those IPs are then allowed
when they carry `x-infraweave-ci: <secret>`; the CLI sends it when
`INFRAWEAVE_CI_HEADER` is set (e.g. from a GitHub org secret).

This only keeps scanners out. The secret is shared by every CI job and the
GitHub ranges are shared Azure space, so the API's own checks (OIDC exchange,
JWT authorizer, route scopes) are what actually authorize CI. To rotate, list
the new value next to the old one, update the CI secret, then drop the old one.

<!-- BEGIN_TF_DOCS -->

<!-- END_TF_DOCS -->
<!-- BEGINNING OF PRE-COMMIT-TERRAFORM DOCS HOOK -->


## Inputs

| Name | Description | Type | Default | Required |
| ---- | ----------- | ---- | ------- | :------: |
| <a name="input_account_id"></a> [account\_id](#input\_account\_id) | AWS account ID hosting the frontend bucket and distribution | `string` | n/a | yes |
| <a name="input_acm_certificate_arn"></a> [acm\_certificate\_arn](#input\_acm\_certificate\_arn) | ARN of an ACM certificate for domain\_name. Must live in us-east-1 (CloudFront requirement) and be validated. See README for the one-time creation step. | `string` | n/a | yes |
| <a name="input_api_chat_origin_url"></a> [api\_chat\_origin\_url](#input\_api\_chat\_origin\_url) | Optional separate origin for /api/v1/chat, e.g. the primary region's API when api\_gateway\_url routes to the closest of several regions but chat runs in one. Same form as api\_gateway\_url (https://host, no path). When api\_forward\_host\_header is true, this must be the primary region's regional endpoint of the same API custom domain as api\_gateway\_url (the Host header is forwarded to it, and API Gateway needs it to find the custom domain), not a plain invoke URL. | `string` | `null` | no |
| <a name="input_api_forward_host_header"></a> [api\_forward\_host\_header](#input\_api\_forward\_host\_header) | Forward the viewer's Host header to the API origin. Requires api\_gateway\_url to be the regional endpoint of an API Gateway custom domain named domain\_name; lets IAM (SigV4) requests through the proxy pass signature validation. | `bool` | `false` | no |
| <a name="input_api_gateway_url"></a> [api\_gateway\_url](#input\_api\_gateway\_url) | Invoke URL of the web API Gateway $default stage, e.g. https://abc123.execute-api.us-west-2.amazonaws.com/. Required when enable\_api\_proxy is true. | `string` | `null` | no |
| <a name="input_api_origin_verify_secret"></a> [api\_origin\_verify\_secret](#input\_api\_origin\_verify\_secret) | Secret sent to the API origin in the x-origin-verify header, so the API can reject requests that did not come through this distribution. Null sends no header. | `string` | `null` | no |
| <a name="input_create_github_oidc_provider"></a> [create\_github\_oidc\_provider](#input\_create\_github\_oidc\_provider) | Create the GitHub OIDC provider in this module. Set false to reuse an existing token.actions.githubusercontent.com provider in the account (e.g. the one created by the oidc module). | `bool` | `false` | no |
| <a name="input_domain_name"></a> [domain\_name](#input\_domain\_name) | Custom domain the frontend is served from, e.g. app.example.com. Must match the ACM certificate and is used as the CloudFront alias and the Cognito callback origin. | `string` | n/a | yes |
| <a name="input_enable_api_proxy"></a> [enable\_api\_proxy](#input\_enable\_api\_proxy) | Proxy /api/* on this distribution to the web API Gateway at api\_gateway\_url, so browser API calls are same-origin and pass through the same WAF as the frontend. The frontend's API URL must then be https://<domain\_name>. | `bool` | `false` | no |
| <a name="input_enable_s3_force_destroy"></a> [enable\_s3\_force\_destroy](#input\_enable\_s3\_force\_destroy) | Allow Terraform to destroy the bucket even when it still contains objects (previews / assets). | `bool` | `false` | no |
| <a name="input_enable_waf"></a> [enable\_waf](#input\_enable\_waf) | Attach a CLOUDFRONT-scoped WAF that blocks by default and only allows requests from waf\_allowed\_ip\_cidrs (plus AWS managed protections). | `bool` | `false` | no |
| <a name="input_environment"></a> [environment](#input\_environment) | Environment for InfraWeave, e.g. dev, test, prod | `string` | n/a | yes |
| <a name="input_oidc_allowed_github_repos"></a> [oidc\_allowed\_github\_repos](#input\_oidc\_allowed\_github\_repos) | GitHub repos (owner/name) allowed to assume the deploy role via OIDC, e.g. ["infraweave-io/infraweave-frontend"]. | `list(string)` | `[]` | no |
| <a name="input_price_class"></a> [price\_class](#input\_price\_class) | CloudFront price class controlling edge-location coverage. | `string` | `"PriceClass_100"` | no |
| <a name="input_region"></a> [region](#input\_region) | AWS region for the S3 bucket hosting the frontend assets | `string` | n/a | yes |
| <a name="input_waf_allowed_ip_cidrs"></a> [waf\_allowed\_ip\_cidrs](#input\_waf\_allowed\_ip\_cidrs) | IPv4 CIDRs allowed to reach the frontend when enable\_waf is true, e.g. ["203.0.113.4/32", "198.51.100.0/24"]. Everything else is blocked. | `list(string)` | `[]` | no |
| <a name="input_waf_ci_allowed_ip_cidrs"></a> [waf\_ci\_allowed\_ip\_cidrs](#input\_waf\_ci\_allowed\_ip\_cidrs) | IPv4 CIDRs of CI runners, e.g. the "actions" IPv4 ranges from https://api.github.com/meta. Requests from them reach /api/* only with an x-infraweave-ci header matching waf\_ci\_header\_values. Both must be set to enable this; at most 10000 entries. | `list(string)` | `[]` | no |
| <a name="input_waf_ci_header_values"></a> [waf\_ci\_header\_values](#input\_waf\_ci\_header\_values) | Accepted values of the x-infraweave-ci header for requests from waf\_ci\_allowed\_ip\_cidrs. Give CI jobs the value via INFRAWEAVE\_CI\_HEADER. List two only while rotating. | `list(string)` | `[]` | no |
| <a name="input_waf_rate_limit"></a> [waf\_rate\_limit](#input\_waf\_rate\_limit) | Maximum /api/* requests per Authorization token in a 5-minute window before the WAF blocks that token's requests. | `number` | `2000` | no |

## Outputs

| Name | Description |
| ---- | ----------- |
| <a name="output_api_base_url"></a> [api\_base\_url](#output\_api\_base\_url) | Base URL the frontend should use for API calls when enable\_api\_proxy is true (null otherwise) |
| <a name="output_bucket_name"></a> [bucket\_name](#output\_bucket\_name) | Name of the S3 bucket hosting the frontend assets |
| <a name="output_cloudfront_distribution_id"></a> [cloudfront\_distribution\_id](#output\_cloudfront\_distribution\_id) | CloudFront distribution ID (used by CI for cache invalidation) |
| <a name="output_cloudfront_domain_name"></a> [cloudfront\_domain\_name](#output\_cloudfront\_domain\_name) | CloudFront distribution domain (point domain\_name's DNS at this) |
| <a name="output_cognito_callback_url"></a> [cognito\_callback\_url](#output\_cognito\_callback\_url) | Callback URL to register on the Cognito app client for production login |
| <a name="output_deploy_role_arn"></a> [deploy\_role\_arn](#output\_deploy\_role\_arn) | IAM role ARN for the GitHub Actions deploy workflows (AWS\_ROLE\_ARN variable) |
| <a name="output_site_url"></a> [site\_url](#output\_site\_url) | Public URL of the production site |
| <a name="output_waf_web_acl_arn"></a> [waf\_web\_acl\_arn](#output\_waf\_web\_acl\_arn) | ARN of the CLOUDFRONT-scoped WAF web ACL attached to the distribution (null when enable\_waf is false) |

## Providers

| Name | Version |
| ---- | ------- |
| <a name="provider_aws"></a> [aws](#provider\_aws) | ~> 6.0 |

# Examples

Please check out the [how it is used in the bootstrap](https://github.com/infraweave-io/aws-bootstrap/blob/main/central.tf) repository for up-to-date examples if you need a custom solution.

## Resources

| Name | Type |
| ---- | ---- |
| [aws_cloudfront_cache_policy.api](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudfront_cache_policy) | resource |
| [aws_cloudfront_distribution.frontend](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudfront_distribution) | resource |
| [aws_cloudfront_function.router](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudfront_function) | resource |
| [aws_cloudfront_origin_access_control.frontend](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudfront_origin_access_control) | resource |
| [aws_cloudfront_response_headers_policy.frontend](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudfront_response_headers_policy) | resource |
| [aws_iam_openid_connect_provider.github](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_openid_connect_provider) | resource |
| [aws_iam_role.deploy](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role) | resource |
| [aws_iam_role_policy.deploy](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy) | resource |
| [aws_s3_bucket.frontend](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket) | resource |
| [aws_s3_bucket_policy.frontend](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_policy) | resource |
| [aws_s3_bucket_public_access_block.frontend](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/s3_bucket_public_access_block) | resource |
| [aws_wafv2_ip_set.ci_allowlist](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/wafv2_ip_set) | resource |
| [aws_wafv2_ip_set.frontend_allowlist](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/wafv2_ip_set) | resource |
| [aws_wafv2_regex_pattern_set.ci_header](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/wafv2_regex_pattern_set) | resource |
| [aws_wafv2_web_acl.frontend](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/wafv2_web_acl) | resource |
| [aws_iam_openid_connect_provider.github](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/iam_openid_connect_provider) | data source |
<!-- END OF PRE-COMMIT-TERRAFORM DOCS HOOK -->
