//! HTTP mode end to end, as a signed-in user drives it: the CLI's own code
//! (`run_claim`, `destroy_infra`) sends a Cognito ID token to API Gateway, whose
//! JWT authorizer passes the request to the internal-api Lambda built from this
//! checkout, which starts the runner through InfraWeave's real roles, with IAM
//! enforcement on (see `crate::harness`).
//!
//! floci's ECS records each runner task without starting it, so a test can
//! read what was launched where, and end a task to stand in for a runner that
//! died.
//!
//! Workload accounts A and B stand in for two tenants. Every test signs in its
//! own users and deploys under its own names, so tests share the installation.

#[cfg(test)]
mod http_tests {
    use crate::harness::{
        aws_harness, published_modules, AwsHarness, SignedIn, REGION, RUNNER_CLUSTER,
    };
    use aws_sdk_ecs::types::Task;
    use env_common::interface::GenericCloudHandler;
    use env_common::logic::{destroy_infra, run_claim};
    use env_defs::ExtraData;
    use integration_tests::scaffold::is_azure;
    use serde_json::Value;

    /// The InfraWeave environment the tests deploy to.
    const ENVIRONMENT: &str = "default/http";

    /// The harness installs AWS infrastructure only; nothing to check on Azure.
    fn skip() -> bool {
        if is_azure() {
            println!("Skipping: the harness covers the AWS install only");
            return true;
        }
        false
    }

    /// A test's view of the installation: the harness, with the modules
    /// published, and the CLI signed in as a new user.
    struct Session {
        harness: AwsHarness,
        user: SignedIn,
        _config_dir: tempfile::TempDir,
    }

    /// What the user's `custom:allowed_projects` claim allows.
    enum Allowed {
        WorkloadA,
    }

    /// Signs in a new user and points the CLI in this process at the web API as them.
    async fn session(name: &str, allowed: Allowed) -> Session {
        let harness = aws_harness().await;
        published_modules(&harness).await;
        let username = format!("{name}-{:08x}", rand::random::<u32>());
        let allowed_projects = match allowed {
            Allowed::WorkloadA => Some(harness.workload_a.as_str()),
        };
        let user = harness.sign_in_new_user(&username, allowed_projects).await;
        let config_dir = tempfile::tempdir().expect("Failed to create the CLI config dir");
        harness.use_cli_as(&user, config_dir.path());
        Session {
            harness,
            user,
            _config_dir: config_dir,
        }
    }

    /// The s3bucket-dev claim under a name of its own, so tests don't share deployments.
    fn claim() -> serde_yaml::Value {
        let name = format!("http-{:08x}", rand::random::<u32>());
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
"#
        ))
        .unwrap()
    }

    /// What `infraweave <command> --project <project> claim.yaml` does in HTTP mode.
    async fn submit(
        project: &str,
        claim: &serde_yaml::Value,
        command: &str,
    ) -> anyhow::Result<(String, String)> {
        let handler = GenericCloudHandler::workload(project, REGION).await;
        let (job_id, deployment_id, _) = run_claim(
            &handler,
            claim,
            ENVIRONMENT,
            command,
            vec![],
            ExtraData::None,
            "http-test",
        )
        .await?;
        Ok((job_id, deployment_id))
    }

    impl Session {
        async fn apply(&self, project: &str, claim: &serde_yaml::Value) -> (String, String) {
            match submit(project, claim, "apply").await {
                Ok(started) => started,
                Err(e) => panic!(
                    "Apply as {} failed: {e:?}\nLambda log:\n{}",
                    self.user.username,
                    self.harness.api_log().await
                ),
            }
        }

        fn ecs(&self, account: &str) -> aws_sdk_ecs::Client {
            aws_sdk_ecs::Client::new(&self.harness.root_config(account))
        }

        /// The runner task `job_id` in `account`, if one was started there.
        /// floci answers DescribeTasks from any account's tasks, so the task's
        /// ARN decides where it runs.
        async fn runner_task(&self, account: &str, job_id: &str) -> Option<Task> {
            let response = self
                .ecs(account)
                .describe_tasks()
                .cluster(RUNNER_CLUSTER)
                .tasks(job_id)
                .send()
                .await
                .expect("Failed to describe runner tasks");
            let in_account = format!("arn:aws:ecs:{REGION}:{account}:task/");
            response
                .tasks()
                .iter()
                .find(|task| task.task_arn().unwrap_or_default().starts_with(&in_account))
                .cloned()
        }

        /// Every runner task started in `account` for `deployment_id`.
        async fn runner_tasks_for(&self, account: &str, deployment_id: &str) -> Vec<Task> {
            let ecs = self.ecs(account);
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
                        .filter(|task| {
                            task_payload(task)
                                .is_some_and(|payload| payload["deployment_id"] == deployment_id)
                        })
                        .cloned(),
                );
            }
            tasks
        }

        /// Ends the runner task, as a runner that crashed before reporting.
        async fn kill_runner(&self, account: &str, job_id: &str) {
            self.ecs(account)
                .stop_task()
                .cluster(RUNNER_CLUSTER)
                .task(job_id)
                .reason("killed by the test")
                .send()
                .await
                .expect("Failed to stop the runner task");
        }

        async fn deployment(&self, project: &str, deployment_id: &str) -> Value {
            http_client::http_describe_deployment(project, REGION, ENVIRONMENT, deployment_id)
                .await
                .expect("Failed to describe the deployment through the web API")
        }
    }

    /// The payload the Lambda handed the runner.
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

    fn assert_runner(task: &Task, project: &str, deployment_id: &str, command: &str) {
        assert!(
            task.task_definition_arn()
                .unwrap_or_default()
                .contains(":task-definition/infraweave-runner-dev"),
            "Unexpected task definition {:?}",
            task.task_definition_arn()
        );
        assert_eq!(task.last_status(), Some("RUNNING"));
        let payload = runner_payload(task);
        assert_eq!(payload["project_id"], project);
        assert_eq!(payload["deployment_id"], deployment_id);
        assert_eq!(payload["environment"], ENVIRONMENT);
        assert_eq!(payload["command"], command);
    }

    #[tokio::test]
    async fn test_http_apply_starts_a_runner_in_the_project_account() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let a = session.harness.workload_a.clone();

        let (job_id, deployment_id) = session.apply(&a, &claim()).await;

        let task = session
            .runner_task(&a, &job_id)
            .await
            .expect("No runner task in the project's account");
        assert_runner(&task, &a, &deployment_id, "apply");
        let b = &session.harness.workload_b;
        assert!(
            session.runner_task(b, &job_id).await.is_none(),
            "The runner also exists in the other tenant's account"
        );

        let deployment = session.deployment(&a, &deployment_id).await;
        assert_eq!(deployment["status"], "requested");
        assert_eq!(deployment["job_id"], job_id);
        assert_eq!(deployment["project_id"], a.as_str());
    }

    #[tokio::test]
    async fn test_http_plan_starts_a_runner_in_the_project_account() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let a = session.harness.workload_a.clone();

        let (job_id, deployment_id) = submit(&a, &claim(), "plan")
            .await
            .expect("Plan through the web API failed");

        let task = session
            .runner_task(&a, &job_id)
            .await
            .expect("No runner task in the project's account");
        assert_runner(&task, &a, &deployment_id, "plan");
    }

    #[tokio::test]
    async fn test_http_destroy_starts_a_destroy_runner() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let a = session.harness.workload_a.clone();

        let (apply_job, deployment_id) = session.apply(&a, &claim()).await;
        session.kill_runner(&a, &apply_job).await;

        let handler = GenericCloudHandler::workload(&a, REGION).await;
        let destroy_job = match destroy_infra(
            &handler,
            &deployment_id,
            ENVIRONMENT,
            ExtraData::None,
            None,
            vec![],
        )
        .await
        {
            Ok(job) => job,
            Err(e) => panic!(
                "Destroy failed: {e:?}\nLambda log:\n{}",
                session.harness.api_log().await
            ),
        };

        let task = session
            .runner_task(&a, &destroy_job)
            .await
            .expect("No destroy runner task");
        assert_runner(&task, &a, &deployment_id, "destroy");
    }

    #[tokio::test]
    async fn test_http_apply_to_a_project_not_in_the_token_is_refused() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let b = session.harness.workload_b.clone();
        let claim = claim();

        let error = submit(&b, &claim, "apply")
            .await
            .expect_err("Apply to a project outside the token was allowed");

        assert!(
            error.to_string().contains("403"),
            "Expected 403 Forbidden, got: {error:#}"
        );
        let deployment_id = deployment_id_of(&claim);
        assert!(session
            .runner_tasks_for(&b, &deployment_id)
            .await
            .is_empty());
    }

    #[tokio::test]
    async fn test_http_requests_without_a_valid_token_are_rejected_at_the_gateway() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let url = format!("{}/api/v1/apply", session.harness.api_endpoint);
        let body = serde_json::json!({ "payload": {}, "variables": {} });
        let client = reqwest::Client::new();

        // One character changed in the middle of the signature: the last one
        // carries padding bits, so changing it may leave the token malformed
        // (400) rather than wrongly signed.
        let mut tampered: Vec<char> = session.user.id_token.chars().collect();
        let at = tampered.len() - 20;
        tampered[at] = if tampered[at] == 'A' { 'B' } else { 'A' };
        let tampered: String = tampered.into_iter().collect();
        let requests = [
            ("no token", None),
            ("tampered signature", Some(tampered)),
            ("not a JWT", Some("abc.def.ghi".to_string())),
        ];
        for (what, token) in requests {
            let mut request = client.post(&url).json(&body);
            if let Some(token) = token {
                request = request.bearer_auth(token);
            }
            let response = request.send().await.expect("Request to the web API failed");
            assert_eq!(
                response.status(),
                reqwest::StatusCode::UNAUTHORIZED,
                "{what}: expected 401"
            );
        }
    }

    fn deployment_id_of(claim: &serde_yaml::Value) -> String {
        format!(
            "s3bucket/{}",
            claim["metadata"]["name"]
                .as_str()
                .expect("Claim has no name")
        )
    }
}
