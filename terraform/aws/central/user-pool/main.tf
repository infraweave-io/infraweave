# Cognito User Pool
resource "aws_cognito_user_pool" "main" {
  name = "infraweave-webserver-${var.environment}"

  deletion_protection = "ACTIVE"

  # Feature plan. Null leaves it unmanaged (the pool keeps whatever plan it
  # has). Access-token customization and M2M token customization (trigger
  # V2_0/V3_0) need ESSENTIALS or PLUS, which are billed per MAU.
  user_pool_tier = var.user_pool_tier

  # MFA applies to direct Cognito sign-ins. SAML-federated users (Identity
  # Center) authenticate at the IdP, so MFA enforcement happens there.
  mfa_configuration = "ON"

  software_token_mfa_configuration {
    enabled = true
  }

  # With allow_self_signup false, users are provisioned by an admin or arrive
  # via SAML federation, so nobody on the internet can register a native
  # account against the public hosted UI domain.
  admin_create_user_config {
    allow_admin_create_user_only = !var.allow_self_signup
  }

  password_policy {
    minimum_length    = 8
    require_lowercase = true
    require_numbers   = true
    require_symbols   = true
    require_uppercase = true
  }

  schema {
    name                = "email"
    attribute_data_type = "String"
    required            = false
    mutable             = true

    string_attribute_constraints {
      min_length = "0"
      max_length = "2048"
    }
  }

  # Custom attribute holding the set of workload accounts/projects a user may
  # touch. Deliberately NOT part of the SAML attribute_mapping below: Cognito
  # overwrites *mapped* attributes on every federated login but preserves
  # *unmapped* ones, so an admin or a Pre Token Generation trigger can set
  # this via admin_update_user_attributes and have it survive across logins.
  # The IdP never sends this claim.
  schema {
    name                = "allowed_projects"
    attribute_data_type = "String"
    required            = false
    mutable             = true

    string_attribute_constraints {
      min_length = "0"
      max_length = "2048"
    }
  }

  # Pre Token Generation trigger, invoked on every token issuance (hosted-UI
  # sign-in and the refresh-token flow alike). This is the only hook that can
  # influence the token actually being issued: writing the
  # custom:allowed_projects attribute above does NOT affect the in-flight token,
  # because Cognito loads user attributes into the trigger event before the code
  # runs, leaving an attribute-only implementation exactly one login stale.
  #
  # Optional — an empty ARN leaves the pool with no trigger, which is the
  # behaviour every existing caller gets.
  #
  # The Lambda must separately allow cognito-idp.amazonaws.com to invoke it. If
  # both are created in one apply, Terraform attaches the trigger before granting
  # that permission, so sign-ins fail for the moment in between; apply once with
  # this unset and again with it set to avoid the gap entirely.
  dynamic "lambda_config" {
    for_each = var.pre_token_generation_lambda_arn == "" ? [] : [1]

    content {
      pre_token_generation_config {
        lambda_arn = var.pre_token_generation_lambda_arn

        # V1_0 customizes the ID token and works on the base (Lite) feature
        # plan. V2_0 adds access-token customization and V3_0 also fires for
        # machine-to-machine (client credentials) requests, which the CI bridge
        # client below needs; both require user_pool_tier ESSENTIALS or PLUS.
        # The handler emits the response shape matching event.version, so deploy
        # it before switching: switching first drops its claims from every
        # token until the handler catches up.
        lambda_version = var.pre_token_generation_lambda_version
      }
    }
  }

  tags = {
    Environment = var.environment
  }

  region = var.region

  lifecycle {
    ignore_changes = [schema]
  }

}


# Cognito User Pool Domain
# Suffix is a deterministic hash of the account ID — keeps the prefix globally
# unique within the region without exposing the AWS account number publicly.
resource "aws_cognito_user_pool_domain" "main" {
  domain       = "infraweave-webserver-${var.environment}-${substr(sha256(var.account_id), 0, 12)}"
  user_pool_id = aws_cognito_user_pool.main.id

  region = var.region
}


# SAML Identity Provider for Cognito (for example IAM Identity Center, Okta or
# Entra ID).
#
# The SAML application is managed manually in the IdP console —
# create the app there, set its ACS URL and Audience to the saml_acs_url /
# saml_entity_id outputs, then feed the app's metadata URL back in via
# var.saml_metadata_url.
#
# Only email/username are mapped: Cognito overwrites mapped attributes on every
# federated login, so custom:allowed_projects is deliberately left unmapped and
# owned by whoever sets it (an admin or a Pre Token Generation trigger).
resource "aws_cognito_identity_provider" "saml" {
  count = local.saml_active ? 1 : 0

  user_pool_id  = aws_cognito_user_pool.main.id
  provider_name = var.saml_provider_name
  provider_type = "SAML"

  provider_details = {
    MetadataURL = local.saml_metadata_url
  }

  # Maps the standard SAML emailaddress assertion claim into Cognito. Configure
  # the IdP app to release email in this claim.
  attribute_mapping = {
    email    = "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/emailaddress"
    username = "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/emailaddress"
  }


  region = var.region

  lifecycle {
    ignore_changes = [
      provider_details["ActiveEncryptionCertificate"],
      provider_details["SLORedirectBindingURI"],
      provider_details["SSORedirectBindingURI"],
    ]
  }
}

# The provider was called identity_center before it took any SAML IdP.
moved {
  from = aws_cognito_identity_provider.identity_center
  to   = aws_cognito_identity_provider.saml
}

locals {
  # identity_center_* are the deprecated names of saml_enabled and
  # saml_metadata_url.
  saml_metadata_url = coalesce(var.saml_metadata_url, var.identity_center_metadata_url, "-")
  saml_active       = (var.saml_enabled || var.identity_center_enabled) && local.saml_metadata_url != "-"

  # Refresh token lifetime of the web client: the longest a sign-in session can
  # be renewed without signing in again. The client and the
  # refresh_token_validity_seconds output both derive from this one value.
  refresh_token_validity_days = var.refresh_token_validity_days
}

# Cognito User Pool Client
resource "aws_cognito_user_pool_client" "main" {
  name         = "infraweave-webserver-client-${var.environment}"
  user_pool_id = aws_cognito_user_pool.main.id

  generate_secret = false

  allowed_oauth_flows_user_pool_client = true
  allowed_oauth_flows                  = ["code"]
  # With enable_human_api_scopes, users may also request the iw/*
  # scopes, so their access tokens can carry them. Allowing a scope changes
  # nothing until clients request it (portal and CLI choose their own scopes).
  allowed_oauth_scopes = concat(
    ["email", "openid", "profile"],
    var.enable_human_api_scopes ? local.scope_identifiers : [],
  )
  callback_urls = var.cognito_callback_urls
  logout_urls   = var.cognito_logout_urls

  read_attributes  = ["email", "custom:allowed_projects"]
  write_attributes = ["email"]

  # With saml_only, this client trusts ONLY the SAML provider once it exists:
  # "COGNITO" is left out so the hosted UI redirects straight to the IdP, with
  # no username/password form, and authentication is entirely delegated to the
  # IdP. "COGNITO" stays as the bootstrap fallback before the SAML provider
  # exists.
  supported_identity_providers = local.saml_active ? concat(var.saml_only ? [] : ["COGNITO"], [aws_cognito_identity_provider.saml[0].provider_name]) : ["COGNITO"]

  explicit_auth_flows = [
    "ALLOW_REFRESH_TOKEN_AUTH",
  ]
  prevent_user_existence_errors = "ENABLED"

  # Token lifetimes. Access/ID tokens are short-lived; the refresh token bounds
  # how long a session can be silently renewed before re-authentication (with
  # MFA) is required. A day or less suits an infrastructure-mutation API better
  # than the Cognito default of 30 days. The refresh token lifetime comes from
  # local.refresh_token_validity_days, which also feeds the
  # refresh_token_validity_seconds output, for anything that has to outlive a
  # session, so the two cannot drift.
  access_token_validity  = 60 # minutes
  id_token_validity      = 60 # minutes
  refresh_token_validity = local.refresh_token_validity_days

  token_validity_units {
    access_token  = "minutes"
    id_token      = "minutes"
    refresh_token = "days"
  }

  region = var.region

  depends_on = [aws_cognito_identity_provider.saml]

  lifecycle {
    # Clients send the access token once it carries iw/* scopes, and Cognito
    # leaves custom attributes out of access tokens: without a trigger that
    # copies custom:allowed_projects into it, every project check fails.
    precondition {
      condition     = !var.enable_human_api_scopes || (var.pre_token_generation_lambda_arn != "" && contains(["V2_0", "V3_0"], var.pre_token_generation_lambda_version))
      error_message = "enable_human_api_scopes needs pre_token_generation_lambda_arn with pre_token_generation_lambda_version V2_0 or V3_0, so access tokens carry custom:allowed_projects."
    }
  }
}


# ── CI workload login (M2M bridge, opt-in) ───────────────────────────────────
# A CI job exchanges its own OIDC token at the web API (POST
# /api/v1/auth/exchange). The API verifies it, decides what the job may do, and
# requests a client-credentials token from this pool with the bridge client
# below, passing the decision as client metadata; the pre token generation
# trigger (V3_0) copies it into the access token. Nothing here is created when
# enable_m2m_bridge is false, except the resource server, which human logins
# also use with enable_human_api_scopes.

locals {
  # The API checks these per route (internal-api route_scopes.rs; API Gateway
  # authorization_scopes once enforced). A scope must exist here before the
  # exchange policy grants it: Cognito rejects a token request naming an
  # unknown scope with invalid_scope, failing every CI login, so add here and
  # apply first, then change the policy.
  #
  # One scope per kind of request. A token's scopes are the upper bound chosen
  # at login (or by the exchange policy for CI); the API's access policy can
  # then narrow, per account, which of the project scopes (read, graph, logs,
  # changes, cost, plan, apply, reapply, destroy) the caller may actually use.
  m2m_scopes = {
    "read"             = "Read the catalog, deployments, events and anything else not covered by graph, logs, changes or cost"
    "graph"            = "Read deployment and change record dependency graphs"
    "logs"             = "Read job logs"
    "changes"          = "Read change records, plans and mutations"
    "cost"             = "Read deployment and resource costs"
    "plan"             = "Run plans (POST /api/v1/plan) without changing infrastructure"
    "apply"            = "Apply deployments (POST /api/v1/apply), creating or changing infrastructure"
    "reapply"          = "Apply existing deployments again with their stored configuration (POST /api/v1/reapply)"
    "destroy"          = "Destroy deployments and their infrastructure (POST /api/v1/destroy)"
    "module:publish"   = "Publish modules"
    "module:promote"   = "Promote modules to another track"
    "module:deprecate" = "Deprecate module versions"
    "stack:publish"    = "Publish stacks"
    "stack:promote"    = "Promote stacks to another track"
    "stack:deprecate"  = "Deprecate stack versions"
    "provider:publish" = "Publish providers"
    "policy:publish"   = "Publish policies"
  }

  # Full identifiers (iw/read, ...) for the app clients, built
  # from m2m_scopes so they are known at plan time. The resource server's
  # scope_identifiers is planned as unchanged when scopes change, so clients
  # reading it kept the old names for one apply and Cognito rejected every
  # token request naming the new ones. Referencing the resource server keeps
  # the clients updated after it.
  scope_identifiers = [
    for name in keys(local.m2m_scopes) :
    "${try(aws_cognito_resource_server.infraweave[0].identifier, "iw")}/${name}"
  ]
}

resource "aws_cognito_resource_server" "infraweave" {
  count = var.enable_m2m_bridge || var.enable_human_api_scopes ? 1 : 0

  # The API, CLI and portal expect scopes named iw/<scope> (http_client
  # IW_SCOPE_PREFIX, internal-api route_scopes.rs).
  identifier   = "iw"
  name         = "InfraWeave API"
  user_pool_id = aws_cognito_user_pool.main.id

  dynamic "scope" {
    for_each = local.m2m_scopes

    content {
      scope_name        = scope.key
      scope_description = scope.value
    }
  }

  region = var.region

  # A new identifier replaces the resource server. Create the new one first so
  # the app clients move to its scopes before the old one is deleted.
  lifecycle {
    create_before_destroy = true
  }
}

# Confidential client used only by the web API to mint CI tokens. The trigger
# copies bridge claims only for this client id, so its secret is what stands
# between a caller and arbitrary claims: it lives in SSM and is read by the API
# Lambda alone.
resource "aws_cognito_user_pool_client" "m2m_bridge" {
  count = var.enable_m2m_bridge ? 1 : 0

  name         = "infraweave-ci-bridge-${var.environment}"
  user_pool_id = aws_cognito_user_pool.main.id

  generate_secret = true

  allowed_oauth_flows_user_pool_client = true
  allowed_oauth_flows                  = ["client_credentials"]
  allowed_oauth_scopes                 = local.scope_identifiers

  # Client credentials issues no refresh token; listing only the refresh flow
  # keeps Cognito from defaulting to the SRP and custom auth flows.
  explicit_auth_flows = [
    "ALLOW_REFRESH_TOKEN_AUTH",
  ]
  prevent_user_existence_errors = "ENABLED"

  # Same lifetime as user access tokens. Each token request is billed as an M2M
  # request, so CI jobs should reuse a token for its lifetime.
  access_token_validity = 60 # minutes

  token_validity_units {
    access_token = "minutes"
  }

  region = var.region
}

resource "aws_ssm_parameter" "m2m_bridge_client_secret" {
  count = var.enable_m2m_bridge ? 1 : 0

  name        = "/infraweave/${var.environment}/m2m_bridge_client_secret"
  description = "Client secret of the InfraWeave CI bridge Cognito app client"
  type        = "SecureString"
  value       = aws_cognito_user_pool_client.m2m_bridge[0].client_secret

  region = var.region
}
