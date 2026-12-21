locals {
  chat_function_name = "infraweave-chat-${var.environment}"
}

data "aws_iam_policy_document" "assume_role" {
  statement {
    effect = "Allow"

    principals {
      type        = "Service"
      identifiers = ["lambda.amazonaws.com"]
    }

    actions = ["sts:AssumeRole"]
  }
}

resource "aws_lambda_function" "chat" {
  function_name = local.chat_function_name
  package_type  = "Image"
  image_uri     = var.chat_image_uri
  architectures = ["arm64"]

  tracing_config {
    mode = "Active"
  }

  memory_size = 512
  timeout     = 300 # Allow time for streaming Bedrock responses

  role = "arn:aws:iam::${var.account_id}:role/infraweave_chat_role-${var.environment}"

  environment {
    variables = {
      REGION                           = var.region
      ENVIRONMENT                      = var.environment
      INFRAWEAVE_API_ENDPOINT          = var.api_gateway_invoke_url
      BEDROCK_MODEL_ID                 = "us.amazon.nova-pro-v1:0"
      AWS_LWA_INVOKE_MODE              = "buffered"
      AWS_LWA_REMOVE_BASE_PATH         = "/api/v1"
      AWS_LWA_READINESS_CHECK_PROTOCOL = "tcp"
      INFRAWEAVE_CHAT_DEBUG_EVENT      = "1"
      TELEMETRY_EXPORTER               = var.telemetry_exporter
      TELEMETRY_AWS_REGION             = var.region
      TELEMETRY_ENVIRONMENT            = var.telemetry_environment
    }
  }

  region = var.region
}

data "aws_iam_policy_document" "chat_policy_document" {
  statement {
    sid = "BedrockInvoke"
    actions = [
      "bedrock:InvokeModel",
      "bedrock:InvokeModelWithResponseStream",
    ]
    resources = [
      "arn:aws:bedrock:*::foundation-model/*",
      "arn:aws:bedrock:*:${var.account_id}:inference-profile/*",
    ]
  }

  statement {
    sid = "CloudWatchLogs"
    actions = [
      "logs:CreateLogGroup",
      "logs:CreateLogStream",
      "logs:PutLogEvents",
    ]
    resources = [
      "arn:aws:logs:${var.region}:${var.account_id}:*",
    ]
  }
}

resource "aws_iam_role" "iam_for_chat" {
  count = var.is_primary_region ? 1 : 0

  name               = "infraweave_chat_role-${var.environment}"
  assume_role_policy = data.aws_iam_policy_document.assume_role.json
}

resource "aws_iam_policy" "chat_policy" {
  count = var.is_primary_region ? 1 : 0

  name        = "infraweave_chat_access_policy-${var.environment}"
  description = "IAM policy for the Infraweave Chat Lambda to invoke Bedrock and write logs"
  policy      = data.aws_iam_policy_document.chat_policy_document.json
}

resource "aws_iam_role_policy_attachment" "chat_policy_attachment" {
  count = var.is_primary_region ? 1 : 0

  role       = aws_iam_role.iam_for_chat[0].name
  policy_arn = aws_iam_policy.chat_policy[0].arn
}

resource "aws_iam_role_policy_attachment" "chat_xray_policy" {
  count = var.is_primary_region ? 1 : 0

  role       = aws_iam_role.iam_for_chat[0].name
  policy_arn = "arn:aws:iam::aws:policy/AWSXRayDaemonWriteAccess"
}

resource "aws_lambda_permission" "api_gateway_chat" {
  count = var.api_gateway_execution_arn != "" ? 1 : 0

  statement_id  = "AllowAPIGatewayInvokeChat"
  action        = "lambda:InvokeFunction"
  function_name = aws_lambda_function.chat.function_name
  principal     = "apigateway.amazonaws.com"
  source_arn    = "${var.api_gateway_execution_arn}/*/*"

  region = var.region
}
