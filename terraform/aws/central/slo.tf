// CloudWatch Application Signals SLOs for the central account's services.
//
// There is no native AWS provider resource for these — AWS::ApplicationSignals::
// ServiceLevelObjective is reachable only through Cloud Control. The type is
// FULLY_MUTABLE and only `Name` is create-only, so targets and thresholds can be
// tightened in place; renaming an SLO is what forces replacement.
//
// Each SLO is created in the account that owns the service. The observability
// sink already shares AWS::ApplicationSignals::ServiceLevelObjective, so SLOs
// defined in the workload accounts surface in this account's Application Signals
// view without being defined here.
//
// The SLIs are defined over CloudWatch metrics rather than by KeyAttributes.
// A KeyAttributes SLI names a *discovered* Application Signals service, and
// Application Signals rejects the create outright if that service has not
// reported yet:
//
//   Unable to find service data for service ARN:
//   arn:aws:cloudwatch:...:service/internal-api-<hash>
//
// Discovery is per account *and* per region, so whether an apply succeeds depends
// on which functions happened to have been invoked recently — a secondary region
// with an idle API never converges at all. Naming metrics directly removes that
// dependency: CloudWatch does not require a metric to exist before an SLO
// references it, so a brand new account applies cleanly on the first attempt.
//
// The cost is that these are not linked to the discovered service entity, so they
// appear in the SLO list rather than on each service's page.
//
// AWS/Lambda is used rather than the ApplicationSignals namespace because it also
// survives the failure worth catching most: a process that dies before it can
// initialize tracing emits no spans at all, but Lambda still records the
// invocation and its error.

locals {
  // Availability as a percentage of invocations that did not error. Periods with
  // no invocations divide by zero and yield no data, which is what we want — an
  // idle function is neither meeting nor missing its objective.
  //
  // The attainment goals are deliberately loose: at the time of writing there is
  // well under a day of data, so these are placeholders chosen to not page
  // anyone, not numbers derived from observed behaviour. Tightening one is a
  // single-value change here.
  //
  // gitops-processor and gitops-validator are deliberately absent. They publish
  // no ApplicationSignals metrics, and their Lambda-level error rate would report
  // on webhook plumbing rather than on anything the service promises.
  availability_slos = {
    "central-api" = {
      function    = "infraweave-central-api-${var.environment}"
      description = "Successful invocations of the central API"
    }
    "api" = {
      function    = "infraweave-api-${var.environment}"
      description = "Successful invocations of the project API"
    }
    // Scheduled drift detection: how long a run takes depends on how many
    // deployments are due, so it has no latency objective.
    "reconciler" = {
      function    = "infraweave-reconciler-${var.environment}"
      description = "Successful reconciler runs"
    }
  }
}

resource "aws_cloudcontrolapi_resource" "availability" {
  for_each = var.enable_service_level_objectives ? local.availability_slos : {}

  // Application Signals SLOs are regional, so each has to be created in the same
  // region as the metric it names.
  region    = var.region
  type_name = "AWS::ApplicationSignals::ServiceLevelObjective"

  desired_state = jsonencode({
    Name        = "infraweave-${var.environment}-${each.key}-availability"
    Description = each.value.description

    Sli = {
      SliMetric = {
        MetricDataQueries = [
          {
            Id = "errors"
            MetricStat = {
              Metric = {
                Namespace  = "AWS/Lambda"
                MetricName = "Errors"
                Dimensions = [{ Name = "FunctionName", Value = each.value.function }]
              }
              Period = 60
              Stat   = "Sum"
            }
            ReturnData = false
          },
          {
            Id = "invocations"
            MetricStat = {
              Metric = {
                Namespace  = "AWS/Lambda"
                MetricName = "Invocations"
                Dimensions = [{ Name = "FunctionName", Value = each.value.function }]
              }
              Period = 60
              Stat   = "Sum"
            }
            ReturnData = false
          },
          {
            Id         = "availability"
            Expression = "100*(1-errors/invocations)"
            ReturnData = true
          },
        ]
      }
      MetricThreshold    = var.slo_availability_threshold
      ComparisonOperator = "GreaterThanOrEqualTo"
    }

    Goal = {
      AttainmentGoal   = var.slo_availability_attainment
      WarningThreshold = var.slo_availability_warning
      Interval = {
        RollingInterval = {
          DurationUnit = "DAY"
          Duration     = 28
        }
      }
    }
  })
}

// Latency is measured at p90 rather than p99 on purpose. Over the first 24h the
// central API sat at p50=145ms and p90=201ms, but p99=6458ms — that tail is
// Lambda cold starts, not a regression in the handler. A p99 objective would burn
// its entire error budget on scaling events and teach everyone to ignore it, so
// the objective covers the warm path and cold starts are left to the separate
// concern they are.
//
// AWS/Lambda Duration measures the handler, so unlike the ApplicationSignals
// Latency metric it excludes the runtime's own init. That suits an objective
// aimed at the warm path.
resource "aws_cloudcontrolapi_resource" "central_api_latency" {
  count = var.enable_service_level_objectives ? 1 : 0

  region    = var.region
  type_name = "AWS::ApplicationSignals::ServiceLevelObjective"

  desired_state = jsonencode({
    Name        = "infraweave-${var.environment}-central-api-latency"
    Description = "Central API warm-path latency at p90"

    Sli = {
      SliMetric = {
        MetricDataQueries = [
          {
            Id = "duration"
            MetricStat = {
              Metric = {
                Namespace  = "AWS/Lambda"
                MetricName = "Duration"
                Dimensions = [{
                  Name  = "FunctionName"
                  Value = "infraweave-central-api-${var.environment}"
                }]
              }
              Period = 60
              Stat   = "p90"
            }
            ReturnData = true
          },
        ]
      }
      MetricThreshold    = var.slo_latency_threshold_ms
      ComparisonOperator = "LessThanOrEqualTo"
    }

    Goal = {
      AttainmentGoal   = var.slo_availability_attainment
      WarningThreshold = var.slo_availability_warning
      Interval = {
        RollingInterval = {
          DurationUnit = "DAY"
          Duration     = 28
        }
      }
    }
  })
}
