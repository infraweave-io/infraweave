//! The reconciler end to end: the Lambda built from this checkout, installed by
//! the central module and run as its schedule would run it, against floci with
//! IAM enforcement on (see `crate::harness`). It runs as its own role in the
//! central account and reaches each project through the central workload role,
//! tagged with the project's account, then that account's runner launch role.
//!
//! The deployments are made through the web API, as in `http::`. floci's ECS
//! records runner tasks without starting them, so a deployment never finishes
//! by itself: a test writes what a finished apply leaves behind, the
//! deployment's status and when its next drift check is due, as the runner
//! would. Tests read what the reconciler started from the recorded tasks and
//! the deployment it leased, not from what one run reports: any test's run
//! starts every deployment that is due. Two runs at once can both start a check
//! of the same one, so these tests run one at a time (`.config/nextest.toml`).

#[cfg(test)]
mod reconciler_tests {
    use crate::harness::{
        aws_harness, published_modules, AwsHarness, SignedIn, ENVIRONMENT as TF_ENVIRONMENT,
        REGION, RUNNER_CLUSTER,
    };
    use aws_sdk_dynamodb::types::AttributeValue;
    use aws_sdk_ecs::types::Task;
    use env_common::interface::GenericCloudHandler;
    use env_common::logic::run_claim;
    use env_defs::{get_deployment_identifier, DeploymentStatus, ExtraData, Initiator};
    use integration_tests::scaffold::is_azure;
    use serde_json::Value;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// The InfraWeave environment the tests deploy to.
    const ENVIRONMENT: &str = "default/reconciler";
    /// The lease a started plan holds its deployment for (INFRAWEAVE_DRIFT_CHECK_LEASE's default).
    const LEASE_MILLIS: i64 = 3 * 60 * 60 * 1000;

    fn skip() -> bool {
        if is_azure() {
            println!("Skipping: the harness covers the AWS install only");
            return true;
        }
        false
    }

    fn now_millis() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64
    }

    /// The s3bucket-dev claim under a name of its own, checked for drift.
    fn claim(auto_remediate: bool) -> serde_yaml::Value {
        let name = format!("reconciler-{:08x}", rand::random::<u32>());
        serde_yaml::from_str(&format!(
            r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: {name}
spec:
  region: {REGION}
  moduleVersion: 0.1.2-dev+test.10
  variables:
    bucketName: {name}
  driftDetection:
    enabled: true
    interval: 12h
    autoRemediate: {auto_remediate}
"#
        ))
        .unwrap()
    }

    /// A deployment made through the web API by a user allowed its project.
    struct Deployment {
        project: String,
        deployment_id: String,
        /// The apply's runner task.
        apply_job: String,
    }

    /// Signs in a new user allowed `project`, and applies a drift-checked claim
    /// there as them.
    async fn deploy(harness: &AwsHarness, project: &str, auto_remediate: bool) -> Deployment {
        let username = format!("reconciler-{:08x}", rand::random::<u32>());
        let user: SignedIn = harness.sign_in_new_user(&username, Some(project)).await;
        let config_dir = tempfile::tempdir().expect("Failed to create the CLI config dir");
        harness.use_cli_as(&user, config_dir.path());
        let handler = GenericCloudHandler::workload(project, REGION).await;
        let (apply_job, deployment_id, _) = match run_claim(
            &handler,
            &claim(auto_remediate),
            ENVIRONMENT,
            "apply",
            vec![],
            ExtraData::None,
            "reconciler-test",
        )
        .await
        {
            Ok(started) => started,
            Err(e) => panic!(
                "Apply in {project} failed: {e:?}\nLambda log:\n{}",
                harness.api_log().await
            ),
        };
        Deployment {
            project: project.to_string(),
            deployment_id,
            apply_job,
        }
    }

    fn deployments_table(harness: &AwsHarness) -> String {
        format!(
            "Deployments-{}-{REGION}-{TF_ENVIRONMENT}",
            harness.central_account_id
        )
    }

    fn metadata_key(deployment: &Deployment) -> [(&'static str, AttributeValue); 2] {
        [
            (
                "PK",
                AttributeValue::S(format!(
                    "DEPLOYMENT#{}",
                    get_deployment_identifier(
                        &deployment.project,
                        REGION,
                        &deployment.deployment_id,
                        ENVIRONMENT,
                    )
                )),
            ),
            ("SK", AttributeValue::S("METADATA".into())),
        ]
    }

    /// Makes the deployment due for a drift check: `status` (a finished apply
    /// writes `successful`; `None` keeps the apply's own) and a next check in
    /// the past, as the runner writes them.
    async fn make_due(harness: &AwsHarness, deployment: &Deployment, status: Option<&str>) {
        let dynamodb =
            aws_sdk_dynamodb::Client::new(&harness.root_config(&harness.central_account_id));
        let mut update = dynamodb
            .update_item()
            .table_name(deployments_table(harness))
            .set_key(Some(
                metadata_key(deployment)
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            ))
            .condition_expression("attribute_exists(PK)")
            .expression_attribute_values(
                ":due",
                AttributeValue::N((now_millis() - 1000).to_string()),
            );
        update = match status {
            Some(status) => update
                .update_expression("SET next_drift_check_epoch = :due, #status = :status")
                .expression_attribute_names("#status", "status")
                .expression_attribute_values(":status", AttributeValue::S(status.to_string())),
            None => update.update_expression("SET next_drift_check_epoch = :due"),
        };
        update
            .send()
            .await
            .unwrap_or_else(|e| panic!("Failed to make {} due: {e:?}", deployment.deployment_id));
    }

    /// When the deployment is next due for a drift check, as stored.
    async fn next_drift_check(harness: &AwsHarness, deployment: &Deployment) -> i64 {
        let dynamodb =
            aws_sdk_dynamodb::Client::new(&harness.root_config(&harness.central_account_id));
        let item = dynamodb
            .get_item()
            .table_name(deployments_table(harness))
            .set_key(Some(
                metadata_key(deployment)
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v))
                    .collect(),
            ))
            .consistent_read(true)
            .send()
            .await
            .expect("Failed to read the deployment")
            .item
            .unwrap_or_else(|| panic!("Deployment {} is gone", deployment.deployment_id));
        match item.get("next_drift_check_epoch") {
            Some(AttributeValue::N(epoch)) => epoch.parse().expect("Unexpected epoch"),
            other => panic!("Unexpected next_drift_check_epoch {other:?}"),
        }
    }

    fn ecs(harness: &AwsHarness, account: &str) -> aws_sdk_ecs::Client {
        aws_sdk_ecs::Client::new(&harness.root_config(account))
    }

    /// The payload the runner was started with.
    fn runner_payload(task: &Task) -> Value {
        task_payload(task).expect("Runner task has no PAYLOAD")
    }

    /// The payload of a task in the runner cluster, if it has one: other tests
    /// start tasks there without overrides.
    fn task_payload(task: &Task) -> Option<Value> {
        let payload = task
            .overrides()
            .map(|overrides| overrides.container_overrides())
            .unwrap_or_default()
            .iter()
            .filter(|container| container.name() == Some("runner"))
            .flat_map(|container| container.environment())
            .find(|variable| variable.name() == Some("PAYLOAD"))
            .and_then(|variable| variable.value())?;
        Some(serde_json::from_str(payload).expect("Runner PAYLOAD is not JSON"))
    }

    /// Every runner task started in `account` for `deployment_id`. floci
    /// answers DescribeTasks from any account's tasks, so the task's ARN
    /// decides where it runs.
    async fn runner_tasks(harness: &AwsHarness, account: &str, deployment_id: &str) -> Vec<Task> {
        let ecs = ecs(harness, account);
        let in_account = format!("arn:aws:ecs:{REGION}:{account}:task/");
        let mut tasks = Vec::new();
        for status in [
            aws_sdk_ecs::types::DesiredStatus::Running,
            aws_sdk_ecs::types::DesiredStatus::Stopped,
        ] {
            let arns = ecs
                .list_tasks()
                .cluster(RUNNER_CLUSTER)
                .desired_status(status)
                .send()
                .await
                .expect("Failed to list runner tasks")
                .task_arns()
                .to_vec();
            if arns.is_empty() {
                continue;
            }
            let described = ecs
                .describe_tasks()
                .cluster(RUNNER_CLUSTER)
                .set_tasks(Some(arns))
                .send()
                .await
                .expect("Failed to describe runner tasks");
            tasks.extend(
                described
                    .tasks()
                    .iter()
                    .filter(|task| task.task_arn().unwrap_or_default().starts_with(&in_account))
                    .filter(|task| {
                        task_payload(task)
                            .is_some_and(|payload| payload["deployment_id"] == deployment_id)
                    })
                    .cloned(),
            );
        }
        tasks
    }

    /// The runner tasks the reconciler started for `deployment` in its project.
    async fn reconciler_runs(harness: &AwsHarness, deployment: &Deployment) -> Vec<Task> {
        let reconciler = serde_json::to_value(Initiator::Reconciler("InfraWeave".into())).unwrap();
        runner_tasks(harness, &deployment.project, &deployment.deployment_id)
            .await
            .into_iter()
            .filter(|task| runner_payload(task)["initiated_by"] == reconciler)
            .collect()
    }

    /// The one drift check the reconciler started for `deployment`.
    async fn the_reconciler_run(harness: &AwsHarness, deployment: &Deployment) -> Task {
        let runs = reconciler_runs(harness, deployment).await;
        if runs.len() != 1 {
            panic!(
                "Expected one drift check of {} in {}, got {runs:?}\nReconciler log:\n{}",
                deployment.deployment_id,
                deployment.project,
                harness.reconciler_log().await
            );
        }
        runs[0].clone()
    }

    /// Ends the apply's runner task, as a runner that finished.
    async fn stop_apply(harness: &AwsHarness, deployment: &Deployment) {
        ecs(harness, &deployment.project)
            .stop_task()
            .cluster(RUNNER_CLUSTER)
            .task(&deployment.apply_job)
            .reason("finished, as far as the test is concerned")
            .send()
            .await
            .expect("Failed to stop the apply's runner task");
    }

    /// An applied deployment in `project` that is due for a drift check.
    async fn applied_and_due(
        harness: &AwsHarness,
        project: &str,
        auto_remediate: bool,
    ) -> Deployment {
        let deployment = deploy(harness, project, auto_remediate).await;
        stop_apply(harness, &deployment).await;
        let successful = DeploymentStatus::Successful.to_string();
        make_due(harness, &deployment, Some(&successful)).await;
        deployment
    }

    async fn installed() -> AwsHarness {
        let harness = aws_harness().await;
        published_modules(&harness).await;
        harness
    }

    /// One run checks the due deployments of every project, each in its own
    /// account: a refresh-only plan, with the deployment leased while it runs.
    #[tokio::test]
    async fn test_reconciler_starts_the_due_drift_checks_of_every_project() {
        if skip() {
            return;
        }
        let harness = installed().await;
        let in_a = applied_and_due(&harness, &harness.workload_a, false).await;
        let in_b = applied_and_due(&harness, &harness.workload_b, false).await;

        let started_at = now_millis();
        let report = harness.run_reconciler().await;
        assert_eq!(report["status"], "successful", "Reconciler run: {report}");
        assert_eq!(report["failed"], 0, "Reconciler run: {report}");

        for (deployment, other) in [(&in_a, &harness.workload_b), (&in_b, &harness.workload_a)] {
            let task = the_reconciler_run(&harness, deployment).await;
            assert!(
                task.task_definition_arn()
                    .unwrap_or_default()
                    .contains(":task-definition/infraweave-runner-dev"),
                "Unexpected task definition {:?}",
                task.task_definition_arn()
            );
            let payload = runner_payload(&task);
            assert_eq!(payload["project_id"], deployment.project.as_str());
            assert_eq!(payload["environment"], ENVIRONMENT);
            assert_eq!(payload["command"], "plan");
            assert_eq!(payload["flags"], serde_json::json!(["-refresh-only"]));
            assert!(
                runner_tasks(&harness, other, &deployment.deployment_id)
                    .await
                    .is_empty(),
                "A runner for {} started in {other}",
                deployment.deployment_id
            );

            // Leased, so the next runs leave it alone while the plan runs.
            let next = next_drift_check(&harness, deployment).await;
            assert!(
                next >= started_at + LEASE_MILLIS - 60_000,
                "{} is due again at {next}, before its lease would end",
                deployment.deployment_id
            );
        }

        // Nothing is due any more, so another run starts nothing for them.
        harness.run_reconciler().await;
        for deployment in [&in_a, &in_b] {
            assert_eq!(reconciler_runs(&harness, deployment).await.len(), 1);
        }
    }

    /// A deployment whose runner still runs past its lease is not checked
    /// again; its lease is renewed instead.
    #[tokio::test]
    async fn test_reconciler_skips_a_deployment_whose_runner_still_runs() {
        if skip() {
            return;
        }
        let harness = installed().await;
        let deployment = deploy(&harness, &harness.workload_a, false).await;
        // The apply's runner keeps running and its status stays `requested`.
        make_due(&harness, &deployment, None).await;

        let started_at = now_millis();
        harness.run_reconciler().await;

        assert!(
            reconciler_runs(&harness, &deployment).await.is_empty(),
            "The reconciler started a check of a deployment whose runner still runs"
        );
        let tasks = runner_tasks(&harness, &deployment.project, &deployment.deployment_id).await;
        assert_eq!(
            tasks.len(),
            1,
            "Expected only the apply's runner: {tasks:?}"
        );
        assert_eq!(tasks[0].last_status(), Some("RUNNING"));
        let next = next_drift_check(&harness, &deployment).await;
        assert!(
            next >= started_at + LEASE_MILLIS - 60_000,
            "The lease was not renewed: next check at {next}\nReconciler log:\n{}",
            harness.reconciler_log().await
        );
    }

    /// With autoRemediate the drift check is an apply.
    #[tokio::test]
    async fn test_reconciler_remediates_with_an_apply() {
        if skip() {
            return;
        }
        let harness = installed().await;
        let deployment = applied_and_due(&harness, &harness.workload_a, true).await;

        let started_at = now_millis();
        harness.run_reconciler().await;

        let task = the_reconciler_run(&harness, &deployment).await;
        let payload = runner_payload(&task);
        assert_eq!(payload["command"], "apply");
        assert_eq!(payload["flags"], serde_json::json!([]));
        // An apply leases its deployment in its own status updates, starting
        // with the request.
        let next = next_drift_check(&harness, &deployment).await;
        assert!(
            next >= started_at + LEASE_MILLIS - 60_000,
            "The remediating apply left the deployment due at {next}"
        );
    }
}
