variable "environment" {
  type        = string
  description = "Environment for InfraWeave, e.g. dev, test, prod"
}

variable "region" {
  type        = string
  description = "AWS region"
}

variable "enable_webhook_processor" {
  description = "Create a webhook processor for the region, should be enabled in all regions if enabled in primary"
  type        = bool
  default     = false
}

variable "enable_webhook_processor_endpoint" {
  description = "Create a public webhook endpoint for the region for GitHub application or Gitlab Webhook integration. Only needed for primary, however, it can be enabled in secondary regions as well if you need redundancy. Messages will be routed to the correct region based on the project_map anyway."
  type        = bool
  default     = false
}

variable "oidc_allowed_github_repos" {
  type        = list(string)
  description = "List of allowed GitHub repositories in format [\"SomeOrg/repo\", \"AnotherOrg/another-repo\"] for access to the platform"
  default     = []
}

variable "all_regions" {
  description = "List of all regions that forms the InfraWeave platform"
  type        = list(string)
}

variable "all_workload_projects" {
  description = "List of workload project names to project id + regions, github_repos should to be set when `enable_webhook_processor` is true"
  type = list(
    object({
      project_id          = string
      name                = string
      description         = string
      regions             = list(string)
      github_repos_deploy = list(string)
      github_repos_oidc   = list(string)
    })
  )
}

variable "create_github_oidc_provider" {
  type    = bool
  default = true
}

variable "terraform_state_additional_role_arns" {
  description = "Additional IAM role ARN patterns to allow access to the Terraform state bucket of its own account id within the same organization"
  type        = list(string)
  default = [
    "arn:aws:iam::*:role/aws-reserved/sso.amazonaws.com/*/AWSReservedSSO_AdministratorAccess_*",
  ]
}

variable "is_primary_region" {
  type        = bool
  default     = false
  description = "Whether this region is the primary region for global resources such as roles and OIDC provider"
}

variable "enable_observability" {
  type        = bool
  default     = true
  description = "Enable CloudWatch cross-account observability with OAM sink and dashboard"
}

variable "telemetry_exporter" {
  type        = string
  default     = "none"
  description = "Telemetry exporter for InfraWeave services that export directly (api-chat). Use \"none\" to disable span export or \"aws\" to export traces directly to AWS X-Ray via OTLP HTTP. api-chat has no collector, so \"otlp-http\" is not valid here; see internal_api_telemetry_exporter for the collector-backed Lambda."

  validation {
    condition     = contains(["none", "xray", "xray-otlp", "aws", "otlp-http", "otlp-grpc"], var.telemetry_exporter)
    error_message = "telemetry_exporter must be one of: none, xray, xray-otlp, aws, otlp-http, otlp-grpc."
  }
}

variable "internal_api_telemetry_exporter" {
  type        = string
  default     = "otlp-http"
  description = "Telemetry exporter for the internal-api (webserver-api) Lambda. Defaults to \"otlp-http\" because the internal-api image bundles an OpenTelemetry collector extension (localhost:4318) that forwards to X-Ray. Use \"aws\" for direct export or \"none\" to disable."

  validation {
    condition     = contains(["none", "xray", "xray-otlp", "aws", "otlp-http", "otlp-grpc"], var.internal_api_telemetry_exporter)
    error_message = "internal_api_telemetry_exporter must be one of: none, xray, xray-otlp, aws, otlp-http, otlp-grpc."
  }
}

variable "internal_api_image_uri" {
  type        = string
  default     = "infraweave/internal-api"
  description = "Container image of the internal-api (webserver-api) Lambda."
}

variable "reconciler_image_uri" {
  type        = string
  description = "Container image of the reconciler Lambda (infraweave/reconciler-aws), built from the same InfraWeave version as this module: the reconciler runs from central only from that code on."
}

variable "driftcheck_schedule_expression" {
  type        = string
  default     = "rate(2 minutes)"
  description = "How often the reconciler starts the drift checks that are due, as an EventBridge schedule expression."
}

variable "reconciler_telemetry_exporter" {
  type        = string
  default     = "otlp-http"
  description = "Telemetry exporter for the reconciler Lambda. Defaults to \"otlp-http\" because the reconciler image bundles an OpenTelemetry collector extension (localhost:4318) that forwards to X-Ray. Use \"aws\" for direct export or \"none\" to disable."

  validation {
    condition     = contains(["none", "xray", "xray-otlp", "aws", "otlp-http", "otlp-grpc"], var.reconciler_telemetry_exporter)
    error_message = "reconciler_telemetry_exporter must be one of: none, xray, xray-otlp, aws, otlp-http, otlp-grpc."
  }
}

variable "workload_account_ids" {
  type        = list(string)
  default     = []
  description = "List of workload account IDs to share the observability sink with. Defaults to extracting from all_workload_projects if not provided."
}

variable "enable_api_gw" {
  description = "Enable the web API Gateway with JWT authentication. Requires auth_config to be set when enabled."
  type        = bool
  default     = true
}

variable "enable_api_write_routes" {
  description = "Expose the web API's write routes: publish (module, stack, provider, policy), deprecate (module, stack) and deployment operations (apply, plan, destroy, reapply). When false API Gateway returns 404 for them; reads, chat, auth/token and provider download are unaffected. Only used when enable_api_gw is true."
  type        = bool
  default     = true
}

variable "api_throttle_rate_limit" {
  description = "Steady-state requests per second for the whole web API stage, shared by all callers. Lower it so the API Lambda cannot use up the account's shared Lambda concurrency. Per-client limits are the WAF's (waf_rate_limit_per_ip, or the frontend-hosting module's)."
  type        = number
  default     = 10000
}

variable "api_throttle_burst_limit" {
  description = "Burst limit for the whole web API stage, shared by all callers."
  type        = number
  default     = 5000
}

variable "api_custom_domain_name" {
  description = "Optional custom domain for the web API. Set it to the frontend's domain (frontend_domain_name, or the domain of a separately deployed frontend-hosting) so the CloudFront /api/* proxy can forward the Host header, which IAM (SigV4) requests through CloudFront need. DNS stays pointed at CloudFront."
  type        = string
  default     = null
}

variable "api_custom_domain_certificate_arn" {
  description = "ACM certificate ARN for api_custom_domain_name, in this region (not us-east-1 unless the API is there). When null, the module creates one; it is validated by the domain's existing ACM DNS validation record (one per domain and account, shared across regions), which must already exist."
  type        = string
  default     = null
}

variable "api_lambda_memory_size" {
  description = "Memory for the web API Lambda in MB. Lambda allocates CPU in proportion (1,769 MB = one vCPU), so this also sets how fast cold starts and new connections are."
  type        = number
  default     = 256
}

variable "api_scope_enforcement" {
  description = "OAuth scope checks on the web API routes. \"bridge\" (the default): the API Lambda checks the scopes of CI tokens minted by the token bridge only; human tokens are not checked. \"all\": API Gateway requires a route scope on every JWT route and the Lambda checks every caller, which rejects any token without a scope claim, Cognito ID tokens included. Switch to \"all\" only once human logins send access tokens with iw/* scopes."
  type        = string
  default     = "bridge"

  validation {
    condition     = contains(["bridge", "all"], var.api_scope_enforcement)
    error_message = "api_scope_enforcement must be \"bridge\" or \"all\"."
  }
}

variable "api_origin_verify" {
  description = <<-EOT
    Require web API requests to come through the frontend CloudFront proxy (and its WAF), proven by a secret header CloudFront adds:
      off     - no secret.
      send    - generate the secret; CloudFront sends it, nothing checks it.
      enforce - the API Lambda also rejects HTTP requests without it.
    Go off -> send -> enforce in separate applies: CloudFront takes minutes to deploy, and enforcing first would reject browser traffic until it has. Pass the api_origin_verify_secret output to a separately deployed frontend-hosting.
  EOT
  type        = string
  default     = "off"

  validation {
    condition     = contains(["off", "send", "enforce"], var.api_origin_verify)
    error_message = "api_origin_verify must be one of off, send, enforce."
  }
}

variable "primary_region" {
  description = "The primary region. Required in the other regions: their web API reads the access table there, and with api_origin_verify enabled the shared origin secret from the primary region's SSM parameter."
  type        = string
  default     = null
}

variable "enable_waf" {
  description = "Attach an AWS WAFv2 web ACL (managed rules + per-IP rate limit) to the web API Gateway. Disabled by default to avoid the ~$5/Web ACL + ~$1/rule monthly cost per region; enable for production."
  type        = bool
  default     = false
}

variable "waf_rate_limit_per_ip" {
  description = "WAF rate-based rule limit: max requests per 5-minute window per source IP before blocking. Only used when enable_waf is true."
  type        = number
  default     = 2000
}

variable "cors_allow_origins" {
  description = "List of allowed origins for the web API CORS configuration. Must be explicit origins (e.g. https://app.example.com); \"*\" is rejected because it is unsafe combined with the Authorization header."
  type        = list(string)
  default     = ["http://localhost:3000"]

  validation {
    condition     = length(var.cors_allow_origins) > 0 && !contains(var.cors_allow_origins, "*")
    error_message = "cors_allow_origins must contain at least one explicit origin and may not include \"*\"."
  }
}

variable "auth_config" {
  description = "Required OIDC authentication configuration for the web API. Works with any JWT-compatible provider (Cognito, Okta, Auth0, etc.)"
  type = object({
    issuer_url   = string           # Full OIDC issuer URL (e.g., https://cognito-idp.us-west-2.amazonaws.com/us-west-2_xxx, https://dev-123.okta.com/oauth2/default)
    client_id    = string           # OIDC client/application ID (audience for JWT validation)
    domain       = optional(string) # Auth domain for frontend login redirects (e.g., myapp.auth.us-west-2.amazoncognito.com, dev-123.okta.com)
    user_pool_id = optional(string) # Cognito User Pool ID — only needed when using Cognito for admin API operations
  })
}

variable "api_project_access" {
  description = "Where the web API gets a human's project access (AUTH_PROJECT_ACCESS). \"claim\" (the default): the custom:allowed_projects claim, any action. \"entitlements\": plain reads still need only the account in that claim; the sensitive reads (graph, logs, changes, cost) and every plan, apply, reapply and destroy also need the route's scope among the caller's scopes in that account, as decided by api_access_rego_policy from the user's permission sets there (USER# items in the access table, written by a sign-in trigger). CI tokens are put to api_access_rego_policy for those requests in both modes (from their project claim, scopes and deploy grants), so CI needs the access table either way (secondary regions: primary_region set)."
  type        = string
  default     = "claim"

  validation {
    condition     = contains(["claim", "entitlements"], var.api_project_access)
    error_message = "api_project_access must be \"claim\" or \"entitlements\"."
  }
}

variable "access_table_admin_principal_arns" {
  description = "IAM role (or user) ARNs that administer the access table: the only principals that can change or delete the table and its resource policy, and write the Rego policy item (AUTHZ#*). Use role ARNs as aws:PrincipalArn sees them, i.e. including any path (SSO roles live under aws-reserved/sso.amazonaws.com/). Null (the default) means the role running Terraform (aws_iam_session_context), which changes with whoever applies, so set it explicitly to the role(s) your pipeline and break-glass procedure use. Removing every principal that can still assume one of these roles leaves the table unmanageable. Only used in the primary region."
  type        = list(string)
  default     = null

  validation {
    condition     = var.access_table_admin_principal_arns == null || length(coalesce(var.access_table_admin_principal_arns, [])) > 0
    error_message = "access_table_admin_principal_arns must not be empty; leave it null to use the role running Terraform."
  }

  validation {
    condition     = alltrue([for arn in coalesce(var.access_table_admin_principal_arns, []) : can(regex("^arn:aws[a-z-]*:iam::[0-9]{12}:(role|user)/.+$", arn))])
    error_message = "access_table_admin_principal_arns must be IAM role or user ARNs (not assumed-role session ARNs)."
  }
}

variable "access_table_trigger_role_arn" {
  description = "Execution role ARN of the pre-token-generation trigger, the only principal allowed to write entitlements (USER#*) to the access table. Null (the default) derives it from the name the pre-token-generation module gives it: arn:aws:iam::<central account>:role/infraweave-<environment>-pre-token-generation-role."
  type        = string
  default     = null
}

variable "enable_access_table_tamper_alerts" {
  description = "Send changes to the access table, its resource policy, the trigger Lambda and the trigger role to the notification topic (EventBridge rules on CloudTrail management events; IAM events are forwarded from us-east-1). Needs CloudTrail management events in the account and a topic policy that lets events.amazonaws.com publish. Only used in the primary region."
  type        = bool
  default     = false
}

variable "publish_auth_rego_policy" {
  description = "Rego policy (package infraweave.publish) the web API asks whether a caller may publish; see internal-api/src/publish_auth/README.md. The default denies every publish."
  type        = string
  default     = <<-EOT
    package infraweave.publish

    default allow := false
  EOT
}

variable "api_access_rego_policy" {
  description = "Rego policy (package infraweave.access) the web API asks what a caller may do in a project; see internal-api/src/access/README.md. Null uses the example policy shipped with this module (access.rego)."
  type        = string
  default     = null
}

variable "m2m_bridge_client_id" {
  description = "App client id of the Cognito CI bridge client (user-pool module output m2m_bridge_client_id). When set, the web API can mint CI tokens, the JWT authorizer accepts them, and POST /api/v1/auth/exchange is created. Empty (the default) disables all of it."
  type        = string
  default     = ""
}

variable "m2m_bridge_client_secret_parameter_name" {
  description = "Name of the SSM SecureString holding the CI bridge client secret (user-pool module output m2m_bridge_client_secret_parameter_name). Required when m2m_bridge_client_id is set. Read by the web API Lambda in its own region."
  type        = string
  default     = ""

  validation {
    condition     = (var.m2m_bridge_client_id == "") == (var.m2m_bridge_client_secret_parameter_name == "")
    error_message = "m2m_bridge_client_id and m2m_bridge_client_secret_parameter_name must be set together."
  }

  validation {
    condition     = var.m2m_bridge_client_secret_parameter_name == "" || startswith(var.m2m_bridge_client_secret_parameter_name, "/")
    error_message = "m2m_bridge_client_secret_parameter_name must be a full parameter path starting with \"/\"."
  }
}

variable "auth_exchange_trusted_issuers" {
  description = "OIDC issuers whose tokens POST /api/v1/auth/exchange accepts, keyed by issuer URL, with the audience the token must carry and the allowed signing algorithms. E.g. { \"https://token.actions.githubusercontent.com\" = { audience = \"infraweave\" } }. Empty (the default) trusts no issuer."
  type = map(object({
    audience   = string
    algorithms = optional(list(string), ["RS256"])
  }))
  default = {}

  validation {
    condition     = alltrue([for issuer in keys(var.auth_exchange_trusted_issuers) : startswith(issuer, "https://")])
    error_message = "auth_exchange_trusted_issuers keys must be https:// issuer URLs."
  }
}

variable "auth_exchange_throttle_burst_limit" {
  description = "Burst limit for the unauthenticated POST /api/v1/auth/exchange route, shared by all callers. Only used when m2m_bridge_client_id is set."
  type        = number
  default     = 20
}

variable "auth_exchange_throttle_rate_limit" {
  description = "Steady-state requests per second for POST /api/v1/auth/exchange, shared by all callers. Only used when m2m_bridge_client_id is set."
  type        = number
  default     = 10
}

variable "api_exchange_rego_policy" {
  description = "Rego policy (package infraweave.exchange) for exchanging CI OIDC tokens; see internal-api/src/token_exchange/README.md. Null leaves token exchange unconfigured, so it is refused."
  type        = string
  default     = null
}

variable "enable_chat" {
  description = "Create the Chat Lambda and its API route. Turn off in regions where chat should not run; the frontend CloudFront can send /api/v1/chat to the primary region instead (frontend-hosting api_chat_origin_url)."
  type        = bool
  default     = true
}

variable "chat_bedrock_model_id" {
  description = "Bedrock model ID or inference profile ID the chat Lambda invokes, set as BEDROCK_MODEL_ID."
  type        = string
  default     = "us.amazon.nova-pro-v1:0"
}

variable "chat_api_endpoint" {
  description = "Fallback API Gateway invoke URL to set as INFRAWEAVE_API_ENDPOINT on the Chat Lambda when enable_api_gw is false."
  type        = string
  default     = ""
}

variable "enable_transaction_search" {
  type        = bool
  default     = false
  description = "Enable X-Ray Transaction Search for this account and region, which is what populates the Traces tab in CloudWatch Application Signals. Spans go to a dedicated aws/spans log group, not the service log groups. Off by default because it is account-wide; set telemetry_exporter to \"xray-otlp\" alongside it, since the OTLP endpoint that feeds Transaction Search requires it."
}

variable "transaction_search_indexing_percentage" {
  type        = number
  default     = 0
  description = "Percentage of spans Transaction Search indexes for attribute search. Indexing is the billed portion; at 0 spans are still stored and viewable, just not searchable by attribute."

  validation {
    condition     = var.transaction_search_indexing_percentage >= 0 && var.transaction_search_indexing_percentage <= 100
    error_message = "transaction_search_indexing_percentage must be between 0 and 100."
  }
}

variable "enable_service_level_objectives" {
  description = "Create CloudWatch Application Signals SLOs for this account's services."
  type        = bool
  default     = false
}

variable "slo_availability_threshold" {
  description = "Percentage of successful invocations a period must reach to count as good."
  type        = number
  default     = 99
}

variable "slo_availability_attainment" {
  description = "Ratio of good periods required over the rolling window. Loose on purpose until there is enough data to derive a real target."
  type        = number
  default     = 99
}

variable "slo_availability_warning" {
  description = "Attainment level at which the SLO is flagged as at risk."
  type        = number
  default     = 99.5
}

variable "slo_latency_threshold_ms" {
  description = "p90 latency in milliseconds a period must stay under to count as good. Observed p90 is ~200ms; cold starts land in p99 and are deliberately excluded."
  type        = number
  default     = 500
}

variable "telemetry_environment" {
  description = "Value for the deployment.environment resource attribute, e.g. project1-prod. Application Signals builds a service identity from name, type and environment; unset, every account shares the platform default (lambda:default / ecs:default) and its services become indistinguishable in the console and in dashboard series labels."
  type        = string
  default     = ""
}

variable "enable_frontend_hosting" {
  description = "Host the InfraWeave frontend SPA on S3 + CloudFront. Serves production at the root and PR previews under /pr-<N>/ prefixes, with a GitHub OIDC deploy role."
  type        = bool
  default     = false
}

variable "frontend_domain_name" {
  description = "Custom domain the frontend is served from, e.g. app.example.com. Required when enable_frontend_hosting is true."
  type        = string
  default     = ""
}

variable "frontend_acm_certificate_arn" {
  description = "ARN of a validated ACM certificate (in us-east-1) for frontend_domain_name. Required when enable_frontend_hosting is true. See frontend-hosting/README.md for the one-time creation step."
  type        = string
  default     = ""
}

variable "frontend_github_repos" {
  description = "GitHub repos (owner/name) allowed to assume the frontend deploy role via OIDC, e.g. [\"infraweave-io/infraweave-frontend\"]."
  type        = list(string)
  default     = []
}

variable "frontend_enable_waf" {
  description = "Attach a CLOUDFRONT-scoped WAF (in us-east-1) that blocks by default and only allows requests from frontend_waf_allowed_ip_cidrs, plus AWS managed protections."
  type        = bool
  default     = false
}

variable "frontend_enable_api_proxy" {
  description = "Proxy /api/* on the frontend distribution to the web API Gateway, so browser API calls are same-origin and pass through the frontend WAF. Requires enable_api_gw in the same region; then set the frontend's API URL to https://frontend_domain_name."
  type        = bool
  default     = false
}

variable "frontend_waf_rate_limit" {
  description = "Maximum /api/* requests per Authorization token in a 5-minute window before the frontend WAF blocks that token's requests."
  type        = number
  default     = 2000
}

variable "frontend_waf_allowed_ip_cidrs" {
  description = "IPv4 CIDRs allowed to reach the frontend when frontend_enable_waf is true, e.g. [\"203.0.113.4/32\"]. Everything else is blocked."
  type        = list(string)
  default     = []
}

variable "frontend_waf_ci_allowed_ip_cidrs" {
  description = "IPv4 CIDRs of CI runners, e.g. the \"actions\" IPv4 ranges from https://api.github.com/meta. Requests from them reach /api/* through the frontend WAF only with an x-infraweave-ci header matching frontend_waf_ci_header_values."
  type        = list(string)
  default     = []
}

variable "frontend_waf_ci_header_values" {
  description = "Accepted x-infraweave-ci header values for requests from frontend_waf_ci_allowed_ip_cidrs. Give CI jobs the value via INFRAWEAVE_CI_HEADER. List two only while rotating."
  type        = list(string)
  default     = []
  sensitive   = true
}

variable "deny_insecure_transport" {
  description = "Deny requests to the central buckets that don't use TLS. Turn off only for an endpoint that serves plain HTTP, such as an emulator."
  type        = bool
  default     = true
}
