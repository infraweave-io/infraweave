//! HTTP mode end to end, as a signed-in user drives it: the CLI's own code
//! (`run_claim`, `destroy_infra`) sends a Cognito ID token to API Gateway, whose
//! JWT authorizer passes the request to the internal-api Lambda built from this
//! checkout, which starts the runner through InfraWeave's real roles, with IAM
//! enforcement on (see `crate::harness`).
//!
//! floci's ECS records each runner task without starting it, so a test can
//! read what was launched where, and end a task to stand in for a runner that
//! died. Where a read needs what a runner leaves behind (its log), the test
//! writes it as the runner would.
//!
//! Workload accounts A and B stand in for two tenants. Every test signs in its
//! own users and deploys under its own names, so tests share the installation.

#[cfg(test)]
mod http_tests {
    use crate::harness::{
        aws_harness, published_modules, AwsHarness, SignedIn, CENTRAL_ACCOUNT_ID, REGION,
        RUNNER_CLUSTER,
    };
    use aws_sdk_ecs::types::Task;
    use env_common::interface::GenericCloudHandler;
    use env_common::logic::{
        destroy_infra, driftcheck_infra, run_claim, validate_and_prepare_claim,
    };
    use env_defs::{ExtraData, Initiator};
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
        NoClaim,
    }

    /// The runner log group the workload module creates (Terraform environment `dev`).
    const RUNNER_LOG_GROUP: &str = "/infraweave/us-west-2/dev/runner";

    /// Signs in a new user and points the CLI in this process at the web API as them.
    async fn session(name: &str, allowed: Allowed) -> Session {
        let harness = aws_harness().await;
        published_modules(&harness).await;
        let username = format!("{name}-{:08x}", rand::random::<u32>());
        let allowed_projects = match allowed {
            Allowed::WorkloadA => Some(harness.workload_a.as_str()),
            Allowed::NoClaim => None,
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

        /// Access keys of a new IAM user in the central account that may call
        /// the API's IAM-authorized routes (floci checks the signature, not the
        /// policy).
        async fn invoke_api_credentials(&self) -> (String, String) {
            let iam = aws_sdk_iam::Client::new(&self.harness.root_config(CENTRAL_ACCOUNT_ID));
            let name = format!("cli-{}", self.user.username);
            iam.create_user()
                .user_name(&name)
                .send()
                .await
                .expect("Failed to create the IAM user");
            iam.put_user_policy()
                .user_name(&name)
                .policy_name("invoke-api")
                .policy_document(
                    serde_json::json!({
                        "Version": "2012-10-17",
                        "Statement": [{
                            "Effect": "Allow",
                            "Action": "execute-api:Invoke",
                            "Resource": format!(
                                "arn:aws:execute-api:{REGION}:{CENTRAL_ACCOUNT_ID}:*/*/POST/api/v1/auth/token"
                            ),
                        }],
                    })
                    .to_string(),
                )
                .send()
                .await
                .expect("Failed to allow the IAM user to call the API");
            let key = iam
                .create_access_key()
                .user_name(&name)
                .send()
                .await
                .expect("Failed to create an access key");
            let key = key.access_key().expect("No access key returned");
            (
                key.access_key_id().to_string(),
                key.secret_access_key().to_string(),
            )
        }

        /// The user as `initiated_by` names them: `username (sub)`, from the
        /// claims API Gateway verified.
        fn identity(&self) -> String {
            let sub = jwt_claims(&self.user.id_token)["sub"]
                .as_str()
                .expect("No sub in the ID token")
                .to_string();
            format!("{} ({sub})", self.user.username)
        }

        /// Writes `line` to the runner log of `job_id` in `account`, as the
        /// runner's awslogs driver would.
        async fn write_runner_log(&self, account: &str, job_id: &str, line: &str) {
            let logs = aws_sdk_cloudwatchlogs::Client::new(&self.harness.root_config(account));
            let stream = format!("ecs/runner/{job_id}");
            logs.create_log_stream()
                .log_group_name(RUNNER_LOG_GROUP)
                .log_stream_name(&stream)
                .send()
                .await
                .expect("Failed to create the runner log stream");
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as i64;
            logs.put_log_events()
                .log_group_name(RUNNER_LOG_GROUP)
                .log_stream_name(&stream)
                .log_events(
                    aws_sdk_cloudwatchlogs::types::InputLogEvent::builder()
                        .timestamp(now)
                        .message(line)
                        .build()
                        .unwrap(),
                )
                .send()
                .await
                .expect("Failed to write the runner log");
        }

        /// The only runner task started for `deployment_id` other than `except`.
        async fn new_runner(&self, account: &str, deployment_id: &str, except: &str) -> Task {
            let tasks: Vec<Task> = self
                .runner_tasks_for(account, deployment_id)
                .await
                .into_iter()
                .filter(|task| !task.task_arn().unwrap_or_default().ends_with(except))
                .collect();
            assert_eq!(tasks.len(), 1, "Expected one new runner task: {tasks:?}");
            tasks[0].clone()
        }
    }

    /// Asserts that the publish policy refused `result`. A refused publish
    /// reaches the caller as the API's message, without its status.
    fn assert_publish_refused<T: std::fmt::Debug>(result: anyhow::Result<T>, what: &str) {
        match result {
            Ok(value) => panic!("{what}: expected the publish policy to refuse, got {value:?}"),
            Err(error) => assert!(
                format!("{error:#}").contains("the publish policy has no grant for it"),
                "{what}: expected the publish policy to refuse, got: {error:#}"
            ),
        }
    }

    /// Asserts that `result` failed with HTTP `status`.
    fn assert_status<T: std::fmt::Debug>(result: anyhow::Result<T>, status: u16, what: &str) {
        match result {
            Ok(value) => panic!("{what}: expected status {status}, got {value:?}"),
            Err(error) => assert!(
                format!("{error:#}").contains(&format!("status {status}")),
                "{what}: expected status {status}, got: {error:#}"
            ),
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
    async fn test_http_apply_while_the_runner_runs_is_refused() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let a = session.harness.workload_a.clone();
        let claim = claim();

        let (job_id, deployment_id) = session.apply(&a, &claim).await;
        let second = submit(&a, &claim, "apply").await;

        let error = second.expect_err("A second apply started while the first runner runs");
        assert!(
            error.to_string().contains("409"),
            "Expected 409 Conflict, got: {error:#}"
        );
        assert_eq!(session.runner_tasks_for(&a, &deployment_id).await.len(), 1);
        assert_eq!(
            session.deployment(&a, &deployment_id).await["job_id"],
            job_id
        );
    }

    /// A runner that dies before reporting leaves its deployment busy in the
    /// table. Reads show it failed (the API checks the task); the next apply
    /// checks the task too and goes ahead.
    #[tokio::test]
    async fn test_http_apply_after_the_runner_died_starts_a_new_runner() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let a = session.harness.workload_a.clone();
        let claim = claim();

        let (first_job, deployment_id) = session.apply(&a, &claim).await;
        session.kill_runner(&a, &first_job).await;
        let deployment = session.deployment(&a, &deployment_id).await;
        assert_eq!(deployment["status"], "failed");
        assert_eq!(
            deployment["error_text"],
            "ECS task stopped: killed by the test"
        );

        let (second_job, _) = session.apply(&a, &claim).await;

        assert_ne!(second_job, first_job);
        let task = session
            .runner_task(&a, &second_job)
            .await
            .expect("No new runner task");
        assert_runner(&task, &a, &deployment_id, "apply");
        assert_eq!(
            session.deployment(&a, &deployment_id).await["job_id"],
            second_job
        );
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
    async fn test_http_apply_without_a_projects_claim_is_refused() {
        if skip() {
            return;
        }
        let session = session("bob", Allowed::NoClaim).await;
        let a = session.harness.workload_a.clone();
        let claim = claim();

        let error = submit(&a, &claim, "apply")
            .await
            .expect_err("Apply without an allowed_projects claim was allowed");

        assert!(
            error.to_string().contains("403"),
            "Expected 403 Forbidden, got: {error:#}"
        );
        assert!(session
            .runner_tasks_for(&a, &deployment_id_of(&claim))
            .await
            .is_empty());
    }

    /// The Lambda trusts only the claims API Gateway verified: headers that
    /// claim more, sent by the client, don't widen what the token allows.
    #[tokio::test]
    async fn test_http_forged_identity_headers_are_ignored() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let a = session.harness.workload_a.clone();
        let b = session.harness.workload_b.clone();
        let claim = claim();

        // Prepared as the CLI does, for the project the token doesn't allow.
        let handler = GenericCloudHandler::workload(&b, REGION).await;
        let (deployment_id, payload) = validate_and_prepare_claim(
            &handler,
            &claim,
            ENVIRONMENT,
            "apply",
            vec![],
            ExtraData::None,
            "http-test",
        )
        .await
        .expect("Failed to prepare the claim");
        let forged_claims = base64_url(&serde_json::json!({
            "cognito:username": session.user.username,
            "custom:allowed_projects": format!("{a},{b}"),
        }));

        let response = reqwest::Client::new()
            .post(format!("{}/api/v1/apply", session.harness.api_endpoint))
            .bearer_auth(&session.user.id_token)
            .header("x-allowed-projects", format!("{a},{b}"))
            .header("x-infraweave-verified-claims", forged_claims)
            .header("x-auth-user", "mallory")
            .json(&payload)
            .send()
            .await
            .expect("Request to the web API failed");

        assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);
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

    #[tokio::test]
    async fn test_http_reads_show_the_users_project() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let a = session.harness.workload_a.clone();
        let (job_id, deployment_id) = session.apply(&a, &claim()).await;

        let deployments = http_client::http_get_deployments(&a, REGION)
            .await
            .expect("Failed to list deployments");
        assert!(
            deployments
                .iter()
                .any(|d| d["deployment_id"] == deployment_id.as_str()),
            "{deployment_id} missing from {deployments:?}"
        );

        let projects = http_client::http_get_all_projects()
            .await
            .expect("Failed to list projects");
        let ids: Vec<&str> = projects
            .iter()
            .filter_map(|p| p["project_id"].as_str())
            .collect();
        assert_eq!(ids, vec![a.as_str()], "Projects listed: {projects:?}");

        let events = http_client::http_get_events(&a, REGION, ENVIRONMENT, &deployment_id)
            .await
            .expect("Failed to read events");
        let requested = events
            .iter()
            .find(|e| e["job_id"] == job_id.as_str())
            .unwrap_or_else(|| panic!("No event for {job_id}: {events:?}"));
        assert_eq!(requested["status"], "requested");

        // What the CLI reads to tell whether the runner still runs.
        let status = http_client::http_get_job_status(&a, REGION, &job_id)
            .await
            .expect("Failed to read the job status");
        assert_eq!(status["status"], "RUNNING", "Job status: {status}");
        session.kill_runner(&a, &job_id).await;
        let status = http_client::http_get_job_status(&a, REGION, &job_id)
            .await
            .expect("Failed to read the job status");
        assert_eq!(status["status"], "STOPPED", "Job status: {status}");
        assert_eq!(status["stopped_reason"], "killed by the test");

        let line = format!("runner line {:08x}", rand::random::<u32>());
        session.write_runner_log(&a, &job_id, &line).await;
        let logs = match http_client::http_get_logs(&a, REGION, &job_id).await {
            Ok(logs) => logs,
            Err(e) => panic!(
                "Failed to read the runner log: {e:?}\nLambda log:\n{}",
                session.harness.api_log().await
            ),
        };
        assert!(logs.contains(&line), "Runner log read back: {logs:?}");
    }

    #[tokio::test]
    async fn test_http_reads_of_a_project_not_in_the_token_are_refused() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let b = session.harness.workload_b.clone();
        let deployment_id = deployment_id_of(&claim());
        let job_id = "0123456789abcdef";

        assert_status(
            http_client::http_get_deployments(&b, REGION).await,
            403,
            "deployments",
        );
        assert_status(
            http_client::http_describe_deployment(&b, REGION, ENVIRONMENT, &deployment_id).await,
            403,
            "deployment",
        );
        assert_status(
            http_client::http_get_events(&b, REGION, ENVIRONMENT, &deployment_id).await,
            403,
            "events",
        );
        assert_status(
            http_client::http_get_job_status(&b, REGION, job_id).await,
            403,
            "job status",
        );
        assert_status(
            http_client::http_get_logs(&b, REGION, job_id).await,
            403,
            "logs",
        );
        assert_status(
            http_client::http_get_change_record(
                &b,
                REGION,
                ENVIRONMENT,
                &deployment_id,
                job_id,
                "APPLY",
            )
            .await,
            403,
            "change record",
        );
    }

    /// The runner and the deployment's events name the user API Gateway
    /// verified, whatever `initiated_by` the client put in the payload.
    #[tokio::test]
    async fn test_http_runs_are_recorded_as_the_verified_user() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let a = session.harness.workload_a.clone();
        let handler = GenericCloudHandler::workload(&a, REGION).await;
        let (deployment_id, mut prepared) = validate_and_prepare_claim(
            &handler,
            &claim(),
            ENVIRONMENT,
            "apply",
            vec![],
            ExtraData::None,
            "http-test",
        )
        .await
        .expect("Failed to prepare the claim");
        prepared.payload.initiated_by = Initiator::User("mallory@example.test".into());

        let job_id = http_client::http_submit_claim_job(&prepared)
            .await
            .expect("Apply through the web API failed");

        let expected = format!("User | {}", session.identity());
        let task = session
            .runner_task(&a, &job_id)
            .await
            .expect("No runner task in the project's account");
        assert_eq!(runner_payload(&task)["initiated_by"], expected.as_str());
        let events = http_client::http_get_events(&a, REGION, ENVIRONMENT, &deployment_id)
            .await
            .expect("Failed to read events");
        let event = events
            .iter()
            .find(|e| e["job_id"] == job_id.as_str())
            .unwrap_or_else(|| panic!("No event for {job_id}: {events:?}"));
        assert_eq!(event["initiated_by"], expected.as_str());
    }

    /// Reapply has no CLI command; the web UI posts the deployment to reapply.
    #[tokio::test]
    async fn test_http_reapply_starts_an_apply_runner_from_the_stored_deployment() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let a = session.harness.workload_a.clone();
        let claim = claim();
        let (apply_job, deployment_id) = session.apply(&a, &claim).await;
        session.kill_runner(&a, &apply_job).await;
        let selector = |project: &str| {
            serde_json::json!({
                "project": project,
                "region": REGION,
                "environment": ENVIRONMENT,
                "deployment_id": deployment_id,
            })
        };

        let response = match http_client::http_post("/api/v1/reapply", &selector(&a)).await {
            Ok(response) => response,
            Err(e) => panic!(
                "Reapply failed: {e:?}\nLambda log:\n{}",
                session.harness.api_log().await
            ),
        };

        let job_id = response["job_id"]
            .as_str()
            .expect("Reapply returned no job_id");
        assert_ne!(job_id, apply_job);
        let task = session
            .runner_task(&a, job_id)
            .await
            .expect("No reapply runner task");
        assert_runner(&task, &a, &deployment_id, "apply");
        let payload = runner_payload(&task);
        assert_eq!(payload["module_version"], "0.1.2-dev+test.10");

        let b = session.harness.workload_b.clone();
        assert_status(
            http_client::http_post("/api/v1/reapply", &selector(&b)).await,
            403,
            "reapply in another project",
        );
    }

    async fn driftcheck(
        session: &Session,
        project: &str,
        deployment_id: &str,
        remediate: bool,
    ) -> String {
        let handler = GenericCloudHandler::workload(project, REGION).await;
        match driftcheck_infra(
            &handler,
            deployment_id,
            ENVIRONMENT,
            remediate,
            ExtraData::None,
            Initiator::User(session.identity()),
        )
        .await
        {
            Ok((job_id, _)) => job_id,
            Err(e) => panic!(
                "Driftcheck failed: {e:?}\nLambda log:\n{}",
                session.harness.api_log().await
            ),
        }
    }

    #[tokio::test]
    async fn test_http_driftcheck_starts_a_refresh_only_plan() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let a = session.harness.workload_a.clone();
        let (apply_job, deployment_id) = session.apply(&a, &claim()).await;
        session.kill_runner(&a, &apply_job).await;

        let job_id = driftcheck(&session, &a, &deployment_id, false).await;

        let task = session
            .runner_task(&a, &job_id)
            .await
            .expect("No driftcheck runner task");
        assert_runner(&task, &a, &deployment_id, "plan");
        assert_eq!(
            runner_payload(&task)["flags"],
            serde_json::json!(["-refresh-only"])
        );
    }

    #[tokio::test]
    async fn test_http_driftcheck_with_remediate_starts_an_apply() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let a = session.harness.workload_a.clone();
        let (apply_job, deployment_id) = session.apply(&a, &claim()).await;
        session.kill_runner(&a, &apply_job).await;

        let job_id = driftcheck(&session, &a, &deployment_id, true).await;

        let task = session.new_runner(&a, &deployment_id, &apply_job).await;
        assert!(task.task_arn().unwrap_or_default().ends_with(&job_id));
        assert_runner(&task, &a, &deployment_id, "apply");
        assert_eq!(runner_payload(&task)["flags"], serde_json::json!([]));
    }

    async fn publish_s3bucket(version: &str, track: &str) -> anyhow::Result<()> {
        let handler = GenericCloudHandler::workload("", REGION).await;
        let fixture =
            integration_tests::scaffold::integration_tests_dir().join("modules/s3bucket-dev");
        let (built, zip) = env_common::build_module(&handler, fixture.to_str().unwrap(), false)
            .await
            .expect("Failed to build module s3bucket-dev");
        env_common::publish_module(&handler, Some(version), track, built, zip)
            .await
            .map(|_| ())
            .map_err(anyhow::Error::from)
    }

    #[tokio::test]
    async fn test_http_publish_is_refused_to_users_the_policy_does_not_name() {
        if skip() {
            return;
        }
        let _session = session("alice", Allowed::WorkloadA).await;

        assert_publish_refused(
            publish_s3bucket("0.1.4-dev+test.1", "dev").await,
            "module publish",
        );
        assert!(
            http_client::http_get_module_version("dev", "s3bucket", "0.1.4-dev+test.1")
                .await
                .is_err(),
            "The refused version was published"
        );
    }

    #[tokio::test]
    async fn test_http_publish_is_limited_to_the_granted_module_and_track() {
        if skip() {
            return;
        }
        let session = session("s3-publisher", Allowed::NoClaim).await;

        if let Err(e) = publish_s3bucket("0.1.3-dev+test.1", "dev").await {
            panic!(
                "Publish within the grant failed: {e:?}\nLambda log:\n{}",
                session.harness.api_log().await
            );
        }
        let published = http_client::http_get_module_version("dev", "s3bucket", "0.1.3-dev+test.1")
            .await
            .expect("The granted version is not listed");
        assert_eq!(published.version, "0.1.3-dev+test.1");

        assert_publish_refused(
            publish_s3bucket("0.1.3", "stable").await,
            "module publish to another track",
        );
        let provider = integration_tests::scaffold::integration_tests_dir().join("providers/aws-5");
        let handler = GenericCloudHandler::workload("", REGION).await;
        assert_publish_refused(
            env_common::publish_provider(
                &handler,
                provider.to_str().unwrap(),
                None,
                None,
                Some("0.1.3"),
            )
            .await
            .map_err(anyhow::Error::from),
            "provider publish",
        );
    }

    /// An ID token past its expiry is refreshed with the refresh token before the
    /// request goes out: the CLI signs the refresh with the user's AWS
    /// credentials (`/api/v1/auth/token` is IAM-authorized), and the Lambda
    /// redeems the refresh token at Cognito.
    #[tokio::test]
    async fn test_http_an_expired_token_is_refreshed() {
        if skip() {
            return;
        }
        let session = session("alice", Allowed::WorkloadA).await;
        let a = session.harness.workload_a.clone();
        let tokens_path = session._config_dir.path().join("tokens.json");
        let mut tokens: Value =
            serde_json::from_str(&std::fs::read_to_string(&tokens_path).unwrap()).unwrap();
        let expired = with_exp(&session.user.id_token, 1_000_000_000);
        tokens["id_token"] = expired.clone().into();
        tokens["access_token"] = with_exp(&session.user.access_token, 1_000_000_000).into();
        std::fs::write(&tokens_path, tokens.to_string()).unwrap();
        // A user's shell: their AWS credentials, allowed to call the API, and
        // the CLI's default cloud provider.
        let (key_id, secret) = session.invoke_api_credentials().await;
        std::env::set_var("CLOUD_PROVIDER", "aws");
        std::env::set_var("AWS_ACCESS_KEY_ID", key_id);
        std::env::set_var("AWS_SECRET_ACCESS_KEY", secret);
        std::env::remove_var("AWS_SESSION_TOKEN");
        std::env::remove_var("AWS_PROFILE");
        std::env::set_var("AWS_REGION", REGION);

        let result = http_client::http_get_deployments(&a, REGION).await;

        if let Err(e) = result {
            panic!(
                "Request with an expired token failed: {e:?}\nLambda log:\n{}",
                session.harness.api_log().await
            );
        }
        let stored: Value =
            serde_json::from_str(&std::fs::read_to_string(&tokens_path).unwrap()).unwrap();
        let fresh = stored["id_token"].as_str().expect("No id_token stored");
        assert_ne!(fresh, expired, "The token was not replaced");
        let exp = jwt_claims(fresh)["exp"].as_i64().expect("No exp");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert!(exp > now, "The refreshed token is expired too");
        assert_eq!(
            jwt_claims(fresh)["cognito:username"],
            session.user.username.as_str()
        );
        let signature = fresh.rsplit('.').next().unwrap();
        assert!(
            !session.harness.full_api_log().await.contains(signature),
            "The Lambda logged the refreshed token"
        );
    }

    fn jwt_claims(token: &str) -> Value {
        use base64::Engine;
        let payload = token.split('.').nth(1).expect("Not a JWT");
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload)
            .expect("JWT payload is not base64url");
        serde_json::from_slice(&bytes).expect("JWT payload is not JSON")
    }

    /// `token` with its `exp` set to `exp`; the signature no longer matches,
    /// which only the gateway would notice.
    fn with_exp(token: &str, exp: i64) -> String {
        let mut claims = jwt_claims(token);
        claims["exp"] = exp.into();
        let parts: Vec<&str> = token.split('.').collect();
        format!("{}.{}.{}", parts[0], base64_url(&claims), parts[2])
    }

    fn deployment_id_of(claim: &serde_yaml::Value) -> String {
        format!(
            "s3bucket/{}",
            claim["metadata"]["name"]
                .as_str()
                .expect("Claim has no name")
        )
    }

    fn base64_url(value: &Value) -> String {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
    }
}
