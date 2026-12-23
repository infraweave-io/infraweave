//! What InfraWeave's real IAM roles and policies allow, checked against the
//! Terraform in `terraform/aws` installed into floci with IAM enforcement on
//! (see `crate::harness`).
//!
//! Each test follows the internal-api Lambda's own credential chain: its role,
//! then the session-tagged central roles it assumes per request, then the roles
//! those chain into in a workload account. Workload accounts A and B stand in
//! for two tenants; nothing A's credentials reach may touch B's data.

#[cfg(test)]
mod iam_tests {
    use crate::harness::{aws_harness, session_credentials, AwsHarness, ENVIRONMENT, REGION};
    use aws_config::SdkConfig;
    use aws_sdk_sts::error::ProvideErrorMetadata;
    use integration_tests::scaffold::is_azure;

    const WORKLOAD_ROLE: &str = "infraweave-dev-workload-assume-role-api";
    const PUBLISH_ROLE: &str = "infraweave-dev-publish-assume-role-api";
    const LAUNCH_RUNNER_ROLE: &str = "infraweave_api_execute_runner-dev";
    const READ_LOG_ROLE: &str = "infraweave_api_read_log-dev";

    /// The harness installs AWS infrastructure only; nothing to check on Azure.
    fn skip() -> bool {
        if is_azure() {
            println!("Skipping: the IAM harness covers the AWS install only");
            return true;
        }
        false
    }

    /// Fails unless `result` is an authorization failure, so a request that
    /// errors for any other reason can't pass as denied.
    fn expect_denied<T, E: ProvideErrorMetadata + std::fmt::Debug>(
        what: &str,
        result: Result<T, E>,
    ) {
        match result {
            Ok(_) => panic!("{what}: expected access denied, but it was allowed"),
            Err(e) => {
                let code = e.code().unwrap_or_default();
                assert!(
                    matches!(code, "AccessDenied" | "AccessDeniedException"),
                    "{what}: expected access denied, got {code:?}: {e:?}"
                );
            }
        }
    }

    fn expect_allowed<T, E: std::fmt::Debug>(what: &str, result: Result<T, E>) -> T {
        result.unwrap_or_else(|e| panic!("{what}: expected it to be allowed, got {e:?}"))
    }

    type AssumeRoleError =
        aws_sdk_sts::error::SdkError<aws_sdk_sts::operation::assume_role::AssumeRoleError>;

    // The SDK's own error, kept whole so expect_denied can read its code.
    #[allow(clippy::result_large_err)]
    async fn assume(
        harness: &AwsHarness,
        from: &SdkConfig,
        role_arn: &str,
        session_name: &str,
        tags: &[(&str, &str)],
    ) -> Result<SdkConfig, AssumeRoleError> {
        let mut request = aws_sdk_sts::Client::new(from)
            .assume_role()
            .role_arn(role_arn)
            .role_session_name(session_name);
        for (key, value) in tags {
            request = request.tags(
                aws_sdk_sts::types::Tag::builder()
                    .key(*key)
                    .value(*value)
                    .build()
                    .unwrap(),
            );
        }
        let response = request.send().await?;
        Ok(harness.config(session_credentials(response.credentials())))
    }

    /// A session of the central workload role tagged for `account`, as
    /// internal-api's `with_workload_account` makes for each request.
    async fn workload_session(harness: &AwsHarness, account: &str) -> SdkConfig {
        let api = harness.api_role_config().await;
        expect_allowed(
            &format!("API role assumes the workload role for {account}"),
            assume(
                harness,
                &api,
                &harness.role_arn(&harness.central_account_id, WORKLOAD_ROLE),
                "infraweave-workload",
                &[("WorkloadAccount", account)],
            )
            .await,
        )
    }

    fn deployments_table(harness: &AwsHarness) -> String {
        format!(
            "Deployments-{}-{REGION}-{ENVIRONMENT}",
            harness.central_account_id
        )
    }

    fn s3(config: &SdkConfig) -> aws_sdk_s3::Client {
        aws_sdk_s3::Client::from_conf(
            aws_sdk_s3::config::Builder::from(config)
                .force_path_style(true)
                .build(),
        )
    }

    #[tokio::test]
    async fn test_workload_session_requires_a_member_account_tag() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let api = harness.api_role_config().await;
        let role = harness.role_arn(&harness.central_account_id, WORKLOAD_ROLE);

        expect_denied(
            "no WorkloadAccount tag",
            assume(&harness, &api, &role, "infraweave-workload", &[]).await,
        );
        expect_denied(
            "WorkloadAccount of an account outside the Organization",
            assume(
                &harness,
                &api,
                &role,
                "infraweave-workload",
                &[("WorkloadAccount", "999999999999")],
            )
            .await,
        );
        expect_denied(
            "an extra session tag",
            assume(
                &harness,
                &api,
                &role,
                "infraweave-workload",
                &[("WorkloadAccount", &harness.workload_a), ("Extra", "1")],
            )
            .await,
        );
        expect_allowed(
            "WorkloadAccount of a member account",
            assume(
                &harness,
                &api,
                &role,
                "infraweave-workload",
                &[("WorkloadAccount", &harness.workload_a)],
            )
            .await,
        );
    }

    #[tokio::test]
    async fn test_workload_session_reaches_only_its_accounts_deployments() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let session = workload_session(&harness, &harness.workload_a).await;
        let dynamodb = aws_sdk_dynamodb::Client::new(&session);
        let table = deployments_table(&harness);
        let key = |account: &str| {
            aws_sdk_dynamodb::types::AttributeValue::S(format!(
                "DEPLOYMENT#{account}::{REGION}::default::iam-harness"
            ))
        };
        let put = |account: &str| {
            dynamodb
                .put_item()
                .table_name(&table)
                .item("PK", key(account))
                .item(
                    "SK",
                    aws_sdk_dynamodb::types::AttributeValue::S("METADATA".into()),
                )
                .send()
        };
        let query = |account: &str| {
            dynamodb
                .query()
                .table_name(&table)
                .key_condition_expression("PK = :pk")
                .expression_attribute_values(":pk", key(account))
                .send()
        };

        expect_allowed("write a deployment of A", put(&harness.workload_a).await);
        expect_allowed("query A's deployments", query(&harness.workload_a).await);
        expect_denied("write a deployment of B", put(&harness.workload_b).await);
        expect_denied("query B's deployments", query(&harness.workload_b).await);
    }

    #[tokio::test]
    async fn test_workload_session_reaches_only_its_accounts_change_records() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let session = workload_session(&harness, &harness.workload_a).await;
        let s3 = s3(&session);
        let bucket = format!(
            "tf-change-records-{}-{REGION}-{ENVIRONMENT}",
            harness.central_account_id
        );
        let put = |account: &str| {
            s3.put_object()
                .bucket(&bucket)
                .key(format!("{account}/iam-harness/record.json"))
                .body(aws_sdk_s3::primitives::ByteStream::from_static(b"{}"))
                .send()
        };

        expect_allowed(
            "write a change record under A/",
            put(&harness.workload_a).await,
        );
        expect_denied(
            "write a change record under B/",
            put(&harness.workload_b).await,
        );
    }

    #[tokio::test]
    async fn test_runner_launch_role_starts_only_the_runner_task() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let session = workload_session(&harness, &harness.workload_a).await;
        let launcher = expect_allowed(
            "assume A's runner launch role",
            assume(
                &harness,
                &session,
                &harness.role_arn(&harness.workload_a, LAUNCH_RUNNER_ROLE),
                "CentralApiLaunchRunnerSession",
                &[],
            )
            .await,
        );

        // The same SSM lookups start_runner_cross_account makes.
        let ssm = aws_sdk_ssm::Client::new(&launcher);
        let parameter = |name: &str| {
            let name = format!("/infraweave/{REGION}/{ENVIRONMENT}/{name}");
            let ssm = &ssm;
            async move {
                let response = expect_allowed(
                    &format!("read SSM parameter {name}"),
                    ssm.get_parameter().name(&name).send().await,
                );
                response
                    .parameter()
                    .and_then(|p| p.value())
                    .unwrap()
                    .to_string()
            }
        };
        let cluster = parameter("workload_ecs_cluster_name").await;
        let subnets = parameter("workload_ecs_subnet_id").await;
        let security_groups = parameter("workload_ecs_security_group").await;
        let split = |value: &str| value.split(',').map(|s| s.trim().to_string()).collect();

        let ecs = aws_sdk_ecs::Client::new(&launcher);
        let run_task = |task_definition: &str| {
            ecs.run_task()
                .cluster(&cluster)
                .task_definition(task_definition)
                .launch_type(aws_sdk_ecs::types::LaunchType::Fargate)
                .network_configuration(
                    aws_sdk_ecs::types::NetworkConfiguration::builder()
                        .awsvpc_configuration(
                            aws_sdk_ecs::types::AwsVpcConfiguration::builder()
                                .set_subnets(Some(split(&subnets)))
                                .set_security_groups(Some(split(&security_groups)))
                                .assign_public_ip(aws_sdk_ecs::types::AssignPublicIp::Enabled)
                                .build()
                                .unwrap(),
                        )
                        .build(),
                )
                .send()
        };

        // Includes iam:PassRole for the task and execution roles.
        let launched = expect_allowed(
            "run the runner task",
            run_task(&format!("infraweave-runner-{ENVIRONMENT}")).await,
        );
        assert_eq!(launched.tasks().len(), 1, "RunTask started no task");
        expect_denied(
            "run another task definition",
            run_task("not-the-runner").await,
        );
    }

    #[tokio::test]
    async fn test_workload_session_cannot_launch_runners_in_another_account() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let session = workload_session(&harness, &harness.workload_a).await;
        expect_denied(
            "A's session assumes B's runner launch role",
            assume(
                &harness,
                &session,
                &harness.role_arn(&harness.workload_b, LAUNCH_RUNNER_ROLE),
                "CentralApiLaunchRunnerSession",
                &[],
            )
            .await,
        );
    }

    /// `get_job_status_cross_account` assumes the log read role as the Lambda's
    /// own role, outside any workload session.
    #[tokio::test]
    async fn test_job_status_role_is_assumed_by_the_api_role_only() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let role = harness.role_arn(&harness.workload_a, READ_LOG_ROLE);

        let api = harness.api_role_config().await;
        expect_allowed(
            "the API role assumes the log read role",
            assume(&harness, &api, &role, "infraweave-job-status-check", &[]).await,
        );
        let session = workload_session(&harness, &harness.workload_a).await;
        expect_denied(
            "a workload session assumes the log read role",
            assume(
                &harness,
                &session,
                &role,
                "infraweave-job-status-check",
                &[],
            )
            .await,
        );
    }

    #[tokio::test]
    async fn test_publish_session_writes_only_its_own_module() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let api = harness.api_role_config().await;
        let session = expect_allowed(
            "assume the publish role for module s3bucket on stable",
            assume(
                &harness,
                &api,
                &harness.role_arn(&harness.central_account_id, PUBLISH_ROLE),
                "infraweave-publish",
                &[
                    ("PublishType", "module"),
                    ("PublishName", "s3bucket"),
                    ("PublishTrack", "stable"),
                ],
            )
            .await,
        );

        let dynamodb = aws_sdk_dynamodb::Client::new(&session);
        let table = format!(
            "Modules-{}-{REGION}-{ENVIRONMENT}",
            harness.central_account_id
        );
        let put = |pk: &str| {
            dynamodb
                .put_item()
                .table_name(&table)
                .item("PK", aws_sdk_dynamodb::types::AttributeValue::S(pk.into()))
                .item(
                    "SK",
                    aws_sdk_dynamodb::types::AttributeValue::S("VERSION#iam-harness".into()),
                )
                .send()
        };
        expect_allowed(
            "write MODULE#stable::s3bucket",
            put("MODULE#stable::s3bucket").await,
        );
        expect_denied(
            "write another module",
            put("MODULE#stable::othermodule").await,
        );
        expect_denied("write to another track", put("MODULE#dev::s3bucket").await);

        let s3 = s3(&session);
        let bucket = format!(
            "tf-modules-{}-{REGION}-{ENVIRONMENT}",
            harness.central_account_id
        );
        let upload = |key: &str| {
            s3.put_object()
                .bucket(&bucket)
                .key(key)
                .body(aws_sdk_s3::primitives::ByteStream::from_static(b"zip"))
                .send()
        };
        expect_allowed(
            "upload under s3bucket/",
            upload("s3bucket/iam-harness.zip").await,
        );
        expect_denied(
            "upload under othermodule/",
            upload("othermodule/iam-harness.zip").await,
        );
    }
}
