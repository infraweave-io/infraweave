output "user_pool_id" {
  value = aws_cognito_user_pool.main.id
}

output "user_pool_client_id" {
  value = aws_cognito_user_pool_client.main.id
}

output "user_pool_arn" {
  value = aws_cognito_user_pool.main.arn
}

output "user_pool_endpoint" {
  value = aws_cognito_user_pool.main.endpoint
}

output "issuer_url" {
  description = "OIDC issuer URL used for JWT validation"
  value       = "https://${aws_cognito_user_pool.main.endpoint}"
}

output "user_pool_domain" {
  value = "${aws_cognito_user_pool_domain.main.domain}.auth.${var.region}.amazoncognito.com"
}

# The two values needed to configure the SAML application in the external IdP.
# Paste these into the IdP app so it knows where to post the
# assertion (ACS URL) and who the assertion is for (Audience / Entity ID).
output "saml_acs_url" {
  description = "SAML Assertion Consumer Service (ACS) URL — set as the app's ACS / Single sign-on URL in the IdP"
  value       = "https://${aws_cognito_user_pool_domain.main.domain}.auth.${var.region}.amazoncognito.com/saml2/idpresponse"
}

output "saml_entity_id" {
  description = "SAML Audience / SP Entity ID — set as the app's Audience URI in the IdP"
  value       = "urn:amazon:cognito:sp:${aws_cognito_user_pool.main.id}"
}

# CI workload login bridge. Empty strings / empty list when enable_m2m_bridge is
# false, so they can be passed on unconditionally.
output "m2m_bridge_client_id" {
  description = "App client id of the CI bridge client. Pass to the central module's m2m_bridge_client_id and the pre-token-generation module's m2m_bridge_client_id. Empty when enable_m2m_bridge is false."
  value       = try(aws_cognito_user_pool_client.m2m_bridge[0].id, "")
}

output "m2m_bridge_client_secret_parameter_name" {
  description = "Name of the SSM SecureString holding the CI bridge client secret. Pass to the central module's m2m_bridge_client_secret_parameter_name. Empty when enable_m2m_bridge is false."
  value       = try(aws_ssm_parameter.m2m_bridge_client_secret[0].name, "")
}

output "m2m_bridge_client_secret_parameter_arn" {
  description = "ARN of the SSM SecureString holding the CI bridge client secret. Null when enable_m2m_bridge is false."
  value       = try(aws_ssm_parameter.m2m_bridge_client_secret[0].arn, null)
}

output "m2m_scopes" {
  description = "Full scope identifiers of the iw resource server (e.g. iw/read). Empty when neither enable_m2m_bridge nor enable_human_api_scopes is set."
  value       = length(aws_cognito_resource_server.infraweave) > 0 ? local.scope_identifiers : []
}

output "refresh_token_validity_seconds" {
  description = "Refresh token lifetime of the web client (aws_cognito_user_pool_client.main) in seconds: the longest a sign-in session lasts without signing in again. For anything that has to outlive a session, such as per-user state a sign-in trigger stores."
  value       = local.refresh_token_validity_days * 86400
}
