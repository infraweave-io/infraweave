variable "environment" {
  description = "Environment name. Names the function, its roles and its log group."
  type        = string
}

variable "region" {
  description = "AWS Region to create the Lambda in. Must be the same region as the user pool: a Cognito trigger has to live in the same account and region as the pool it is attached to."
  type        = string
}

variable "user_pool_arn" {
  description = "ARN of the Cognito user pool the trigger is attached to. Scopes the Cognito invoke permission. Pass the user-pool module's user_pool_arn output."
  type        = string
}

variable "claim_name" {
  description = "Project claim the bridge may set on CI tokens: the claim the web API reads a caller's projects (AWS account ids) from."
  type        = string
  default     = "custom:allowed_projects"
}

variable "m2m_bridge_client_id" {
  description = "App client id of the token bridge's confidential M2M client. Only client-credentials token requests from this client get custom claims, copied from the bridge's aws_client_metadata (a fixed set of keys, see M2M_CLAIM_KEYS in handler.py). Empty disables the M2M path. Requires the pool's pre token generation lambda_version to be V3_0, which needs the Essentials or Plus feature plan."
  type        = string
  default     = ""
}
