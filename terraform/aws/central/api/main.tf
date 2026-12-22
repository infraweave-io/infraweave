locals {
  function_name               = "infraweave-api-${var.environment}"
  webserver_api_function_name = "infraweave-central-api-${var.environment}"

  # CI workload login (POST /api/v1/auth/exchange). Opt-in: with the defaults
  # nothing below is added to the web API Lambda or its role. Its Rego policy
  # is the "exchange" item in the access table.
  auth_exchange_environment = merge(
    var.m2m_bridge_client_id == "" ? {} : {
      M2M_CLIENT_ID               = var.m2m_bridge_client_id
      M2M_CLIENT_SECRET_PARAMETER = var.m2m_bridge_client_secret_parameter_name
    },
    length(var.auth_exchange_trusted_issuers) == 0 ? {} : {
      AUTH_EXCHANGE_TRUSTED_ISSUERS = jsonencode(var.auth_exchange_trusted_issuers)
    },
  )

  # Parameter paths start with "/", hence no separator after "parameter".
  auth_exchange_ssm_parameter_arns = var.m2m_bridge_client_secret_parameter_name == "" ? [] : ["arn:aws:ssm:*:${var.account_id}:parameter${var.m2m_bridge_client_secret_parameter_name}"]
}

resource "aws_lambda_function" "api" {
  function_name = local.function_name
  runtime       = "python3.12"
  handler       = "lambda.handler"

  tracing_config {
    mode = "Active"
  }

  timeout = 35 # Uploads for providers can take a while

  filename = data.archive_file.lambda.output_path
  role     = "arn:aws:iam::${var.account_id}:role/infraweave_api_role-${var.environment}"

  source_code_hash = data.archive_file.lambda.output_base64sha256

  environment {
    variables = {
      DYNAMODB_EVENTS_TABLE_NAME         = var.events_table_name
      DYNAMODB_MODULES_TABLE_NAME        = var.modules_table_name
      DYNAMODB_DEPLOYMENTS_TABLE_NAME    = var.deployments_table_name
      DYNAMODB_POLICIES_TABLE_NAME       = var.policies_table_name
      DYNAMODB_CHANGE_RECORDS_TABLE_NAME = var.change_records_table_name
      DYNAMODB_CONFIG_TABLE_NAME         = var.config_table_name
      MODULE_S3_BUCKET                   = var.modules_s3_bucket
      POLICY_S3_BUCKET                   = var.policies_s3_bucket
      CHANGE_RECORD_S3_BUCKET            = var.change_records_s3_bucket
      PROVIDERS_S3_BUCKET                = var.providers_s3_bucket
      REGION                             = var.region
      ENVIRONMENT                        = var.environment
      CENTRAL_ACCOUNT_ID                 = var.central_account_id
      CURRENT_ACCOUNT_ID                 = var.account_id
      NOTIFICATION_TOPIC_ARN             = var.notification_topic_arn
    }
  }

  region = var.region
}

resource "aws_lambda_function" "webserver-api" {
  function_name = local.webserver_api_function_name
  package_type  = "Image"
  image_uri     = "infraweave/internal-api" # TODO: use ECR image
  architectures = ["arm64"]

  tracing_config {
    mode = "Active"
  }

  # CPU scales with memory (about 7 % of a vCPU at 128 MB), and cold starts and
  # first connections are CPU-bound.
  memory_size = var.webserver_memory_size

  timeout = 35

  role = "arn:aws:iam::${var.account_id}:role/infraweave_api_role-${var.environment}"

  environment {
    variables = merge({
      DYNAMODB_EVENTS_TABLE_NAME          = var.events_table_name
      DYNAMODB_MODULES_TABLE_NAME         = var.modules_table_name
      DYNAMODB_DEPLOYMENTS_TABLE_NAME     = var.deployments_table_name
      DYNAMODB_POLICIES_TABLE_NAME        = var.policies_table_name
      DYNAMODB_CHANGE_RECORDS_TABLE_NAME  = var.change_records_table_name
      DYNAMODB_CONFIG_TABLE_NAME          = var.config_table_name
      MODULE_S3_BUCKET                    = var.modules_s3_bucket
      POLICY_S3_BUCKET                    = var.policies_s3_bucket
      CHANGE_RECORD_S3_BUCKET             = var.change_records_s3_bucket
      PROVIDERS_S3_BUCKET                 = var.providers_s3_bucket
      REGION                              = var.region
      ENVIRONMENT                         = var.environment
      CENTRAL_ACCOUNT_ID                  = var.central_account_id
      CURRENT_ACCOUNT_ID                  = var.account_id
      INFRAWEAVE_WORKLOAD_ACCESS_ROLE_ARN = var.workload_role_arn
      INFRAWEAVE_PUBLISH_ACCESS_ROLE_ARN  = var.publish_role_arn
      NOTIFICATION_TOPIC_ARN              = var.notification_topic_arn
      AWS_XRAY_CONTEXT_MISSING            = "LOG_ERROR"
      RUST_LOG                            = "info"
      AUTH_ACCESS_TABLE_NAME              = var.access_table_name
      AUTH_ACCESS_TABLE_REGION            = var.access_table_region
      # Which callers the per-route OAuth scope check applies to: "bridge" (CI
      # tokens from the token bridge only) or "all" (every JWT caller).
      AUTH_SCOPE_ENFORCEMENT = var.scope_enforcement
      # Where a human's project access comes from: "claim" or "entitlements".
      AUTH_PROJECT_ACCESS = var.project_access

      LOG_FORMAT            = "plain"
      ECS_CLUSTER           = "terraform-ecs-cluster-${var.environment}"
      OIDC_CLIENT_ID        = var.cognito_client_id
      OIDC_ISSUER_URL       = var.cognito_domain
      TELEMETRY_EXPORTER    = var.telemetry_exporter
      TELEMETRY_AWS_REGION  = var.region
      TELEMETRY_ENVIRONMENT = var.telemetry_environment
      # When set, reject HTTP requests that did not come through the frontend
      # CloudFront proxy.
      API_ORIGIN_VERIFY_SECRET = var.api_origin_verify_secret
    }, local.auth_exchange_environment)
  }

  lifecycle {
    precondition {
      condition     = var.access_table_region != ""
      error_message = "The web API reads its policies from the access table in the primary region: set primary_region in the other regions."
    }
  }

  region = var.region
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

data "aws_iam_policy_document" "lambda_policy_document" {

  statement {
    effect    = "Allow"
    actions   = ["sns:Publish"]
    resources = [var.notification_topic_arn]
  }

  statement {
    actions = [
      "logs:CreateLogGroup",
      "logs:CreateLogStream",
      "logs:PutLogEvents",
      "logs:GetLogEvents",
    ]
    resources = [
      "arn:aws:logs:${var.region}:${var.account_id}:log-group:/aws/lambda/${local.function_name}:*"
    ]
  }

  statement {
    actions = [
      "s3:GetObject",  # for pre-signed URLs
      "s3:PutObject",  # to upload modules,
      "s3:ListBucket", # to list modules (for downloading to check diff using cli)
    ]
    resources = [
      "arn:aws:s3:::${var.modules_s3_bucket}/*",
      "arn:aws:s3:::${var.policies_s3_bucket}/*",
      "arn:aws:s3:::${var.change_records_s3_bucket}/*",
    ]
  }

  statement {
    sid = "KMSAccess"
    actions = [
      "kms:Decrypt",
    ]
    resources = [
      "arn:aws:kms:*:${var.central_account_id}:*"
    ]
  }

  statement {
    sid = "DeploymentsAccess"
    actions = [
      "dynamodb:PutItem",
      "dynamodb:TransactWriteItems",
      "dynamodb:DeleteItem",
      "dynamodb:Query",
    ]
    resources = [
      "arn:aws:dynamodb:${var.region}:${var.account_id}:table/${var.deployments_table_name}",
    ]
  }

  statement {
    sid = "DeploymentsAccessDeletedIndex"
    actions = [
      "dynamodb:Query",
    ]
    resources = [
      "arn:aws:dynamodb:${var.region}:${var.account_id}:table/${var.deployments_table_name}/index/DeletedIndex",
      "arn:aws:dynamodb:${var.region}:${var.account_id}:table/${var.deployments_table_name}/index/ModuleIndex",
    ]
  }

  statement {
    sid = "EventsAccess"
    actions = [
      "dynamodb:PutItem",
      "dynamodb:TransactWriteItems",
      "dynamodb:DeleteItem",
      "dynamodb:Query",
    ]
    resources = ["arn:aws:dynamodb:${var.region}:${var.account_id}:table/${var.events_table_name}"]
  }

  statement {
    sid = "ChangeRecordAccess"
    actions = [
      "dynamodb:PutItem",
      "dynamodb:TransactWriteItems",
      "dynamodb:DeleteItem",
      "dynamodb:Query",
    ]
    resources = ["arn:aws:dynamodb:${var.region}:${var.account_id}:table/${var.change_records_table_name}"]
  }

  statement {
    sid = "ModuleAccess"
    actions = [
      "dynamodb:PutItem",
      "dynamodb:TransactWriteItems",
      "dynamodb:DeleteItem",
      "dynamodb:Query",
    ]
    resources = [
      "arn:aws:dynamodb:${var.region}:${var.account_id}:table/${var.modules_table_name}"
    ]
  }

  statement {
    sid = "PolicyAccess"
    actions = [
      "dynamodb:PutItem",
      "dynamodb:TransactWriteItems",
      "dynamodb:DeleteItem",
      "dynamodb:Query",
    ]
    resources = [
      "arn:aws:dynamodb:${var.region}:${var.account_id}:table/${var.policies_table_name}"
    ]
  }

  statement {
    sid = "AssumeWorkloadLogReadRole"
    actions = [
      "sts:AssumeRole",
    ]
    resources = [
      "arn:aws:iam::*:role/infraweave_api_read_log-${var.environment}"
    ]
  }
}

data "aws_iam_policy_document" "webserver_lambda_policy_document" {

  statement {
    sid       = "PublishCentralNotifications"
    effect    = "Allow"
    actions   = ["sns:Publish"]
    resources = [var.notification_topic_arn]
  }

  statement {
    sid = "WriteLambdaLogs"
    actions = [
      "logs:CreateLogGroup",
      "logs:CreateLogStream",
      "logs:PutLogEvents",
      "logs:GetLogEvents",
    ]
    resources = [
      "arn:aws:logs:${var.region}:${var.account_id}:log-group:/aws/lambda/${local.webserver_api_function_name}:*",
    ]
  }

  statement {
    sid = "ReadGlobalArtifactBuckets"
    actions = [
      "s3:GetObject",
      "s3:ListBucket",
    ]
    resources = [
      "arn:aws:s3:::tf-modules-${var.central_account_id}-*-${var.environment}",
      "arn:aws:s3:::tf-modules-${var.central_account_id}-*-${var.environment}/*",
      "arn:aws:s3:::tf-policies-${var.central_account_id}-*-${var.environment}",
      "arn:aws:s3:::tf-policies-${var.central_account_id}-*-${var.environment}/*",
      "arn:aws:s3:::tf-providers-${var.central_account_id}-*-${var.environment}",
      "arn:aws:s3:::tf-providers-${var.central_account_id}-*-${var.environment}/*",
    ]
  }

  statement {
    sid = "DecryptCentralKmsKeys"
    actions = [
      "kms:Decrypt",
    ]
    resources = [
      "arn:aws:kms:*:${var.central_account_id}:*"
    ]
  }

  statement {
    sid = "ReadCentralConfig"
    actions = [
      "dynamodb:Query",
      "dynamodb:GetItem",
    ]
    resources = [
      "arn:aws:dynamodb:${var.region}:${var.account_id}:table/${var.config_table_name}",
    ]
  }

  statement {
    sid = "ReadAccessAuthz"
    actions = [
      "dynamodb:GetItem",
    ]
    resources = [
      "arn:aws:dynamodb:*:${var.account_id}:table/${var.access_table_name}",
    ]
  }

  statement {
    sid = "ReadGlobalModuleCatalog"
    actions = [
      "dynamodb:Query",
      "dynamodb:GetItem",
    ]
    resources = [
      "arn:aws:dynamodb:*:*:table/Modules-${var.central_account_id}-*-${var.environment}",
    ]
  }

  statement {
    sid = "ReadGlobalPolicyCatalog"
    actions = [
      "dynamodb:Query",
      "dynamodb:GetItem",
    ]
    resources = [
      "arn:aws:dynamodb:*:*:table/Policies-${var.central_account_id}-*-${var.environment}"
    ]
  }

  statement {
    sid = "AssumeTaggedWorkloadAccessRole"
    actions = [
      "sts:AssumeRole",
      "sts:TagSession",
    ]
    resources = [var.workload_role_arn]
    condition {
      test     = "StringEquals"
      variable = "aws:RequestTag/WorkloadAccount"
      values   = var.workload_account_ids
    }
    condition {
      test     = "ForAllValues:StringEquals"
      variable = "aws:TagKeys"
      values   = ["WorkloadAccount"]
    }
  }

  statement {
    sid = "AssumeTaggedPublishAccessRole"
    actions = [
      "sts:AssumeRole",
      "sts:TagSession",
    ]
    resources = [var.publish_role_arn]
    condition {
      test     = "StringEquals"
      variable = "aws:RequestTag/PublishType"
      values   = ["module", "stack", "provider", "policy"]
    }
    condition {
      test     = "StringLike"
      variable = "aws:RequestTag/PublishName"
      values   = ["?*"]
    }
    condition {
      test     = "StringLike"
      variable = "aws:RequestTag/PublishTrack"
      values   = ["?*"]
    }
    condition {
      test     = "ForAllValues:StringEquals"
      variable = "aws:TagKeys"
      values   = ["PublishType", "PublishName", "PublishTrack"]
    }
  }

  statement {
    sid = "AssumeWorkloadLogReadRole"
    actions = [
      "sts:AssumeRole",
    ]
    resources = var.workload_log_read_role_arns
  }

  statement {
    sid = "AssumeWorkloadRunnerLaunchRole"
    actions = [
      "sts:AssumeRole",
    ]
    resources = var.workload_runner_launch_role_arns
  }

  # The CI bridge client secret, to mint tokens for POST /api/v1/auth/exchange.
  # The secret is a SecureString under the AWS-managed aws/ssm key, which
  # DecryptCentralKmsKeys above already covers.
  dynamic "statement" {
    for_each = length(local.auth_exchange_ssm_parameter_arns) > 0 ? [1] : []
    content {
      sid       = "ReadM2MBridgeSecret"
      actions   = ["ssm:GetParameter"]
      resources = local.auth_exchange_ssm_parameter_arns
    }
  }
}

resource "aws_iam_role" "iam_for_lambda" {
  count = var.is_primary_region ? 1 : 0

  name               = "infraweave_api_role-${var.environment}"
  assume_role_policy = data.aws_iam_policy_document.assume_role.json
}

resource "aws_iam_policy" "lambda_policy" {
  count = var.is_primary_region ? 1 : 0

  name        = "infraweave_api_access_policy-${var.environment}"
  description = "IAM policy for Lambda to launch CodeBuild and access CloudWatch Logs"
  policy      = data.aws_iam_policy_document.lambda_policy_document.json
}

resource "aws_iam_policy" "webserver_lambda_policy" {
  count = var.is_primary_region ? 1 : 0

  name        = "infraweave_central_api_access_policy-${var.environment}"
  description = "IAM policy for the InfraWeave central web API Lambda"
  policy      = data.aws_iam_policy_document.webserver_lambda_policy_document.json
}

resource "aws_iam_role_policy_attachment" "lambda_policy_attachment" {
  count = var.is_primary_region ? 1 : 0

  role       = aws_iam_role.iam_for_lambda[0].name
  policy_arn = aws_iam_policy.lambda_policy[0].arn
}

resource "aws_iam_role_policy_attachment" "webserver_lambda_policy_attachment" {
  count = var.is_primary_region ? 1 : 0

  role       = aws_iam_role.iam_for_lambda[0].name
  policy_arn = aws_iam_policy.webserver_lambda_policy[0].arn
}

resource "aws_iam_role_policy_attachment" "lambda_xray_policy" {
  count = var.is_primary_region ? 1 : 0

  role       = aws_iam_role.iam_for_lambda[0].name
  policy_arn = "arn:aws:iam::aws:policy/AWSXRayDaemonWriteAccess"
}

data "archive_file" "lambda" {
  type        = "zip"
  source_file = "${path.module}/lambda.py"
  output_path = "${path.module}/lambda_function_payload.zip"
}
