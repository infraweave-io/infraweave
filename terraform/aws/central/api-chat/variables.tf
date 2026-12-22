variable "region" {
  type = string
}

variable "account_id" {
  type = string
}

variable "environment" {
  type = string
}

variable "is_primary_region" {
  type = bool
}

variable "api_gateway_invoke_url" {
  type        = string
  description = "The InfraWeave API Gateway invoke URL, passed to the Chat Lambda as INFRAWEAVE_API_ENDPOINT"
}

variable "allow_api_gateway_invoke" {
  type        = bool
  description = "Whether to let the API Gateway in api_gateway_execution_arn invoke the Chat Lambda. Separate from that ARN so the count is known at plan time."
  default     = false
}

variable "api_gateway_execution_arn" {
  type        = string
  description = "The API Gateway execution ARN used to allow API Gateway to invoke the Chat Lambda"
  default     = ""
}

variable "chat_image_uri" {
  type        = string
  description = "The URI of the Chat Lambda image in ECR."
}

variable "telemetry_exporter" {
  type        = string
  description = "Telemetry exporter for Rust services. Use \"none\" or \"aws\"."
  default     = "none"
}

variable "telemetry_environment" {
  description = "Value for the deployment.environment resource attribute, e.g. project1-prod. Application Signals builds a service identity from name, type and environment; unset, every account shares the platform default (lambda:default / ecs:default) and its services become indistinguishable in the console and in dashboard series labels."
  type        = string
  default     = ""
}

variable "bedrock_model_id" {
  type        = string
  description = "Bedrock model ID or inference profile ID passed to the Chat Lambda as BEDROCK_MODEL_ID."
  default     = "us.amazon.nova-pro-v1:0"
}
