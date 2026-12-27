//! What InfraWeave's real IAM roles and policies allow, checked against the
//! Terraform in `terraform/aws` installed into floci with IAM enforcement on
//! (see `crate::harness`).
//!
//! Each test follows the internal-api Lambda's own credential chain: its role,
//! then the session-tagged central roles it assumes per request, then the roles
//! those chain into in a workload account. Workload accounts A and B stand in
//! for two tenants; nothing A's credentials reach may touch B's data.
//!
//! The roles in a workload account reach the central account too: the runner
//! task's role names the central tables and buckets directly, and their
//! resource policies alone decide, since its identity policy allows anything.
//!
//! The reconciler runs in the central account and follows the internal-api's
//! pattern with roles of its own: a central role tagged per project, then the
//! project's runner launch role.

#[cfg(test)]
mod iam_tests {
    use crate::harness::{
        aws_harness, session_credentials, AwsHarness, ENVIRONMENT, RECONCILER_ROLE, REGION,
    };
    use aws_config::SdkConfig;
    use aws_sdk_sts::error::ProvideErrorMetadata;
    use integration_tests::scaffold::is_azure;

    const WORKLOAD_ROLE: &str = "infraweave-dev-workload-assume-role-api";
    const PUBLISH_ROLE: &str = "infraweave-dev-publish-assume-role-api";
    const LAUNCH_RUNNER_ROLE: &str = "infraweave_api_execute_runner-dev";
    const READ_LOG_ROLE: &str = "infraweave_api_read_log-dev";
    /// The runner task's role in each workload account.
    const RUNNER_ROLE: &str = "ecs-infraweave-dev-service-role";
    /// The central role the reconciler assumes per project, tagged with it.
    const RECONCILER_WORKLOAD_ROLE: &str = "infraweave-dev-workload-assume-role-reconciler";
    /// The reconciler's role in each workload account before it moved to the
    /// central account.
    const FORMER_WORKLOAD_RECONCILER_ROLE: &str = "infraweave_reconciler_workload_role-dev";
    /// An account outside the Organization.
    const OUTSIDE_ACCOUNT: &str = "999999999999";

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

    type AttributeValue = aws_sdk_dynamodb::types::AttributeValue;

    /// A central table as a workload account names it: by ARN.
    fn central_table(harness: &AwsHarness, name: &str) -> String {
        format!(
            "arn:aws:dynamodb:{REGION}:{}:table/{name}",
            harness.central_account_id
        )
    }

    /// `prefix` is the table's name before `-<central account>-<region>-<env>`.
    fn central_catalog_table(harness: &AwsHarness, prefix: &str) -> String {
        central_table(
            harness,
            &format!(
                "{prefix}-{}-{REGION}-{ENVIRONMENT}",
                harness.central_account_id
            ),
        )
    }

    /// `prefix` is the bucket's name before `-<central account>-<region>-<env>`.
    fn central_bucket(harness: &AwsHarness, prefix: &str) -> String {
        format!(
            "{prefix}-{}-{REGION}-{ENVIRONMENT}",
            harness.central_account_id
        )
    }

    /// The central key's ARN: another account can't use its alias.
    async fn central_key_arn(harness: &AwsHarness) -> String {
        let kms = aws_sdk_kms::Client::new(&harness.root_config(&harness.central_account_id));
        kms.describe_key()
            .key_id(format!("alias/infraweave-{ENVIRONMENT}"))
            .send()
            .await
            .expect("Failed to describe the central key")
            .key_metadata()
            .and_then(|key| key.arn())
            .expect("The central key has no ARN")
            .to_string()
    }

    /// The runner task's credentials in `account`.
    async fn runner_session(harness: &AwsHarness, account: &str) -> SdkConfig {
        harness.service_role_config(account, RUNNER_ROLE).await
    }

    /// A key of `account`'s deployment in the region, as the runner writes it
    /// under `prefix` (`EVENT#`, `DEPLOYMENT#`, `APPLY#`).
    fn record_key(prefix: &str, account: &str) -> AttributeValue {
        AttributeValue::S(format!("{prefix}{account}::{REGION}::default::iam-harness"))
    }

    /// The runner writes the status of its own account's deployments, and
    /// nothing of B's: the central tables' policies scope it by
    /// `dynamodb:LeadingKeys` to `aws:PrincipalAccount`.
    #[tokio::test]
    async fn test_runner_writes_only_its_accounts_events_deployments_and_change_records() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let session = runner_session(&harness, &harness.workload_a).await;
        let dynamodb = aws_sdk_dynamodb::Client::new(&session);
        let (a, b) = (&harness.workload_a, &harness.workload_b);

        for (table, prefix, sort_key) in [
            ("Events", "EVENT#", "1"),
            ("Deployments", "DEPLOYMENT#", "METADATA"),
            ("ChangeRecords", "APPLY#", "iam-harness"),
        ] {
            let table_arn = central_catalog_table(&harness, table);
            let put = |account: &str| {
                dynamodb
                    .put_item()
                    .table_name(&table_arn)
                    .item("PK", record_key(prefix, account))
                    .item("SK", AttributeValue::S(sort_key.into()))
                    .send()
            };
            let query = |account: &str| {
                dynamodb
                    .query()
                    .table_name(&table_arn)
                    .key_condition_expression("PK = :pk")
                    .expression_attribute_values(":pk", record_key(prefix, account))
                    .send()
            };

            expect_allowed(&format!("write A's {prefix} in {table}"), put(a).await);
            let found = expect_allowed(&format!("query A's {prefix} in {table}"), query(a).await);
            assert_eq!(found.count(), 1, "{table}: A's write wasn't read back");
            expect_denied(&format!("write B's {prefix} in {table}"), put(b).await);
            expect_denied(&format!("query B's {prefix} in {table}"), query(b).await);
        }
    }

    /// Terraform state, its lock and the change record artifacts sit under the
    /// runner's own account.
    #[tokio::test]
    async fn test_runner_keeps_state_and_artifacts_under_its_account() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let session = runner_session(&harness, &harness.workload_a).await;
        let s3 = s3(&session);
        let (a, b) = (&harness.workload_a, &harness.workload_b);
        let state_bucket = central_bucket(&harness, "tf-state");
        let state_key = |account: &str| format!("{account}/default/iam-harness/terraform.tfstate");

        for (bucket, key) in [
            (state_bucket.clone(), state_key as fn(&str) -> String),
            (
                central_bucket(&harness, "tf-change-records"),
                |account: &str| format!("{account}/iam-harness/apply.json"),
            ),
        ] {
            let put = |account: &str| {
                s3.put_object()
                    .bucket(&bucket)
                    .key(key(account))
                    .body(aws_sdk_s3::primitives::ByteStream::from_static(b"{}"))
                    .send()
            };
            let get = |account: &str| s3.get_object().bucket(&bucket).key(key(account)).send();

            expect_allowed(&format!("write {}", key(a)), put(a).await);
            expect_allowed(&format!("read {}", key(a)), get(a).await);
            expect_denied(&format!("write {}", key(b)), put(b).await);
        }

        // The S3 backend's lock: <bucket>/<state key>.
        let dynamodb = aws_sdk_dynamodb::Client::new(&session);
        let locks = central_table(
            &harness,
            &format!("TerraformStateDynamoDBLocks-{REGION}-{ENVIRONMENT}"),
        );
        let lock = |account: &str| {
            dynamodb
                .put_item()
                .table_name(&locks)
                .item(
                    "LockID",
                    AttributeValue::S(format!("{state_bucket}/{}", state_key(account))),
                )
                .send()
        };
        expect_allowed("lock A's state", lock(a).await);
        expect_denied("lock B's state", lock(b).await);
    }

    /// The runner reads the catalog it runs from (modules, policies,
    /// providers, config) and can't change it.
    #[tokio::test]
    async fn test_runner_reads_the_catalog_but_cannot_change_it() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let session = runner_session(&harness, &harness.workload_a).await;

        let dynamodb = aws_sdk_dynamodb::Client::new(&session);
        for table in ["Modules", "Policies", "Config"] {
            let table_arn = central_catalog_table(&harness, table);
            expect_allowed(
                &format!("read {table}"),
                dynamodb
                    .get_item()
                    .table_name(&table_arn)
                    .key("PK", AttributeValue::S("MODULE#stable::iam-harness".into()))
                    .key("SK", AttributeValue::S("VERSION#0.0.1".into()))
                    .send()
                    .await,
            );
            expect_denied(
                &format!("write {table}"),
                dynamodb
                    .put_item()
                    .table_name(&table_arn)
                    .item("PK", AttributeValue::S("MODULE#stable::iam-harness".into()))
                    .item("SK", AttributeValue::S("VERSION#0.0.1".into()))
                    .send()
                    .await,
            );
        }

        let s3 = s3(&session);
        for prefix in ["tf-modules", "tf-policies", "tf-providers"] {
            let bucket = central_bucket(&harness, prefix);
            expect_allowed(
                &format!("list {bucket}"),
                s3.list_objects_v2().bucket(&bucket).send().await,
            );
            expect_denied(
                &format!("write to {bucket}"),
                s3.put_object()
                    .bucket(&bucket)
                    .key("iam-harness/artifact.zip")
                    .body(aws_sdk_s3::primitives::ByteStream::from_static(b"zip"))
                    .send()
                    .await,
            );
        }
    }

    /// A role of the runner's name in an account outside the Organization gets
    /// nothing: every grant to it is conditioned on `aws:PrincipalOrgID`.
    #[tokio::test]
    async fn test_a_runner_role_outside_the_organization_is_refused() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let iam = aws_sdk_iam::Client::new(&harness.root_config(OUTSIDE_ACCOUNT));
        let created = iam
            .create_role()
            .role_name(RUNNER_ROLE)
            .assume_role_policy_document(
                serde_json::json!({
                    "Version": "2012-10-17",
                    "Statement": [{
                        "Effect": "Allow",
                        "Principal": { "Service": "ecs-tasks.amazonaws.com" },
                        "Action": "sts:AssumeRole",
                    }],
                })
                .to_string(),
            )
            .send()
            .await;
        if let Err(e) = created {
            assert_eq!(
                e.code(),
                Some("EntityAlreadyExists"),
                "Failed to create the outside runner role: {e:?}"
            );
        }
        // As in a workload account: its own policies allow anything.
        iam.put_role_policy()
            .role_name(RUNNER_ROLE)
            .policy_name("everything")
            .policy_document(
                serde_json::json!({
                    "Version": "2012-10-17",
                    "Statement": [{ "Effect": "Allow", "Action": "*", "Resource": "*" }],
                })
                .to_string(),
            )
            .send()
            .await
            .expect("Failed to give the outside runner role its policy");
        let session = runner_session(&harness, OUTSIDE_ACCOUNT).await;

        let dynamodb = aws_sdk_dynamodb::Client::new(&session);
        expect_denied(
            "write its own event",
            dynamodb
                .put_item()
                .table_name(central_catalog_table(&harness, "Events"))
                .item("PK", record_key("EVENT#", OUTSIDE_ACCOUNT))
                .item("SK", AttributeValue::S("1".into()))
                .send()
                .await,
        );
        expect_denied(
            "read the module catalog",
            dynamodb
                .query()
                .table_name(central_catalog_table(&harness, "Modules"))
                .key_condition_expression("PK = :pk")
                .expression_attribute_values(
                    ":pk",
                    AttributeValue::S("MODULE#stable::s3bucket".into()),
                )
                .send()
                .await,
        );

        let s3 = s3(&session);
        expect_denied(
            "write state under its own account",
            s3.put_object()
                .bucket(central_bucket(&harness, "tf-state"))
                .key(format!(
                    "{OUTSIDE_ACCOUNT}/default/iam-harness/terraform.tfstate"
                ))
                .body(aws_sdk_s3::primitives::ByteStream::from_static(b"{}"))
                .send()
                .await,
        );
        expect_denied(
            "list the modules bucket",
            s3.list_objects_v2()
                .bucket(central_bucket(&harness, "tf-modules"))
                .send()
                .await,
        );

        let kms = aws_sdk_kms::Client::new(&session);
        let key = central_key_arn(&harness).await;
        expect_denied(
            "make a data key with the central key",
            kms.generate_data_key()
                .key_id(&key)
                .key_spec(aws_sdk_kms::types::DataKeySpec::Aes256)
                .send()
                .await,
        );
        expect_denied(
            "describe the central key",
            kms.describe_key().key_id(&key).send().await,
        );
    }

    /// The reconciler tags its central workload role session with a member
    /// account, and nothing else; tagged with A, the session reaches A's
    /// deployments and A's runner launch role, and none of B's deployments.
    #[tokio::test]
    async fn test_reconciler_acts_for_one_project_at_a_time() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let reconciler = harness
            .service_role_config(&harness.central_account_id, RECONCILER_ROLE)
            .await;
        let role = harness.role_arn(&harness.central_account_id, RECONCILER_WORKLOAD_ROLE);
        let (a, b) = (&harness.workload_a, &harness.workload_b);
        let chain = |tags: Vec<(&'static str, String)>| {
            let (harness, reconciler, role) = (&harness, &reconciler, &role);
            async move {
                let tags: Vec<(&str, &str)> = tags.iter().map(|(k, v)| (*k, v.as_str())).collect();
                assume(harness, reconciler, role, "infraweave-workload", &tags).await
            }
        };

        expect_denied("assume it untagged", chain(vec![]).await);
        expect_denied(
            "assume it tagged with an account outside the Organization",
            chain(vec![("WorkloadAccount", OUTSIDE_ACCOUNT.to_string())]).await,
        );
        expect_denied(
            "assume it with an extra session tag",
            chain(vec![
                ("WorkloadAccount", a.clone()),
                ("Extra", "1".to_string()),
            ])
            .await,
        );
        let session = expect_allowed(
            "assume it tagged with A",
            chain(vec![("WorkloadAccount", a.clone())]).await,
        );

        let table = deployments_table(&harness);
        let query = |config: &SdkConfig, account: &str| {
            aws_sdk_dynamodb::Client::new(config)
                .query()
                .table_name(&table)
                .key_condition_expression("PK = :pk")
                .expression_attribute_values(":pk", record_key("DEPLOYMENT#", account))
                .send()
        };
        // What the reconciler asks of each project: its due deployments.
        let due = |account: &str| {
            aws_sdk_dynamodb::Client::new(&session)
                .query()
                .table_name(&table)
                .index_name("DriftCheckIndex")
                .key_condition_expression(
                    "deleted_SK_base = :base AND next_drift_check_epoch BETWEEN :start AND :now",
                )
                .expression_attribute_values(
                    ":base",
                    AttributeValue::S(format!("0|METADATA#{account}::{REGION}")),
                )
                .expression_attribute_values(":start", AttributeValue::N("0".into()))
                .expression_attribute_values(":now", AttributeValue::N(i64::MAX.to_string()))
                .send()
        };
        expect_allowed("query A's due deployments", due(a).await);
        expect_denied("query B's due deployments", due(b).await);
        expect_allowed("query A's deployments", query(&session, a).await);
        expect_denied("query B's deployments", query(&session, b).await);
        expect_denied(
            "query A's deployments as the reconciler itself",
            query(&reconciler, a).await,
        );

        expect_allowed(
            "assume A's runner launch role",
            assume(
                &harness,
                &session,
                &harness.role_arn(a, LAUNCH_RUNNER_ROLE),
                "CentralApiLaunchRunnerSession",
                &[],
            )
            .await,
        );
    }

    /// The reconciler no longer runs in the workload accounts: a role there of
    /// its former name gets no central reconciler session, even for its own
    /// account and with every permission of its own.
    #[tokio::test]
    async fn test_a_workload_account_reconciler_is_refused() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let iam = aws_sdk_iam::Client::new(&harness.root_config(&harness.workload_a));
        let created = iam
            .create_role()
            .role_name(FORMER_WORKLOAD_RECONCILER_ROLE)
            .assume_role_policy_document(
                serde_json::json!({
                    "Version": "2012-10-17",
                    "Statement": [{
                        "Effect": "Allow",
                        "Principal": { "Service": "lambda.amazonaws.com" },
                        "Action": "sts:AssumeRole",
                    }],
                })
                .to_string(),
            )
            .send()
            .await;
        if let Err(e) = created {
            assert_eq!(
                e.code(),
                Some("EntityAlreadyExists"),
                "Failed to create the former reconciler role: {e:?}"
            );
        }
        iam.put_role_policy()
            .role_name(FORMER_WORKLOAD_RECONCILER_ROLE)
            .policy_name("everything")
            .policy_document(
                serde_json::json!({
                    "Version": "2012-10-17",
                    "Statement": [{ "Effect": "Allow", "Action": "*", "Resource": "*" }],
                })
                .to_string(),
            )
            .send()
            .await
            .expect("Failed to give the former reconciler role its policy");
        let former = harness
            .service_role_config(&harness.workload_a, FORMER_WORKLOAD_RECONCILER_ROLE)
            .await;

        expect_denied(
            "assume the central reconciler role tagged with its own account",
            assume(
                &harness,
                &former,
                &harness.role_arn(&harness.central_account_id, RECONCILER_WORKLOAD_ROLE),
                "infraweave-reconciler",
                &[("WorkloadAccount", &harness.workload_a)],
            )
            .await,
        );
    }

    /// The tables and the state bucket are encrypted with the central key: the
    /// runner uses it through the key policy, and can't manage it or hand it
    /// on.
    #[tokio::test]
    async fn test_runner_uses_the_central_key_but_cannot_manage_it() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let session = runner_session(&harness, &harness.workload_a).await;
        let kms = aws_sdk_kms::Client::new(&session);
        let key = central_key_arn(&harness).await;

        expect_allowed(
            "describe the central key",
            kms.describe_key().key_id(&key).send().await,
        );
        let data_key = expect_allowed(
            "make a data key with the central key",
            kms.generate_data_key()
                .key_id(&key)
                .key_spec(aws_sdk_kms::types::DataKeySpec::Aes256)
                .send()
                .await,
        );
        let blob = data_key
            .ciphertext_blob()
            .expect("The data key has no ciphertext")
            .clone();
        let decrypted = expect_allowed(
            "decrypt the data key",
            kms.decrypt()
                .key_id(&key)
                .ciphertext_blob(blob)
                .send()
                .await,
        );
        assert_eq!(
            decrypted.plaintext().map(|p| p.as_ref().to_vec()),
            data_key.plaintext().map(|p| p.as_ref().to_vec()),
            "The data key didn't decrypt to itself"
        );

        // Calls AWS serves across accounts that the key policy doesn't grant the runner.
        expect_denied(
            "list the key's grants",
            kms.list_grants().key_id(&key).send().await,
        );
        expect_denied(
            "grant the key to itself",
            kms.create_grant()
                .key_id(&key)
                .grantee_principal(harness.role_arn(&harness.workload_a, RUNNER_ROLE))
                .operations(aws_sdk_kms::types::GrantOperation::Decrypt)
                .send()
                .await,
        );
    }
}
