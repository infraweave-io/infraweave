locals {
  is_workload_in_central = var.central_account_id == data.aws_caller_identity.current.account_id

  dynamodb_table_names = {
    events         = "Events-${var.central_account_id}-${var.region}-${var.environment}",
    modules        = "Modules-${var.central_account_id}-${var.region}-${var.environment}",
    policies       = "Policies-${var.central_account_id}-${var.region}-${var.environment}",
    change_records = "ChangeRecords-${var.central_account_id}-${var.region}-${var.environment}",
    deployments    = "Deployments-${var.central_account_id}-${var.region}-${var.environment}",
    tf_locks       = "TerraformStateDynamoDBLocks-${var.region}-${var.environment}",
  }

  bucket_names = {
    modules        = "tf-modules-${var.central_account_id}-${var.region}-${var.environment}",
    policies       = "tf-policies-${var.central_account_id}-${var.region}-${var.environment}",
    change_records = "tf-change-records-${var.central_account_id}-${var.region}-${var.environment}",
    tf_state       = "tf-state-${var.central_account_id}-${var.region}-${var.environment}",
    providers      = "tf-providers-${var.central_account_id}-${var.region}-${var.environment}",
  }

  notification_topic_arn = "arn:aws:sns:${var.region}:${var.central_account_id}:infraweave-${var.environment}"

  image_version = "v0.0.92-arm64"

  pull_through_ecr = "infraweave-ecr-public"

  runner_image     = "infraweave/runner:tofu-${local.image_version}"
  runner_image_uri = "${var.central_account_id}.dkr.ecr.${var.region}.amazonaws.com/${local.pull_through_ecr}/${local.runner_image}"

  reconciler_image     = "infraweave/reconciler-aws:${local.image_version}"
  reconciler_image_uri = "${var.central_account_id}.dkr.ecr.${var.region}.amazonaws.com/${local.pull_through_ecr}/${local.reconciler_image}"

  # `all_workload_projects.github_repos_oidc` is a plain string list; any extra
  # claim requirements ride in on var.oidc_repo_claims and are merged onto the
  # matching repo here before handing the OIDC module a single enriched list.
  oidc_allowed_github_repos = [
    for repo in flatten([
      for project in var.all_workload_projects : project.github_repos_oidc
      if project.project_id == data.aws_caller_identity.current.account_id
    ]) : { repo = repo, claims = lookup(var.oidc_repo_claims, repo, {}) }
  ]
}

module "api" {
  count  = local.is_workload_in_central ? 0 : 1
  source = "./api"

  environment               = var.environment
  region                    = var.region
  account_id                = data.aws_caller_identity.current.account_id
  events_table_name         = local.dynamodb_table_names.events
  modules_table_name        = local.dynamodb_table_names.modules
  deployments_table_name    = local.dynamodb_table_names.deployments
  policies_table_name       = local.dynamodb_table_names.policies
  change_records_table_name = local.dynamodb_table_names.change_records
  tf_locks_table_arn        = "arn:aws:dynamodb:${var.region}:${var.central_account_id}:table/${local.dynamodb_table_names.tf_locks}"
  modules_s3_bucket         = local.bucket_names.modules
  policies_s3_bucket        = local.bucket_names.policies
  change_records_s3_bucket  = local.bucket_names.change_records
  providers_s3_bucket       = local.bucket_names.providers
  tf_state_s3_bucket        = local.bucket_names.tf_state
  subnet_id                 = length(var.subnet_ids) > 0 ? var.subnet_ids[0] : module.vpc[0].subnet_ids[0] # TODO: use both subnets
  security_group_id         = resource.aws_security_group.ecs_sg.id
  central_account_id        = var.central_account_id
  ecs_cluster_name          = aws_ecs_cluster.ecs_cluster.name
  notification_topic_arn    = local.notification_topic_arn
  is_primary_region         = var.is_primary_region
  telemetry_exporter        = var.telemetry_exporter
  telemetry_environment     = var.telemetry_environment
}

module "reconciler" {
  source = "./reconciler"

  environment                    = var.environment
  region                         = var.region
  account_id                     = data.aws_caller_identity.current.account_id
  events_table_name              = local.dynamodb_table_names.events
  modules_table_name             = local.dynamodb_table_names.modules
  deployments_table_name         = local.dynamodb_table_names.deployments
  policies_table_name            = local.dynamodb_table_names.policies
  change_records_table_name      = local.dynamodb_table_names.change_records
  modules_s3_bucket              = local.bucket_names.modules
  policies_s3_bucket             = local.bucket_names.policies
  change_records_s3_bucket       = local.bucket_names.change_records
  subnet_id                      = length(var.subnet_ids) > 0 ? var.subnet_ids[0] : module.vpc[0].subnet_ids[0] # TODO: use both subnets
  security_group_id              = resource.aws_security_group.ecs_sg.id
  central_account_id             = var.central_account_id
  driftcheck_schedule_expression = var.driftcheck_schedule_expression
  reconciler_image_uri           = local.reconciler_image_uri
  is_primary_region              = var.is_primary_region
  telemetry_exporter             = var.reconciler_telemetry_exporter
  telemetry_environment          = var.telemetry_environment
}

module "oidc" {
  count  = length(local.oidc_allowed_github_repos) > 0 && var.is_primary_region ? 1 : 0
  source = "./oidc"

  infraweave_env              = var.environment
  create_github_oidc_provider = var.create_github_oidc_provider
  oidc_allowed_github_repos   = local.oidc_allowed_github_repos
  permissions_boundary        = var.oidc_permissions_boundary_policy_name != null ? "arn:aws:iam::${data.aws_caller_identity.current.account_id}:policy/${var.oidc_permissions_boundary_policy_name}" : null

  providers = {
    aws = aws
  }
}

resource "aws_iam_role" "ecs_service_role" {
  count = var.is_primary_region ? 1 : 0

  name = "ecs-infraweave-${var.environment}-service-role"

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Action = "sts:AssumeRole"
        Principal = {
          Service = "ecs-tasks.amazonaws.com"
        }
        Effect = "Allow"
        Sid    = ""
      },
    ]
  })

  permissions_boundary = var.permissions_boundary_policy_name != null ? "arn:aws:iam::${data.aws_caller_identity.current.account_id}:policy/${var.permissions_boundary_policy_name}" : null
}

#trivy:ignore:aws-iam-no-policy-wildcards
resource "aws_iam_role_policy" "ecs_policy" {
  count = var.is_primary_region ? 1 : 0

  name = "ecs-infraweave-${var.environment}-policy"
  role = aws_iam_role.ecs_service_role[0].id

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect = "Allow"
        Action = [
          "*", # NOSONAR: intentional, needs access to manage resources when running Terraform
        ]
        Resource = "*"
      },
    ]
  })
}

data "aws_caller_identity" "current" {}

module "vpc" {
  count  = var.vpc_id != null ? 0 : 1
  source = "./vpc"

  environment              = var.environment
  region                   = var.region
  flow_logs_retention_days = var.flow_logs_retention_days
}

resource "aws_ssm_parameter" "ecs_subnet_id" {
  name  = "/infraweave/${var.region}/${var.environment}/workload_ecs_subnet_id"
  type  = "String"
  value = length(var.subnet_ids) > 0 ? join(",", var.subnet_ids) : join(",", module.vpc[0].subnet_ids)

  region = var.region
}

#trivy:ignore:aws-ec2-no-public-egress-sgr
resource "aws_security_group" "ecs_sg" {
  vpc_id      = var.vpc_id != null ? var.vpc_id : module.vpc[0].vpc_id
  description = "ECS Security Group for infraweave-${var.environment}"

  # No ingress rules

  egress {
    from_port   = 80
    to_port     = 80
    protocol    = "tcp"
    cidr_blocks = ["0.0.0.0/0"]
    description = "Allow all outbound traffic to fetch images from ECR"
  }

  egress {
    from_port   = 443
    to_port     = 443
    protocol    = "tcp"
    cidr_blocks = ["0.0.0.0/0"]
    description = "Allow all outbound traffic to talk to AWS services"
  }

  region = var.region
}

# resource "aws_vpc_endpoint" "s3" {
#   vpc_id            = aws_vpc.main.id
#   vpc_endpoint_type = "Gateway"
#   service_name      = "com.amazonaws.${var.region}.s3"

#   route_table_ids = [
#     aws_route_table.public.id
#   ]

#   policy = jsonencode({
#     Version = "2012-10-17"
#     Statement = [{
#       Effect    = "Allow"
#       Principal = "*"
#       Action    = ["s3:GetObject", "s3:HeadObject"]
#       Resource = "arn:aws:s3:::tf-providers-${var.central_account_id}-${var.region}-${var.environment}/*"
#     }]
#   })
# }

resource "aws_ssm_parameter" "ecs_security_group" {
  name  = "/infraweave/${var.region}/${var.environment}/workload_ecs_security_group"
  type  = "String"
  value = resource.aws_security_group.ecs_sg.id

  region = var.region
}

# ECS Cluster
resource "aws_ecs_cluster" "ecs_cluster" {
  name = "terraform-ecs-cluster-${var.environment}"
  setting {
    name  = "containerInsights"
    value = "enabled"
  }

  region = var.region
}

resource "aws_ssm_parameter" "ecs_cluster_name" {
  name  = "/infraweave/${var.region}/${var.environment}/workload_ecs_cluster_name"
  type  = "String"
  value = resource.aws_ecs_cluster.ecs_cluster.name

  region = var.region
}

resource "aws_iam_role" "ecs_task_execution_role" {
  count = var.is_primary_region ? 1 : 0

  name = "ecsTaskExecutionRole-${var.environment}"

  assume_role_policy = jsonencode({
    Version = "2012-10-17",
    Statement = [{
      Action = "sts:AssumeRole",
      Effect = "Allow",
      Principal = {
        Service = "ecs-tasks.amazonaws.com"
      }
    }]
  })
}

resource "aws_iam_role_policy_attachment" "ecs_task_execution_role_policy" {
  count = var.is_primary_region ? 1 : 0

  role       = aws_iam_role.ecs_task_execution_role[0].name
  policy_arn = "arn:aws:iam::aws:policy/service-role/AmazonECSTaskExecutionRolePolicy"
}

resource "aws_ecs_task_definition" "terraform_task" {
  family                   = "infraweave-runner-${var.environment}"
  network_mode             = "awsvpc"
  requires_compatibilities = ["FARGATE"]
  cpu                      = "1024"
  memory                   = "2048"
  execution_role_arn       = "arn:aws:iam::${data.aws_caller_identity.current.account_id}:role/ecsTaskExecutionRole-${var.environment}"
  task_role_arn            = "arn:aws:iam::${data.aws_caller_identity.current.account_id}:role/ecs-infraweave-${var.environment}-service-role"

  runtime_platform {
    cpu_architecture        = var.runner_cpu_architecture
    operating_system_family = "LINUX"
  }

  container_definitions = jsonencode([{
    name      = "runner"
    image     = coalesce(var.runner_image_uri, local.runner_image_uri)
    cpu       = 1024
    memory    = 2048
    essential = true
    logConfiguration = {
      logDriver = "awslogs"
      options = {
        awslogs-group         = aws_cloudwatch_log_group.ecs_log_group.name
        awslogs-region        = var.region
        awslogs-stream-prefix = "ecs"
      }
    }
    environment = [
      {
        name  = "LOG_LEVEL"
        value = "info"
      },
      {
        name  = "ACCOUNT_ID"
        value = data.aws_caller_identity.current.account_id
      },
      {
        name  = "TF_BUCKET"
        value = local.bucket_names.tf_state
      },
      {
        name  = "TF_DYNAMODB_TABLE"
        value = "arn:aws:dynamodb:${var.region}:${var.central_account_id}:table/${local.dynamodb_table_names.tf_locks}"
      },
      {
        name  = "DYNAMODB_DEPLOYMENT_TABLE" // TODO remove?
        value = local.dynamodb_table_names.deployments
      },
      {
        name  = "DYNAMODB_EVENT_TABLE" // TODO remove?
        value = local.dynamodb_table_names.events
      },
      {
        name  = "ENVIRONMENT"
        value = var.environment
      },
      {
        name  = "INFRAWEAVE_ENV"
        value = var.environment
      },
      {
        name  = "REGION"
        value = var.region
      },
      {
        name  = "MODULE_NAME"
        value = "infraweave"
      },
      {
        name  = "RUST_BACKTRACE" // TODO remove?
        value = "1"
      },
      {
        name  = "LOG_FORMAT"
        value = "plain"
      },
      {
        name  = "TELEMETRY_EXPORTER"
        value = var.runner_telemetry_exporter
      },
      {
        name  = "TELEMETRY_ENVIRONMENT"
        value = var.telemetry_environment
      },
      {
        name  = "TELEMETRY_AWS_REGION"
        value = var.region
      },
      {
        name  = "TELEMETRY_LOG_GROUP_NAMES"
        value = aws_cloudwatch_log_group.ecs_log_group.name
      },
      # For direct aws
      {
        name  = "DYNAMODB_EVENTS_TABLE_NAME"
        value = "arn:aws:dynamodb:${var.region}:${var.central_account_id}:table/${var.central_output.dynamodb_events_table_name}"
      },
      {
        name  = "DYNAMODB_MODULES_TABLE_NAME"
        value = "arn:aws:dynamodb:${var.region}:${var.central_account_id}:table/${var.central_output.dynamodb_modules_table_name}"
      },
      {
        name  = "DYNAMODB_DEPLOYMENTS_TABLE_NAME"
        value = "arn:aws:dynamodb:${var.region}:${var.central_account_id}:table/${var.central_output.dynamodb_deployments_table_name}"
      },
      {
        name  = "DYNAMODB_POLICIES_TABLE_NAME"
        value = "arn:aws:dynamodb:${var.region}:${var.central_account_id}:table/${var.central_output.dynamodb_policies_table_name}"
      },
      {
        name  = "DYNAMODB_CHANGE_RECORDS_TABLE_NAME"
        value = "arn:aws:dynamodb:${var.region}:${var.central_account_id}:table/${var.central_output.dynamodb_change_records_table_name}"
      },
      {
        name  = "DYNAMODB_CONFIG_TABLE_NAME"
        value = "arn:aws:dynamodb:${var.region}:${var.central_account_id}:table/${var.central_output.dynamodb_config_table_name}"
      },
      {
        name  = "MODULE_S3_BUCKET"
        value = var.central_output.modules_s3_bucket
      },
      {
        name  = "POLICY_S3_BUCKET"
        value = var.central_output.policies_s3_bucket
      },
      {
        name  = "CHANGE_RECORD_S3_BUCKET"
        value = var.central_output.change_records_s3_bucket
      },
      {
        name  = "PROVIDERS_S3_BUCKET"
        value = var.central_output.providers_s3_bucket
      },
      # {
      #   name  = "INFRAWEAVE_CENTRAL_ROLE_ARN"
      #   value = "arn:aws:iam::${var.central_account_id}:role/infraweave-${var.environment}-workload-assume-role-runner"
      # },
      {
        name  = "NOTIFICATION_TOPIC_ARN"
        value = var.central_output.notification_topic_arn
      }
    ]
  }])

  # A changed task definition is a new revision: register it before the old
  # one is deregistered, so a job started during the apply still finds one.
  lifecycle {
    create_before_destroy = true
  }

  region = var.region
}

resource "aws_ssm_parameter" "ecs_task_definition" {
  name  = "/infraweave/${var.region}/${var.environment}/workload_ecs_task_definition"
  type  = "String"
  value = resource.aws_ecs_task_definition.terraform_task.family

  region = var.region
}

#trivy:ignore:aws-cloudwatch-log-group-customer-key
resource "aws_cloudwatch_log_group" "ecs_log_group" {
  name              = "/infraweave/${var.region}/${var.environment}/runner"
  retention_in_days = var.log_retention_days

  region = var.region
}


resource "aws_cloudwatch_log_resource_policy" "cross_account_read_policy" {
  count = var.is_primary_region ? 1 : 0

  policy_name = "CentralApiReadPolicy-${var.environment}"

  policy_document = <<EOF
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Principal": {
        "AWS": "${var.central_account_id}"
      },
      "Action": [
        "logs:DescribeLogStreams",
        "logs:GetLogEvents"
      ],
      "Resource": "${aws_cloudwatch_log_group.ecs_log_group.arn}"
    }
  ]
}
EOF

  region = var.region
}


######

resource "aws_iam_role" "iam_for_lambda" {
  count = var.is_primary_region ? 1 : 0

  name = "infraweave_api_read_log-${var.environment}"
  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Action = [
          "sts:AssumeRole",
        ]
        # Trust the central account and name the role in a condition rather
        # than as the principal: a role principal must exist when this policy
        # is written, and becomes a stale unique id if that role is recreated.
        Principal = {
          AWS = "arn:aws:iam::${var.central_account_id}:root"
        }
        Condition = {
          ArnEquals = {
            "aws:PrincipalArn" = "arn:aws:iam::${var.central_account_id}:role/infraweave_api_role-${var.environment}"
          }
        }
        Effect = "Allow"
        Sid    = ""
      },
    ]
  })
}

resource "aws_iam_policy" "lambda_policy" {
  count = var.is_primary_region ? 1 : 0

  name        = "infraweave_api_central_log_read_access_policy-${var.environment}"
  description = "IAM policy for Lambda to read and access CloudWatch Logs from central account"
  policy      = data.aws_iam_policy_document.lambda_policy_document[0].json
}

resource "aws_iam_role_policy_attachment" "lambda_policy_attachment" {
  count = var.is_primary_region ? 1 : 0

  role       = aws_iam_role.iam_for_lambda[0].name
  policy_arn = aws_iam_policy.lambda_policy[0].arn
}


data "aws_iam_policy_document" "lambda_policy_document" {
  count = var.is_primary_region ? 1 : 0

  statement {
    sid = "CloudWatchLogs"
    actions = [
      "logs:GetLogEvents",
    ]
    resources = [
      "arn:aws:logs:*:${data.aws_caller_identity.current.account_id}:log-group:/infraweave/*/${var.environment}/*"
    ]
  }

  statement {
    sid = "DescribeECSTasks"
    actions = [
      "ecs:DescribeTasks"
    ]
    resources = [
      "arn:aws:ecs:*:${data.aws_caller_identity.current.account_id}:task/terraform-ecs-cluster-${var.environment}/*"
    ]
  }

  statement {
    sid = "SSMGetParameter"
    actions = [
      "ssm:GetParameter"
    ]
    resources = [
      "arn:aws:ssm:*:${data.aws_caller_identity.current.account_id}:parameter/infraweave/*/${var.environment}/*"
    ]
  }

  # Deployment cost, filtered by the API on the INFRAWEAVE_DEPLOYMENT_ID cost
  # allocation tag. Cost Explorer has no resource-level permissions for it.
  statement {
    sid = "ReadDeploymentCost"
    actions = [
      "ce:GetCostAndUsage",
      "ce:GetCostAndUsageWithResources",
      "ce:GetTags",
    ]
    resources = ["*"]
  }
}

# IAM Role for Central API to execute runner tasks
resource "aws_iam_role" "api_execute_runner" {
  count = var.is_primary_region ? 1 : 0

  name = "infraweave_api_execute_runner-${var.environment}"
  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Action = [
          "sts:AssumeRole",
          "sts:TagSession",
        ]
        # Same pattern as iam_for_lambda above.
        Principal = {
          AWS = "arn:aws:iam::${var.central_account_id}:root"
        }
        Condition = {
          ArnEquals = {
            "aws:PrincipalArn" = "arn:aws:iam::${var.central_account_id}:role/infraweave-${var.environment}-workload-assume-role-api"
          }
          # Only a session tagged for this account may launch runners in it.
          StringEquals = {
            "aws:PrincipalTag/WorkloadAccount" = data.aws_caller_identity.current.account_id
          }
        }
        Effect = "Allow"
      }
    ]
  })
}

data "aws_iam_policy_document" "api_execute_runner_policy" {
  count = var.is_primary_region ? 1 : 0

  statement {
    sid = "ECSRunTask"
    actions = [
      "ecs:RunTask",
      "ecs:DescribeTasks"
    ]
    resources = [
      "arn:aws:ecs:*:${data.aws_caller_identity.current.account_id}:task-definition/infraweave-runner-${var.environment}:*",
      "arn:aws:ecs:*:${data.aws_caller_identity.current.account_id}:task/terraform-ecs-cluster-${var.environment}/*"
    ]
  }

  statement {
    sid = "PassRole"
    actions = [
      "iam:PassRole"
    ]
    resources = [
      "arn:aws:iam::${data.aws_caller_identity.current.account_id}:role/ecsTaskExecutionRole-${var.environment}",
      "arn:aws:iam::${data.aws_caller_identity.current.account_id}:role/ecs-infraweave-${var.environment}-service-role"
    ]
  }

  statement {
    sid = "SSMGetParameter"
    actions = [
      "ssm:GetParameter"
    ]
    resources = [
      "arn:aws:ssm:*:${data.aws_caller_identity.current.account_id}:parameter/infraweave/*/${var.environment}/*"
    ]
  }
}

resource "aws_iam_policy" "api_execute_runner_policy" {
  count = var.is_primary_region ? 1 : 0

  name        = "infraweave_api_execute_runner_policy-${var.environment}"
  description = "IAM policy for Central API to execute runner tasks"
  policy      = data.aws_iam_policy_document.api_execute_runner_policy[0].json
}

resource "aws_iam_role_policy_attachment" "api_execute_runner_policy_attachment" {
  count = var.is_primary_region ? 1 : 0

  role       = aws_iam_role.api_execute_runner[0].name
  policy_arn = aws_iam_policy.api_execute_runner_policy[0].arn
}

# CloudWatch Observability Access Manager Link
resource "aws_oam_link" "workload" {
  count = var.enable_observability ? 1 : 0

  label_template  = "$AccountName"
  sink_identifier = var.central_observability_sink_arn

  resource_types = [
    "AWS::CloudWatch::Metric",
    "AWS::Logs::LogGroup",
    "AWS::XRay::Trace",
    "AWS::ApplicationSignals::Service",
    "AWS::ApplicationSignals::ServiceLevelObjective"
  ]


  link_configuration {
    log_group_configuration {
      filter = "LogGroupName LIKE '/infraweave/%' OR LogGroupName LIKE '/aws/lambda/infraweave-%' OR LogGroupName IN ('aws/spans')"
    }
  }

  tags = {
    Name        = "InfraWeave Observability Link"
    Environment = var.environment
  }

  region = var.region
}
