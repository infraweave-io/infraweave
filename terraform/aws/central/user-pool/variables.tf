variable "environment" {
  type        = string
  description = "Environment name"
}

variable "region" {
  type        = string
  description = "AWS Region"
}

variable "account_id" {
  type        = string
  description = "AWS Account ID"
}

variable "saml_enabled" {
  description = "Enable SAML federation to an external IdP (IAM Identity Center, Okta, Entra ID, ...)."
  type        = bool
  default     = false
}

variable "saml_metadata_url" {
  description = "SAML 2.0 metadata URL of the IdP's application."
  type        = string
  default     = ""
}

variable "saml_provider_name" {
  description = "Name of the Cognito SAML identity provider. Surfaces in the hosted-UI IdP button and in the idp_identifier, and federated usernames start with it (\"<name>_<subject>\"). Changing it replaces the provider."
  type        = string
  default     = "IdentityCenter"
}

variable "saml_only" {
  description = "When the SAML provider exists, let the app client sign in through it only: the hosted UI redirects straight to the IdP with no password form. False keeps Cognito username/password sign-in next to it."
  type        = bool
  default     = false
}

variable "identity_center_enabled" {
  description = "Deprecated: use saml_enabled."
  type        = bool
  default     = false
}

variable "identity_center_metadata_url" {
  description = "Deprecated: use saml_metadata_url."
  type        = string
  default     = ""
}

variable "allow_self_signup" {
  description = "Let anyone register a Cognito account through the hosted UI. False leaves user creation to admins and SAML federation."
  type        = bool
  default     = true
}

variable "refresh_token_validity_days" {
  description = "Refresh token lifetime of the web client in days: the longest a sign-in session can be renewed without signing in again."
  type        = number
  default     = 30
}

variable "pre_token_generation_lambda_arn" {
  description = "ARN of a Pre Token Generation Lambda to invoke on every token issuance. For example the pre-token-generation module, which adds the CI bridge's claims to its client-credentials tokens and the user's projects to user access tokens; pass an ARN built from its function name (see its README). Empty (the default) leaves the pool with no trigger."
  type        = string
  default     = ""
}

variable "cognito_callback_urls" {
  description = "List of allowed callback URLs for Cognito"
  type        = list(string)
  default     = ["https://localhost:3000/callback"]
}

variable "cognito_logout_urls" {
  description = "List of allowed logout URLs for Cognito"
  type        = list(string)
  default     = ["https://localhost:3000/logout"]
}

variable "user_pool_tier" {
  description = "Feature plan of the user pool: LITE, ESSENTIALS or PLUS. Null (the default) leaves it unmanaged. Pre token generation lambda_version V2_0/V3_0, and so the M2M bridge, need ESSENTIALS or PLUS."
  type        = string
  default     = null

  validation {
    condition     = var.user_pool_tier == null || contains(["LITE", "ESSENTIALS", "PLUS"], coalesce(var.user_pool_tier, "LITE"))
    error_message = "user_pool_tier must be null or one of LITE, ESSENTIALS, PLUS."
  }
}

variable "pre_token_generation_lambda_version" {
  description = "Event version the Pre Token Generation trigger is invoked with. V1_0 customizes the ID token only; V2_0 adds access tokens and V3_0 adds machine-to-machine (client credentials) tokens, which the M2M bridge needs. V2_0/V3_0 require user_pool_tier ESSENTIALS or PLUS. Deploy a handler that understands the version before switching. Only used when pre_token_generation_lambda_arn is set."
  type        = string
  default     = "V1_0"

  validation {
    condition     = contains(["V1_0", "V2_0", "V3_0"], var.pre_token_generation_lambda_version)
    error_message = "pre_token_generation_lambda_version must be one of V1_0, V2_0, V3_0."
  }
}

variable "enable_m2m_bridge" {
  description = "Create the CI workload login bridge: an \"iw\" resource server (scopes read, graph, logs, changes, cost, plan, apply, reapply, destroy, module:publish, module:promote, module:deprecate, stack:publish, stack:promote, stack:deprecate, provider:publish, policy:publish), a confidential client-credentials app client and an SSM SecureString holding its secret. Pass the m2m_bridge_* outputs to the central module and m2m_bridge_client_id to the pre-token-generation module. Needs pre_token_generation_lambda_version V3_0 for the bridge's claims to reach the token."
  type        = bool
  default     = false
}

variable "enable_human_api_scopes" {
  description = "Let the web client (aws_cognito_user_pool_client.main) request the \"iw\" resource server scopes (read, graph, logs, changes, cost, plan, apply, reapply, destroy, module:publish, module:promote, module:deprecate, stack:publish, stack:promote, stack:deprecate, provider:publish, policy:publish), so human access tokens can carry them. Creates the resource server if enable_m2m_bridge has not. The portal and CLI request iw/* scopes at login, and requesting a scope the client does not allow fails the login, so apply this first. Clients then send the access token, which Cognito issues without custom attributes, so this needs a V2_0 or V3_0 trigger that puts custom:allowed_projects into it (for example the pre-token-generation module)."
  type        = bool
  default     = false
}
