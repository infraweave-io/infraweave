// The reconciler: one Lambda per central region that, on a schedule, starts the
// drift checks that are due in every project. For each project it assumes the
// central workload role tagged with the project's account, as the internal-api
// does per request, so it reads and writes only that project's deployments and
// starts runners only through that account's runner launch role.

locals {
  function_name = "infraweave-reconciler-${var.environment}"
  role_name     = "infraweave_reconciler_role-${var.environment}"
}

resource "aws_lambda_function" "reconciler" {
  function_name = local.function_name
  package_type  = "Image"
  image_uri     = var.reconciler_image_uri
  architectures = ["arm64"]

  timeout     = 300
  memory_size = 256

  # The role is global and created in the primary region only.
  role = "arn:aws:iam::${var.account_id}:role/${local.role_name}"

  tracing_config {
    mode = "Active"
  }

  environment {
    variables = {
      DYNAMODB_EVENTS_TABLE_NAME          = var.events_table_name
      DYNAMODB_MODULES_TABLE_NAME         = var.modules_table_name
      DYNAMODB_DEPLOYMENTS_TABLE_NAME     = var.deployments_table_name
      DYNAMODB_POLICIES_TABLE_NAME        = var.policies_table_name
      DYNAMODB_CHANGE_RECORDS_TABLE_NAME  = var.change_records_table_name
      DYNAMODB_CONFIG_TABLE_NAME          = var.config_table_name
      MODULE_S3_BUCKET                    = var.modules_s3_bucket
      POLICY_S3_BUCKET                    = var.policies_s3_bucket
      CHANGE_RECORD_S3_BUCKET             = var.change_records_s3_bucket
      REGION                              = var.region
      ENVIRONMENT                         = var.environment
      CENTRAL_ACCOUNT_ID                  = var.account_id
      ACCOUNT_ID                          = var.account_id
      INFRAWEAVE_WORKLOAD_ACCESS_ROLE_ARN = var.workload_role_arn
      LOG_LEVEL                           = "info"
      TELEMETRY_EXPORTER                  = var.telemetry_exporter
      TELEMETRY_AWS_REGION                = var.region
      TELEMETRY_ENVIRONMENT               = var.telemetry_environment
    }
  }

  depends_on = [aws_iam_role_policy_attachment.reconciler]

  region = var.region
}

resource "aws_cloudwatch_event_rule" "schedule" {
  name                = "infraweave_reconciler_schedule-${var.environment}"
  schedule_expression = var.driftcheck_schedule_expression

  region = var.region
}

resource "aws_cloudwatch_event_target" "reconciler" {
  rule = aws_cloudwatch_event_rule.schedule.name
  arn  = aws_lambda_function.reconciler.arn

  region = var.region
}

resource "aws_lambda_permission" "allow_eventbridge" {
  statement_id  = "AllowExecutionFromEventBridge"
  action        = "lambda:InvokeFunction"
  function_name = aws_lambda_function.reconciler.function_name
  principal     = "events.amazonaws.com"
  source_arn    = aws_cloudwatch_event_rule.schedule.arn

  region = var.region
}

data "aws_iam_policy_document" "assume_role" {
  statement {
    actions = ["sts:AssumeRole"]

    principals {
      type        = "Service"
      identifiers = ["lambda.amazonaws.com"]
    }
  }
}

# What the reconciler does as itself; everything per project goes through the
# tagged workload role.
data "aws_iam_policy_document" "reconciler" {
  statement {
    sid = "WriteLambdaLogs"
    actions = [
      "logs:CreateLogGroup",
      "logs:CreateLogStream",
      "logs:PutLogEvents",
    ]
    resources = [
      "arn:aws:logs:*:${var.account_id}:log-group:/aws/lambda/${local.function_name}:*",
    ]
  }

  statement {
    sid = "ListProjects"
    actions = [
      "dynamodb:Query",
    ]
    resources = [
      "arn:aws:dynamodb:*:${var.account_id}:table/Config-${var.account_id}-*-${var.environment}",
    ]
  }

  statement {
    sid = "DecryptCentralKmsKeys"
    actions = [
      "kms:Decrypt",
    ]
    resources = [
      "arn:aws:kms:*:${var.account_id}:*",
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
}

resource "aws_iam_role" "reconciler" {
  count = var.is_primary_region ? 1 : 0

  name               = local.role_name
  assume_role_policy = data.aws_iam_policy_document.assume_role.json
}

resource "aws_iam_policy" "reconciler" {
  count = var.is_primary_region ? 1 : 0

  name        = "infraweave_reconciler_access_policy-${var.environment}"
  description = "IAM policy for the InfraWeave reconciler Lambda"
  policy      = data.aws_iam_policy_document.reconciler.json
}

resource "aws_iam_role_policy_attachment" "reconciler" {
  for_each = var.is_primary_region ? {
    access = aws_iam_policy.reconciler[0].arn
    xray   = "arn:aws:iam::aws:policy/AWSXRayDaemonWriteAccess"
  } : {}

  role       = aws_iam_role.reconciler[0].name
  policy_arn = each.value
}
