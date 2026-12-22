
terraform {
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
}

data "aws_organizations_organization" "current_org" {}
data "aws_caller_identity" "current" {}
data "aws_region" "current" {}

# OIDC Provider (GLOBAL)

resource "aws_iam_openid_connect_provider" "github" {
  count = var.create_github_oidc_provider ? 1 : 0

  url             = "https://token.actions.githubusercontent.com"
  client_id_list  = ["sts.amazonaws.com"]
  thumbprint_list = ["6938fd4d98bab03faadb97b34396831e3780aea1"]
}

data "aws_iam_openid_connect_provider" "github" {
  count = var.create_github_oidc_provider ? 0 : 1

  url = "https://token.actions.githubusercontent.com"
}

locals {
  oidc_provider_arn = var.create_github_oidc_provider ? aws_iam_openid_connect_provider.github[0].arn : data.aws_iam_openid_connect_provider.github[0].arn

  # All claim-free repos share one base statement; each claim-gated repo gets its
  # own (folding it into the base would let it in without the claim). A gated repo
  # whose claim is absent matches no statement -> denied (fail closed).
  oidc_statements = concat(
    [{ subs = [for r in var.oidc_allowed_github_repos : "repo:${r.repo}:*" if length(r.claims) == 0], claims = {} }],
    [for r in var.oidc_allowed_github_repos : { subs = ["repo:${r.repo}:*"], claims = r.claims } if length(r.claims) > 0],
  )
}

resource "aws_iam_role" "oidc_role" {
  name = "infraweave-oidc-role-${var.infraweave_env}"

  permissions_boundary = var.permissions_boundary

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      for s in local.oidc_statements : {
        Effect    = "Allow"
        Principal = { Federated = [local.oidc_provider_arn] }
        Action    = "sts:AssumeRoleWithWebIdentity"
        Condition = {
          StringLike = { "token.actions.githubusercontent.com:sub" = s.subs }
          StringEquals = merge(
            { "token.actions.githubusercontent.com:aud" = "sts.amazonaws.com" },
            { for k, v in s.claims : "token.actions.githubusercontent.com:${k}" => v }
          )
        }
      } if length(s.subs) > 0
    ]
  })
}

resource "aws_iam_role_policy" "invoke_lambda_with_oidc" {
  name = "InvokeLambdaWithOIDC"
  role = aws_iam_role.oidc_role.id

  policy = jsonencode({
    Version = "2012-10-17",
    Statement = [
      {
        Effect   = "Allow",
        Action   = "lambda:InvokeFunction",
        Resource = "arn:aws:lambda:*:${data.aws_caller_identity.current.account_id}:function:infraweave-api-${var.infraweave_env}"
      }
    ]
  })
}
