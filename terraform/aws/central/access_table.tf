# ── Access table (primary region only) ───────────────────────────────────────
# Per-caller access state for the web API in entitlements mode:
#   PK USER#<cognito username>, SK ENTITLEMENTS  written by the sign-in trigger
#   PK AUTHZ#access,           SK CURRENT       written by Terraform (below)
#   PK AUTHZ#exchange,         SK CURRENT       written by Terraform (below)
#   PK AUTHZ#publish,          SK CURRENT       written by Terraform (below)
# Every region's API reads this one table, so it lives in the primary region.
# Entitlements items carry expires_at (the table's TTL attribute), set by the
# trigger to outlive the sign-in session; the policy items never have one.
#
# Locked down so that only the trigger can store entitlements, only the admin
# principals (Terraform) can store the policies, only the API and the admins can
# read, and only the admins can change the table or its resource policy. The
# table is encrypted with the central KMS key. See README.md, "Access table
# lockdown".

locals {
  access_table_enabled = var.is_primary_region

  # Built rather than read from the other modules, so there is no dependency
  # between them: the pre-token-generation module names its role
  # infraweave-<environment>-pre-token-generation-role, and the web API role is
  # the global one the api module uses.
  access_table_trigger_role_arn = coalesce(
    var.access_table_trigger_role_arn,
    "arn:aws:iam::${local.central_account_id}:role/infraweave-${var.environment}-pre-token-generation-role",
  )
  access_table_trigger_role_name = element(split("/", local.access_table_trigger_role_arn), length(split("/", local.access_table_trigger_role_arn)) - 1)
  access_table_trigger_function  = "infraweave-${var.environment}-pre-token-generation"
  access_table_api_role_arn      = "arn:aws:iam::${local.central_account_id}:role/infraweave_api_role-${var.environment}"

  access_table_admin_principal_arns = local.access_table_enabled ? (
    var.access_table_admin_principal_arns != null ? var.access_table_admin_principal_arns : [data.aws_iam_session_context.current[0].issuer_arn]
  ) : []

  access_table_arn = "arn:aws:dynamodb:${var.region}:${local.central_account_id}:table/${local.access_table_name}"

  # The access policy defaults to the example shipped with this module.
  access_rego = coalesce(var.api_access_rego_policy, file("${path.module}/access.rego"))

  # Item actions, as named in the DynamoDB service authorization reference.
  # Transactions authorize as the item actions they contain, so there is no
  # TransactWriteItems / TransactGetItems action to list.
  access_table_write_actions = [
    "dynamodb:PutItem",
    "dynamodb:UpdateItem",
    "dynamodb:DeleteItem",
    "dynamodb:BatchWriteItem",
    "dynamodb:PartiQLInsert",
    "dynamodb:PartiQLUpdate",
    "dynamodb:PartiQLDelete",
  ]
  access_table_read_actions = [
    "dynamodb:GetItem",
    "dynamodb:BatchGetItem",
    "dynamodb:Query",
    "dynamodb:Scan",
    "dynamodb:PartiQLSelect",
    "dynamodb:ConditionCheckItem",
    "dynamodb:ExportTableToPointInTime",
  ]
}

data "aws_iam_session_context" "current" {
  count = local.access_table_enabled && var.access_table_admin_principal_arns == null ? 1 : 0

  arn = data.aws_caller_identity.current.arn
}

# ── Table ────────────────────────────────────────────────────────────────────

resource "aws_dynamodb_table" "access" {
  count = local.access_table_enabled ? 1 : 0

  name         = local.access_table_name
  billing_mode = "PAY_PER_REQUEST"
  hash_key     = "PK"
  range_key    = "SK"

  point_in_time_recovery {
    enabled = true
  }

  attribute {
    name = "PK"
    type = "S"
  }

  attribute {
    name = "SK"
    type = "S"
  }

  server_side_encryption {
    enabled     = true
    kms_key_arn = aws_kms_key.central.arn
  }

  # Removes entitlements items of people who stopped signing in. DynamoDB
  # deletes expired items itself, typically within a few days of expires_at;
  # those deletions are not API calls by a principal, so the resource policy
  # below neither allows nor blocks them. The API treats an item past
  # expires_at as absent, so deletion lag does not matter.
  ttl {
    attribute_name = "expires_at"
    enabled        = true
  }

  tags = {
    Name = "AccessTable"
  }

  lifecycle {
    precondition {
      condition     = length(local.access_table_admin_principal_arns) > 0
      error_message = "The access table needs at least one admin principal (access_table_admin_principal_arns)."
    }
  }

  region = var.region
}

# All Deny, so the table's access is bounded whatever IAM policies say.
# Principals are compared with aws:PrincipalArn: the role ARN behind a session,
# including its path. Negated operators also match when the key is missing, so
# a caller without a principal ARN is denied too.
resource "aws_dynamodb_resource_policy" "access" {
  count = local.access_table_enabled ? 1 : 0

  resource_arn = aws_dynamodb_table.access[0].arn

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "OnlyTriggerAndAdminsWriteItems"
        Effect    = "Deny"
        Principal = "*"
        Action    = local.access_table_write_actions
        Resource  = aws_dynamodb_table.access[0].arn
        Condition = {
          ArnNotEquals = {
            "aws:PrincipalArn" = concat([local.access_table_trigger_role_arn], local.access_table_admin_principal_arns)
          }
        }
      },
      {
        Sid       = "TriggerWritesOnlyUserItems"
        Effect    = "Deny"
        Principal = "*"
        Action    = local.access_table_write_actions
        Resource  = aws_dynamodb_table.access[0].arn
        Condition = {
          ArnEquals = {
            "aws:PrincipalArn" = local.access_table_trigger_role_arn
          }
          "ForAnyValue:StringNotLike" = {
            "dynamodb:LeadingKeys" = ["USER#*"]
          }
        }
      },
      {
        # ForAnyValue does not match a request without the key, so deny that
        # case outright rather than rely on every write carrying it.
        Sid       = "TriggerWritesNeedLeadingKeys"
        Effect    = "Deny"
        Principal = "*"
        Action    = local.access_table_write_actions
        Resource  = aws_dynamodb_table.access[0].arn
        Condition = {
          ArnEquals = {
            "aws:PrincipalArn" = local.access_table_trigger_role_arn
          }
          Null = {
            "dynamodb:LeadingKeys" = "true"
          }
        }
      },
      {
        Sid       = "AdminsWriteOnlyPolicyItems"
        Effect    = "Deny"
        Principal = "*"
        Action    = local.access_table_write_actions
        Resource  = aws_dynamodb_table.access[0].arn
        Condition = {
          ArnEquals = {
            "aws:PrincipalArn" = local.access_table_admin_principal_arns
          }
          "ForAnyValue:StringNotLike" = {
            "dynamodb:LeadingKeys" = ["AUTHZ#*"]
          }
        }
      },
      {
        Sid       = "AdminWritesNeedLeadingKeys"
        Effect    = "Deny"
        Principal = "*"
        Action    = local.access_table_write_actions
        Resource  = aws_dynamodb_table.access[0].arn
        Condition = {
          ArnEquals = {
            "aws:PrincipalArn" = local.access_table_admin_principal_arns
          }
          Null = {
            "dynamodb:LeadingKeys" = "true"
          }
        }
      },
      {
        Sid       = "OnlyApiAndAdminsReadItems"
        Effect    = "Deny"
        Principal = "*"
        Action    = local.access_table_read_actions
        Resource  = aws_dynamodb_table.access[0].arn
        Condition = {
          ArnNotEquals = {
            "aws:PrincipalArn" = concat([local.access_table_api_role_arn], local.access_table_admin_principal_arns)
          }
        }
      },
      {
        # Everything else (table, resource policy, TTL, backups, PITR,
        # restores, exports, streaming, replicas, imports, bulk writes, tags,
        # and actions added later) is for the admins only. Listed by
        # exception, so a new DynamoDB action is denied by default. Only
        # read-only metadata stays open to IAM-authorized principals.
        Sid       = "OnlyAdminsEverythingElse"
        Effect    = "Deny"
        Principal = "*"
        NotAction = concat(local.access_table_write_actions, local.access_table_read_actions, [
          "dynamodb:DescribeTable",
          "dynamodb:DescribeTimeToLive",
          "dynamodb:DescribeContinuousBackups",
          "dynamodb:DescribeContributorInsights",
          "dynamodb:DescribeKinesisStreamingDestination",
          "dynamodb:DescribeTableReplicaAutoScaling",
          "dynamodb:ListTagsOfResource",
          "dynamodb:GetResourcePolicy",
        ])
        Resource = aws_dynamodb_table.access[0].arn
        Condition = {
          ArnNotEquals = {
            "aws:PrincipalArn" = local.access_table_admin_principal_arns
          }
        }
      },
    ]
  })

  region = var.region
}

# ── Policy items ─────────────────────────────────────────────────────────────
# The Rego access policy the API evaluates in entitlements mode, and the token
# exchange policy it evaluates at POST /api/v1/auth/exchange. updated_at
# (RFC 3339) is when Terraform last changed the text: terraform_data keeps the plan time
# from the run that replaced it (a new sha256), so unchanged text plans clean.

resource "terraform_data" "access_policy_version" {
  count = local.access_table_enabled ? 1 : 0

  triggers_replace = sha256(local.access_rego)
  input            = plantimestamp()

  lifecycle {
    ignore_changes = [input]
  }
}

resource "terraform_data" "exchange_policy_version" {
  count = local.access_table_enabled && var.api_exchange_rego_policy != null ? 1 : 0

  triggers_replace = sha256(var.api_exchange_rego_policy)
  input            = plantimestamp()

  lifecycle {
    ignore_changes = [input]
  }
}

resource "terraform_data" "publish_policy_version" {
  count = local.access_table_enabled ? 1 : 0

  triggers_replace = sha256(var.publish_auth_rego_policy)
  input            = plantimestamp()

  lifecycle {
    ignore_changes = [input]
  }
}

resource "aws_dynamodb_table_item" "access_policy" {
  count = local.access_table_enabled ? 1 : 0

  table_name = aws_dynamodb_table.access[0].name
  hash_key   = "PK"
  range_key  = "SK"

  item = jsonencode({
    PK         = { S = "AUTHZ#access" }
    SK         = { S = "CURRENT" }
    rego       = { S = local.access_rego }
    updated_at = { S = terraform_data.access_policy_version[0].output }
  })

  # Written with the admin role the resource policy allows.
  depends_on = [aws_dynamodb_resource_policy.access]

  region = var.region
}

# Without an exchange policy there is no item, and the API refuses every
# token exchange.
resource "aws_dynamodb_table_item" "exchange_policy" {
  count = local.access_table_enabled && var.api_exchange_rego_policy != null ? 1 : 0

  table_name = aws_dynamodb_table.access[0].name
  hash_key   = "PK"
  range_key  = "SK"

  item = jsonencode({
    PK         = { S = "AUTHZ#exchange" }
    SK         = { S = "CURRENT" }
    rego       = { S = var.api_exchange_rego_policy }
    updated_at = { S = terraform_data.exchange_policy_version[0].output }
  })

  # Written with the admin role the resource policy allows.
  depends_on = [aws_dynamodb_resource_policy.access]

  region = var.region
}

resource "aws_dynamodb_table_item" "publish_policy" {
  count = local.access_table_enabled ? 1 : 0

  table_name = aws_dynamodb_table.access[0].name
  hash_key   = "PK"
  range_key  = "SK"

  item = jsonencode({
    PK         = { S = "AUTHZ#publish" }
    SK         = { S = "CURRENT" }
    rego       = { S = var.publish_auth_rego_policy }
    updated_at = { S = terraform_data.publish_policy_version[0].output }
  })

  # Written with the admin role the resource policy allows.
  depends_on = [aws_dynamodb_resource_policy.access]

  region = var.region
}

# The table used to be created in every region, and its policy items keyed by
# name.
moved {
  from = aws_dynamodb_table.access
  to   = aws_dynamodb_table.access[0]
}

moved {
  from = aws_dynamodb_table_item.access_authz["access"]
  to   = aws_dynamodb_table_item.access_policy[0]
}

moved {
  from = aws_dynamodb_table_item.access_authz["exchange"]
  to   = aws_dynamodb_table_item.exchange_policy[0]
}

moved {
  from = aws_dynamodb_table_item.access_authz["publish"]
  to   = aws_dynamodb_table_item.publish_policy[0]
}

# ── Tamper alerts ────────────────────────────────────────────────────────────
# CloudTrail management events for the pieces the access model trusts, sent
# to the notification topic. Write events only; data-plane calls are excluded
# in case the account also logs data events.
#
# The rules do not filter by caller or outcome: an admin's change (Terraform's
# own applies included, e.g. UpdateTimeToLive when TTL is first enabled) alerts
# just like an attempt by anyone else, which the resource policy denies but
# CloudTrail still records. TTL deletions are done by DynamoDB itself and are
# not management events, so they never alert.

locals {
  access_tamper_alerts_enabled = local.access_table_enabled && var.enable_access_table_tamper_alerts

  access_tamper_patterns = {
    table = {
      source        = ["aws.dynamodb"]
      "detail-type" = ["AWS API Call via CloudTrail"]
      detail = {
        eventSource = ["dynamodb.amazonaws.com"]
        readOnly    = [false]
        eventName = [{ "anything-but" = [
          "PutItem", "UpdateItem", "DeleteItem", "BatchWriteItem", "TransactWriteItems",
          "ExecuteStatement", "BatchExecuteStatement", "ExecuteTransaction",
        ] }]
        # The table appears under different parameter names per API.
        "$or" = [
          { requestParameters = { tableName = [local.access_table_name, local.access_table_arn] } },
          { requestParameters = { tableArn = [local.access_table_arn] } },
          { requestParameters = { resourceArn = [{ prefix = local.access_table_arn }] } },
          { requestParameters = { sourceTableArn = [local.access_table_arn] } },
          { requestParameters = { sourceTableName = [local.access_table_name] } },
        ]
      }
    }
    trigger_function = {
      source        = ["aws.lambda"]
      "detail-type" = ["AWS API Call via CloudTrail"]
      detail = {
        eventSource = ["lambda.amazonaws.com"]
        readOnly    = [false]
        eventName   = [{ "anything-but" = { prefix = "Invoke" } }]
        requestParameters = {
          functionName = [
            local.access_table_trigger_function,
            { wildcard = "arn:aws:lambda:*:${local.central_account_id}:function:${local.access_table_trigger_function}" },
            { wildcard = "arn:aws:lambda:*:${local.central_account_id}:function:${local.access_table_trigger_function}:*" },
          ]
        }
      }
    }
    # IAM events are delivered to us-east-1 only; access_tamper_iam_forward
    # brings them here when this is another region.
    trigger_role = {
      source        = ["aws.iam"]
      "detail-type" = ["AWS API Call via CloudTrail"]
      detail = {
        eventSource       = ["iam.amazonaws.com"]
        readOnly          = [false]
        requestParameters = { roleName = [local.access_table_trigger_role_name] }
      }
    }
  }
}

resource "aws_cloudwatch_event_rule" "access_tamper" {
  # The patterns have different shapes (an object, not a map), so encode them
  # to strings and filter with `if` rather than a conditional against {}.
  for_each = { for k, v in local.access_tamper_patterns : k => jsonencode(v) if local.access_tamper_alerts_enabled }

  name          = "infraweave-access-tamper-${replace(each.key, "_", "-")}-${var.environment}"
  description   = "InfraWeave access table lockdown: changes to the ${replace(each.key, "_", " ")}"
  event_pattern = each.value

  region = var.region
}

# The topic is managed outside this module; its policy must let
# events.amazonaws.com publish.
resource "aws_cloudwatch_event_target" "access_tamper" {
  for_each = aws_cloudwatch_event_rule.access_tamper

  rule = each.value.name
  arn  = local.notification_topic_arn

  region = var.region
}

resource "aws_cloudwatch_event_rule" "access_tamper_iam_forward" {
  count = local.access_tamper_alerts_enabled && var.region != "us-east-1" ? 1 : 0

  name          = "infraweave-access-tamper-iam-forward-${var.environment}"
  description   = "InfraWeave access table lockdown: forward trigger role changes to ${var.region}"
  event_pattern = jsonencode(local.access_tamper_patterns.trigger_role)

  region = "us-east-1"
}

resource "aws_iam_role" "access_tamper_iam_forward" {
  count = local.access_tamper_alerts_enabled && var.region != "us-east-1" ? 1 : 0

  name = "infraweave-access-tamper-forward-${var.environment}"

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect    = "Allow"
      Action    = "sts:AssumeRole"
      Principal = { Service = "events.amazonaws.com" }
      Condition = {
        StringEquals = { "aws:SourceAccount" = local.central_account_id }
      }
    }]
  })
}

resource "aws_iam_role_policy" "access_tamper_iam_forward" {
  count = local.access_tamper_alerts_enabled && var.region != "us-east-1" ? 1 : 0

  name = "put-events"
  role = aws_iam_role.access_tamper_iam_forward[0].id

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect   = "Allow"
      Action   = "events:PutEvents"
      Resource = "arn:aws:events:${var.region}:${local.central_account_id}:event-bus/default"
    }]
  })
}

resource "aws_cloudwatch_event_target" "access_tamper_iam_forward" {
  count = local.access_tamper_alerts_enabled && var.region != "us-east-1" ? 1 : 0

  rule     = aws_cloudwatch_event_rule.access_tamper_iam_forward[0].name
  arn      = "arn:aws:events:${var.region}:${local.central_account_id}:event-bus/default"
  role_arn = aws_iam_role.access_tamper_iam_forward[0].arn

  region = "us-east-1"
}
