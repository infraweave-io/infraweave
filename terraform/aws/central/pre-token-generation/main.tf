# Cognito Pre Token Generation trigger for the CI token bridge: copies the
# claims the web API's token exchange decided into client-credentials access
# tokens of the bridge client, and the user's stored project attribute into
# user access tokens (V2/V3).
#
# Source and rationale: handler.py, README.md.
#
# Attach it through the user-pool module's pre_token_generation_lambda_arn —
# the aws_cognito_user_pool resource lives there, and lambda_config can only be
# set on it. Pass an ARN built from the function's fixed name (local.name), not
# this module's lambda_arn output: this module reads the bridge client's id,
# which needs the pool, so the output would close a dependency cycle.
#
# ORDERING: with the built ARN the pool does not wait for this function. Leave
# the user-pool module's pre_token_generation_lambda_arn unset for the first
# apply and set it for a second, so the pool is never pointed at a function or
# invoke permission that does not exist yet.

locals {
  name = "infraweave-${var.environment}-pre-token-generation"
}

data "archive_file" "pre_token_generation" {
  type = "zip"
  # Pure Python, standard library only: nothing to build and no caller needs an
  # extra CI step.
  source_file = "${path.module}/handler.py"
  output_path = "${path.module}/pre_token_generation.zip"
}

resource "aws_iam_role" "pre_token_generation" {
  name = "${local.name}-role"

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect    = "Allow"
      Action    = "sts:AssumeRole"
      Principal = { Service = "lambda.amazonaws.com" }
    }]
  })
}

resource "aws_iam_role_policy_attachment" "pre_token_generation_logs" {
  role       = aws_iam_role.pre_token_generation.name
  policy_arn = "arn:aws:iam::aws:policy/service-role/AWSLambdaBasicExecutionRole"
}

resource "aws_lambda_function" "pre_token_generation" {
  function_name = local.name
  role          = aws_iam_role.pre_token_generation.arn
  handler       = "handler.lambda_handler"
  runtime       = "python3.12"
  architectures = ["arm64"]

  # Without this Lambda creates the log group itself on first invocation, with no
  # retention, and the aws_cloudwatch_log_group below then conflicts with it.
  depends_on = [aws_cloudwatch_log_group.pre_token_generation]

  filename         = data.archive_file.pre_token_generation.output_path
  source_code_hash = data.archive_file.pre_token_generation.output_base64sha256

  # Cognito caps trigger execution at ~5s.
  timeout     = 5
  memory_size = 256

  environment {
    variables = {
      CLAIM_NAME           = var.claim_name
      M2M_BRIDGE_CLIENT_ID = var.m2m_bridge_client_id
    }
  }

  region = var.region
}

resource "aws_cloudwatch_log_group" "pre_token_generation" {
  name              = "/aws/lambda/${local.name}"
  retention_in_days = 30

  region = var.region
}

resource "aws_lambda_permission" "pre_token_generation" {
  statement_id  = "AllowCognitoInvoke"
  action        = "lambda:InvokeFunction"
  function_name = aws_lambda_function.pre_token_generation.function_name
  principal     = "cognito-idp.amazonaws.com"
  source_arn    = var.user_pool_arn

  region = var.region
}
