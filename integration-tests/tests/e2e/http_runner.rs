//! HTTP mode end to end with the runner itself: what `http::` covers up to the
//! runner's start, then the runner built from this checkout running as an ECS
//! task, as on Fargate (task role, awslogs, the central tables and buckets,
//! OpenTofu with its S3 backend), against floci with IAM enforcement on (see
//! `crate::harness`).
//!
//! The tests deploy to workload account A, so the runner reaches the central
//! tables and buckets across accounts through their resource policies, as in
//! AWS. That needs a floci with cross-account DynamoDB item calls (see
//! `FLOCI_E2E_IMAGE` in `crate::harness`).
//!
//! The tests read what the runner did as a user would, through the web API:
//! the deployment's status, events, logs and change records; and check the
//! infrastructure it made in the workload account.

#[cfg(test)]
mod http_runner_tests {
    use crate::harness::{
        aws_harness_with_real_runners, published_modules, AwsHarness, SignedIn, REGION,
    };
    use env_common::interface::GenericCloudHandler;
    use env_common::logic::{destroy_infra, run_claim};
    use env_defs::ExtraData;
    use integration_tests::scaffold::is_azure;
    use serde_json::Value;
    use std::time::{Duration, Instant};

    const ENVIRONMENT: &str = "default/runs";
    /// How long a runner may take: pulling providers and a plan and apply.
    const RUN_TIMEOUT: Duration = Duration::from_secs(600);

    fn skip() -> bool {
        if is_azure() {
            println!("Skipping: the harness covers the AWS install only");
            return true;
        }
        false
    }

    struct Session {
        harness: AwsHarness,
        user: SignedIn,
        _config_dir: tempfile::TempDir,
    }

    /// Signs in a new user allowed workload A, and points the CLI in this
    /// process at the web API as them.
    async fn session(name: &str) -> Session {
        let harness = aws_harness_with_real_runners().await;
        published_modules(&harness).await;
        let username = format!("{name}-{:08x}", rand::random::<u32>());
        let user = harness
            .sign_in_new_user(&username, Some(&harness.workload_a))
            .await;
        let config_dir = tempfile::tempdir().expect("Failed to create the CLI config dir");
        harness.use_cli_as(&user, config_dir.path());
        Session {
            harness,
            user,
            _config_dir: config_dir,
        }
    }

    /// The s3bucket-dev claim with a bucket name of its own.
    fn claim(name: &str) -> serde_yaml::Value {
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

    impl Session {
        /// The project the tests deploy to: workload account A.
        fn project(&self) -> String {
            self.harness.workload_a.clone()
        }

        /// The runner's log through the web API, for failure messages.
        async fn runner_log(&self, job_id: &str) -> String {
            http_client::http_get_logs(&self.project(), REGION, job_id)
                .await
                .unwrap_or_else(|e| format!("(no runner log: {e:#})"))
        }

        /// Waits for the deployment's runner `job_id` to finish; returns the
        /// deployment as the web API shows it then (`Null` once deleted).
        async fn finished(&self, deployment_id: &str, job_id: &str) -> Value {
            let start = Instant::now();
            loop {
                let deployment = http_client::http_describe_deployment(
                    &self.project(),
                    REGION,
                    ENVIRONMENT,
                    deployment_id,
                )
                .await
                .expect("Failed to describe the deployment through the web API");
                let busy = deployment["job_id"] == job_id
                    && matches!(
                        deployment["status"].as_str(),
                        Some("requested" | "initiated")
                    );
                let other_job = !deployment.is_null() && deployment["job_id"] != job_id;
                if !busy && !other_job {
                    return deployment;
                }
                if start.elapsed() > RUN_TIMEOUT {
                    panic!(
                        "Runner {job_id} did not finish in {RUN_TIMEOUT:?}: {deployment}\nRunner log:\n{}\nLambda log:\n{}",
                        self.runner_log(job_id).await,
                        self.harness.api_log().await
                    );
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }

        /// The runner's job status through the web API once its task has
        /// stopped: the runner records the outcome just before it exits.
        async fn stopped_job(&self, job_id: &str) -> Value {
            let start = Instant::now();
            loop {
                let status = http_client::http_get_job_status(&self.project(), REGION, job_id)
                    .await
                    .expect("Failed to read the job status");
                if status["status"] == "STOPPED" || start.elapsed() > Duration::from_secs(60) {
                    return status;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }

        async fn bucket_exists(&self, bucket: &str) -> bool {
            aws_sdk_s3::Client::from_conf(
                aws_sdk_s3::config::Builder::from(&self.harness.root_config(&self.project()))
                    .force_path_style(true)
                    .build(),
            )
            .head_bucket()
            .bucket(bucket)
            .send()
            .await
            .is_ok()
        }
    }

    async fn submit(
        session: &Session,
        claim: &serde_yaml::Value,
        command: &str,
    ) -> (String, String) {
        let handler = GenericCloudHandler::workload(&session.project(), REGION).await;
        match run_claim(
            &handler,
            claim,
            ENVIRONMENT,
            command,
            vec![],
            ExtraData::None,
            "http-runner-test",
        )
        .await
        {
            Ok((job_id, deployment_id, _)) => (job_id, deployment_id),
            Err(e) => panic!(
                "{command} as {} failed: {e:?}\nLambda log:\n{}",
                session.user.username,
                session.harness.api_log().await
            ),
        }
    }

    #[tokio::test]
    async fn test_http_runner_applies_then_destroys_a_deployment() {
        if skip() {
            return;
        }
        let session = session("alice").await;
        let project = session.project();
        let name = format!("runs-{:08x}", rand::random::<u32>());

        let (job_id, deployment_id) = submit(&session, &claim(&name), "apply").await;
        let deployment = session.finished(&deployment_id, &job_id).await;

        assert_eq!(
            deployment["status"],
            "successful",
            "Apply did not succeed: {deployment}\nRunner log:\n{}",
            session.runner_log(&job_id).await
        );
        assert!(
            session.bucket_exists(&name).await,
            "The runner made no bucket"
        );
        let log = session.runner_log(&job_id).await;
        assert!(log.contains("Tofu init successful"), "Runner log: {log}");
        let status = session.stopped_job(&job_id).await;
        assert_eq!(status["status"], "STOPPED", "Job status: {status}");
        assert_eq!(
            status["exit_code"],
            0,
            "Job status: {status}\nRunner log:\n{}",
            session.runner_log(&job_id).await
        );
        let events = http_client::http_get_events(&project, REGION, ENVIRONMENT, &deployment_id)
            .await
            .expect("Failed to read events");
        let statuses: Vec<&str> = events
            .iter()
            .filter(|e| e["job_id"] == job_id.as_str())
            .filter_map(|e| e["status"].as_str())
            .collect();
        for expected in ["requested", "initiated", "successful"] {
            assert!(statuses.contains(&expected), "Events: {statuses:?}");
        }
        let record = http_client::http_get_change_record(
            &project,
            REGION,
            ENVIRONMENT,
            &deployment_id,
            &job_id,
            "APPLY",
        )
        .await
        .expect("Failed to read the change record");
        assert!(
            record.to_string().contains("aws_s3_bucket"),
            "Change record: {record}"
        );

        let handler = GenericCloudHandler::workload(&project, REGION).await;
        let destroy_job = destroy_infra(
            &handler,
            &deployment_id,
            ENVIRONMENT,
            ExtraData::None,
            None,
            vec![],
        )
        .await
        .unwrap_or_else(|e| panic!("Destroy failed: {e:?}"));
        let deployment = session.finished(&deployment_id, &destroy_job).await;

        // The record stays, marked deleted (1), as the destroy left it.
        assert!(
            deployment.is_null()
                || (deployment["deleted"] == 1 && deployment["status"] == "successful"),
            "The deployment is still there after destroy: {deployment}\nRunner log:\n{}",
            session.runner_log(&destroy_job).await
        );
        assert!(
            !session.bucket_exists(&name).await,
            "The bucket is still there after destroy"
        );
    }
}
