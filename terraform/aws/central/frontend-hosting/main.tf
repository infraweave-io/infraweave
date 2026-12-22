# Frontend hosting: private S3 bucket + CloudFront (OAC) serving the InfraWeave
# React SPA. Production lives at the bucket root; PR previews live under
# /pr-<N>/ prefixes. A GitHub OIDC role lets CI sync assets and invalidate the
# distribution with no long-lived credentials.

terraform {
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
}

locals {
  bucket_name = "infraweave-frontend-${var.account_id}-${var.region}-${var.environment}"

  api_origin_domain      = var.enable_api_proxy ? regex("^https://([^/]+)", var.api_gateway_url)[0] : null
  api_chat_origin_domain = var.enable_api_proxy && var.api_chat_origin_url != null ? regex("^https://([^/]+)", var.api_chat_origin_url)[0] : null

  # origin_id => domain. "web-api-chat" only when chat has its own origin.
  api_origins = {
    for id, domain in { "web-api" = local.api_origin_domain, "web-api-chat" = local.api_chat_origin_domain } :
    id => domain if domain != null
  }
}

# --- S3 bucket (private; reached only via CloudFront OAC) -------------------

resource "aws_s3_bucket" "frontend" {
  bucket        = local.bucket_name
  force_destroy = var.enable_s3_force_destroy

  tags = {
    Name        = "FrontendBucket"
    Environment = var.environment
  }

  region = var.region
}

resource "aws_s3_bucket_public_access_block" "frontend" {
  bucket = aws_s3_bucket.frontend.id

  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true

  region = var.region
}

# Allow only this CloudFront distribution to read objects (OAC).
resource "aws_s3_bucket_policy" "frontend" {
  bucket = aws_s3_bucket.frontend.id

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "AllowCloudFrontOAC"
        Effect    = "Allow"
        Principal = { Service = "cloudfront.amazonaws.com" }
        Action    = "s3:GetObject"
        Resource  = "${aws_s3_bucket.frontend.arn}/*"
        Condition = {
          StringEquals = {
            "AWS:SourceArn" = aws_cloudfront_distribution.frontend.arn
          }
        }
      }
    ]
  })

  region = var.region
}

# --- CloudFront -------------------------------------------------------------

resource "aws_cloudfront_origin_access_control" "frontend" {
  name                              = "infraweave-frontend-${var.environment}"
  description                       = "OAC for the InfraWeave frontend bucket"
  origin_access_control_origin_type = "s3"
  signing_behavior                  = "always"
  signing_protocol                  = "sigv4"
}

# SPA router: rewrites extensionless paths to the matching index.html.
resource "aws_cloudfront_function" "router" {
  name    = "infraweave-frontend-router-${var.environment}"
  runtime = "cloudfront-js-2.0"
  comment = "SPA routing for InfraWeave frontend (prod root + /pr-N/ previews)"
  publish = true
  code    = file("${path.module}/cloudfront-router.js")
}

# No caching for /api/*. Authorization must be in the cache key for CloudFront to
# forward it on GET/HEAD, and cache key headers require max_ttl > 0.
#
# gzip lets CloudFront compress responses (the API Lambda can't: the HTTP API
# drops its Content-Encoding header). Not brotli: the CLI sends
# "Accept-Encoding: gzip, deflate, br, zstd" but its reqwest build has no brotli
# decoder, so a brotli response would reach it undecoded.
resource "aws_cloudfront_cache_policy" "api" {
  count = var.enable_api_proxy ? 1 : 0

  name        = "infraweave-frontend-api-${var.environment}"
  comment     = "InfraWeave web API behind the frontend distribution (${var.environment})"
  min_ttl     = 0
  default_ttl = 0
  max_ttl     = 1

  parameters_in_cache_key_and_forwarded_to_origin {
    enable_accept_encoding_gzip   = true
    enable_accept_encoding_brotli = false

    headers_config {
      header_behavior = "whitelist"
      headers {
        items = ["Authorization"]
      }
    }

    query_strings_config {
      query_string_behavior = "all"
    }

    cookies_config {
      cookie_behavior = "none"
    }
  }
}

# Security headers on the SPA's responses.
resource "aws_cloudfront_response_headers_policy" "frontend" {
  name    = "infraweave-frontend-${var.environment}"
  comment = "Security headers for the InfraWeave frontend (${var.environment})"

  security_headers_config {
    strict_transport_security {
      access_control_max_age_sec = 31536000
      include_subdomains         = false
      override                   = true
    }

    content_type_options {
      override = true
    }

    frame_options {
      frame_option = "DENY"
      override     = true
    }

    referrer_policy {
      referrer_policy = "strict-origin-when-cross-origin"
      override        = true
    }
  }
}

resource "aws_cloudfront_distribution" "frontend" {
  enabled             = true
  default_root_object = "index.html"
  comment             = "InfraWeave frontend (${var.environment})"
  price_class         = var.price_class

  aliases = [var.domain_name]

  # WAF web ACL, enforced at every CloudFront edge worldwide. The ACL object
  # must be created in us-east-1 (a CLOUDFRONT-scope requirement), but it
  # protects this global distribution everywhere. Null when disabled.
  web_acl_id = var.enable_waf ? aws_wafv2_web_acl.frontend[0].arn : null

  origin {
    domain_name              = aws_s3_bucket.frontend.bucket_regional_domain_name
    origin_id                = "frontend-s3"
    origin_access_control_id = aws_cloudfront_origin_access_control.frontend.id
  }

  default_cache_behavior {
    target_origin_id       = "frontend-s3"
    viewer_protocol_policy = "redirect-to-https"
    allowed_methods        = ["GET", "HEAD", "OPTIONS"]
    cached_methods         = ["GET", "HEAD"]
    compress               = true

    # AWS managed "CachingOptimized" policy.
    cache_policy_id = "658327ea-f89d-4fab-a63d-7e88639e58f6"

    response_headers_policy_id = aws_cloudfront_response_headers_policy.frontend.id

    function_association {
      event_type   = "viewer-request"
      function_arn = aws_cloudfront_function.router.arn
    }
  }

  # Web API under /api/*, so browser API calls get the same WAF as the frontend.
  dynamic "origin" {
    for_each = local.api_origins

    content {
      domain_name = origin.value
      origin_id   = origin.key

      custom_origin_config {
        http_port              = 80
        https_port             = 443
        origin_protocol_policy = "https-only"
        origin_ssl_protocols   = ["TLSv1.2"]

        # Above API Gateway's 30s limit, so its own error is returned, not a 504.
        origin_read_timeout = 60
      }

      # Proves to the API that the request came through this distribution (and
      # its WAF). CloudFront overwrites a viewer-sent header of the same name.
      dynamic "custom_header" {
        for_each = var.api_origin_verify_secret != null ? [var.api_origin_verify_secret] : []

        content {
          name  = "x-origin-verify"
          value = custom_header.value
        }
      }
    }
  }

  # Chat runs in one region only. Must come before /api/*: CloudFront uses the
  # first behavior whose path matches.
  dynamic "ordered_cache_behavior" {
    for_each = contains(keys(local.api_origins), "web-api-chat") ? [1] : []

    content {
      path_pattern           = "/api/v1/chat"
      target_origin_id       = "web-api-chat"
      viewer_protocol_policy = "https-only"
      allowed_methods        = ["DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PUT"]
      cached_methods         = ["GET", "HEAD"]
      compress               = true

      cache_policy_id          = aws_cloudfront_cache_policy.api[0].id
      origin_request_policy_id = var.api_forward_host_header ? "216adef6-5c7f-47e4-b989-5492eafa07d3" : "b689b0a8-53d0-40ab-baf2-68738e2966ac"
    }
  }

  dynamic "ordered_cache_behavior" {
    for_each = var.enable_api_proxy ? [1] : []

    content {
      path_pattern           = "/api/*"
      target_origin_id       = "web-api"
      viewer_protocol_policy = "https-only"
      allowed_methods        = ["DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PUT"]
      cached_methods         = ["GET", "HEAD"]
      compress               = true

      cache_policy_id = aws_cloudfront_cache_policy.api[0].id
      # AWS managed "AllViewer" when the API has a custom domain named like this
      # distribution (SigV4 signatures cover Host), else "AllViewerExceptHostHeader".
      origin_request_policy_id = var.api_forward_host_header ? "216adef6-5c7f-47e4-b989-5492eafa07d3" : "b689b0a8-53d0-40ab-baf2-68738e2966ac"
    }
  }

  viewer_certificate {
    acm_certificate_arn      = var.acm_certificate_arn
    ssl_support_method       = "sni-only"
    minimum_protocol_version = "TLSv1.2_2021"
  }

  restrictions {
    geo_restriction {
      restriction_type = "none"
    }
  }

  tags = {
    Name        = "FrontendDistribution"
    Environment = var.environment
  }
}

# --- GitHub OIDC deploy role ------------------------------------------------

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
  github_oidc_provider_arn = var.create_github_oidc_provider ? aws_iam_openid_connect_provider.github[0].arn : data.aws_iam_openid_connect_provider.github[0].arn
}

resource "aws_iam_role" "deploy" {
  name = "infraweave-frontend-deploy-${var.environment}"

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect    = "Allow"
        Principal = { Federated = local.github_oidc_provider_arn }
        Action    = "sts:AssumeRoleWithWebIdentity"
        Condition = {
          StringEquals = {
            "token.actions.githubusercontent.com:aud" = "sts.amazonaws.com"
          }
          StringLike = {
            "token.actions.githubusercontent.com:sub" = [
              for repo in var.oidc_allowed_github_repos : "repo:${repo}:*"
            ]
          }
        }
      }
    ]
  })

  tags = {
    Environment = var.environment
  }
}

resource "aws_iam_role_policy" "deploy" {
  name = "FrontendDeploy"
  role = aws_iam_role.deploy.id

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "SyncBucket"
        Effect   = "Allow"
        Action   = ["s3:PutObject", "s3:DeleteObject", "s3:GetObject"]
        Resource = "${aws_s3_bucket.frontend.arn}/*"
      },
      {
        Sid      = "ListBucket"
        Effect   = "Allow"
        Action   = ["s3:ListBucket"]
        Resource = aws_s3_bucket.frontend.arn
      },
      {
        Sid      = "InvalidateDistribution"
        Effect   = "Allow"
        Action   = ["cloudfront:CreateInvalidation"]
        Resource = aws_cloudfront_distribution.frontend.arn
      }
    ]
  })
}
