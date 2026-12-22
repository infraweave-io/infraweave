# WAF for the CloudFront distribution. A CLOUDFRONT-scoped Web ACL MUST live in
# us-east-1, so every resource here pins region = "us-east-1" (AWS provider v6
# per-resource region) rather than requiring the caller to pass a separate
# us-east-1 aliased provider.
#
# Default action is block; only requests from waf_allowed_ip_cidrs are allowed
# through (after the AWS managed protections), plus /api/* requests from
# waf_ci_allowed_ip_cidrs that carry a valid x-infraweave-ci header. Toggle with
# enable_waf.

locals {
  waf_api_body_rules_to_count = [
    "SizeRestrictions_BODY",
    "CrossSiteScripting_BODY",
    "GenericLFI_BODY",
    "GenericRFI_BODY",
    "EC2MetaDataSSRF_BODY",
  ]

  # Whether any header value is set is not secret; count cannot take sensitive values.
  enable_waf_ci = var.enable_waf && length(var.waf_ci_allowed_ip_cidrs) > 0 && nonsensitive(length(var.waf_ci_header_values) > 0)
}

resource "aws_wafv2_ip_set" "frontend_allowlist" {
  count  = var.enable_waf ? 1 : 0
  region = "us-east-1"

  name               = "infraweave-frontend-allowlist-${var.environment}"
  description        = "Allowed source IPs for the InfraWeave frontend - ${var.environment}"
  scope              = "CLOUDFRONT"
  ip_address_version = "IPV4"
  addresses          = var.waf_allowed_ip_cidrs
}

# CI runners (e.g. GitHub-hosted Actions) whose egress IPs are too many and too
# shared for the allowlist above. Only allowed together with the CI header.
resource "aws_wafv2_ip_set" "ci_allowlist" {
  count  = local.enable_waf_ci ? 1 : 0
  region = "us-east-1"

  name               = "infraweave-frontend-ci-${var.environment}"
  description        = "CI runner source IPs for the InfraWeave API - ${var.environment}"
  scope              = "CLOUDFRONT"
  ip_address_version = "IPV4"
  addresses          = var.waf_ci_allowed_ip_cidrs
}

# Accepted x-infraweave-ci values. More than one only while rotating.
resource "aws_wafv2_regex_pattern_set" "ci_header" {
  count  = local.enable_waf_ci ? 1 : 0
  region = "us-east-1"

  name        = "infraweave-frontend-ci-header-${var.environment}"
  description = "Accepted x-infraweave-ci header values - ${var.environment}"
  scope       = "CLOUDFRONT"

  dynamic "regular_expression" {
    for_each = var.waf_ci_header_values

    content {
      # Values are validated to [A-Za-z0-9_-], so they need no escaping.
      regex_string = "^${regular_expression.value}$"
    }
  }
}

resource "aws_wafv2_web_acl" "frontend" {
  count  = var.enable_waf ? 1 : 0
  region = "us-east-1"

  name        = "infraweave-frontend-${var.environment}"
  description = "WAF for the InfraWeave frontend CloudFront distribution - ${var.environment}"
  scope       = "CLOUDFRONT"

  # Deny by default; only the allowlist rule lets traffic through.
  default_action {
    block {}
  }

  rule {
    name     = "AWSManagedRulesCommonRuleSet"
    priority = 1

    override_action {
      none {}
    }

    statement {
      managed_rule_group_statement {
        name        = "AWSManagedRulesCommonRuleSet"
        vendor_name = "AWS"

        # API bodies (chat transcripts, claims) exceed the 8 KB limit and trip the
        # body rules, so count them instead of blocking when the API is proxied.
        dynamic "rule_action_override" {
          for_each = var.enable_api_proxy ? local.waf_api_body_rules_to_count : []

          content {
            name = rule_action_override.value

            action_to_use {
              count {}
            }
          }
        }
      }
    }

    visibility_config {
      cloudwatch_metrics_enabled = true
      metric_name                = "AWSManagedRulesCommonRuleSet"
      sampled_requests_enabled   = true
    }
  }

  rule {
    name     = "AWSManagedRulesKnownBadInputsRuleSet"
    priority = 2

    override_action {
      none {}
    }

    statement {
      managed_rule_group_statement {
        name        = "AWSManagedRulesKnownBadInputsRuleSet"
        vendor_name = "AWS"
      }
    }

    visibility_config {
      cloudwatch_metrics_enabled = true
      metric_name                = "AWSManagedRulesKnownBadInputsRuleSet"
      sampled_requests_enabled   = true
    }
  }

  # Per token on /api/*, not per IP: users share a few VPN egress IPs, and page
  # loads fetch many static files. Requests without an Authorization header are
  # not counted. Before the allowlist rule, whose allow would end evaluation.
  rule {
    name     = "RateLimitPerToken"
    priority = 5

    action {
      block {}
    }

    statement {
      rate_based_statement {
        limit                 = var.waf_rate_limit
        evaluation_window_sec = 300
        aggregate_key_type    = "CUSTOM_KEYS"

        custom_key {
          header {
            name = "authorization"

            text_transformation {
              priority = 0
              type     = "NONE"
            }
          }
        }

        scope_down_statement {
          byte_match_statement {
            search_string         = "/api/"
            positional_constraint = "STARTS_WITH"

            field_to_match {
              uri_path {}
            }

            text_transformation {
              priority = 0
              type     = "NONE"
            }
          }
        }
      }
    }

    visibility_config {
      cloudwatch_metrics_enabled = true
      metric_name                = "RateLimitPerToken"
      sampled_requests_enabled   = true
    }
  }

  # CI jobs: a CI runner IP AND the shared x-infraweave-ci header, on /api/* only.
  # This only filters noise; the API's own auth (OIDC exchange, JWT authorizer,
  # route scopes) still decides. After the managed rule sets and rate limit.
  dynamic "rule" {
    for_each = local.enable_waf_ci ? [1] : []

    content {
      name     = "AllowCIRunners"
      priority = 8

      action {
        allow {}
      }

      statement {
        and_statement {
          statement {
            ip_set_reference_statement {
              arn = aws_wafv2_ip_set.ci_allowlist[0].arn
            }
          }

          statement {
            regex_pattern_set_reference_statement {
              arn = aws_wafv2_regex_pattern_set.ci_header[0].arn

              field_to_match {
                single_header {
                  name = "x-infraweave-ci"
                }
              }

              text_transformation {
                priority = 0
                type     = "NONE"
              }
            }
          }

          statement {
            byte_match_statement {
              search_string         = "/api/"
              positional_constraint = "STARTS_WITH"

              field_to_match {
                uri_path {}
              }

              text_transformation {
                priority = 0
                type     = "NONE"
              }
            }
          }
        }
      }

      visibility_config {
        cloudwatch_metrics_enabled = true
        metric_name                = "AllowCIRunners"
        sampled_requests_enabled   = true
      }
    }
  }

  # Allow only the listed IPs. Evaluated after the managed rule sets (which only
  # block on match), so allowlisted traffic is still screened by them. Anything
  # not matched here falls through to the default block action.
  rule {
    name     = "AllowListedIPs"
    priority = 10

    action {
      allow {}
    }

    statement {
      ip_set_reference_statement {
        arn = aws_wafv2_ip_set.frontend_allowlist[0].arn
      }
    }

    visibility_config {
      cloudwatch_metrics_enabled = true
      metric_name                = "AllowListedIPs"
      sampled_requests_enabled   = true
    }
  }

  visibility_config {
    cloudwatch_metrics_enabled = true
    metric_name                = "infraweave-frontend-${var.environment}"
    sampled_requests_enabled   = true
  }
}
