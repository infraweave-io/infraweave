/// Integration tests for the CLI HTTP transport mode.
///
/// Each test starts the internal-api HTTP server in-process, backed by its own
/// testcontainers floci instance, so tests can run in parallel under nextest.
/// This validates the full round-trip from the CLI's HTTP transport helpers
/// through the internal-api HTTP endpoints and back.

#[cfg(test)]
#[allow(deprecated)] // set_var: safe because nextest runs each test in its own process.
mod cli_http_tests {
    use env_common::interface::initialize_project_id_and_region;
    use internal_api_local::local_setup::LocalInfra;
    use pretty_assertions::assert_eq;

    /// Local infra + HTTP server for one test. Dropping it removes the floci
    /// container; the server thread ends with the test process.
    struct TestServer {
        _infra: LocalInfra,
        _config_dir: tempfile::TempDir,
    }

    async fn start_server() -> TestServer {
        // Set CWD to workspace root so relative paths in bootstrap work.
        let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("integration-tests must be inside workspace");
        std::env::set_current_dir(workspace_root).expect("Failed to set CWD to workspace root");

        let infra = internal_api_local::local_setup::start_local_infrastructure()
            .await
            .expect("Failed to start local infrastructure");

        initialize_project_id_and_region().await;

        let port = internal_api_local::local_setup::start_test_server();

        std::env::set_var(
            "INFRAWEAVE_API_ENDPOINT",
            format!("http://127.0.0.1:{}", port),
        );

        // Keep tokens.json out of the user's ~/.infraweave and away from other
        // test processes running in parallel.
        let config_dir = tempfile::tempdir().expect("Failed to create config dir");
        std::env::set_var("INFRAWEAVE_CONFIG_DIR", config_dir.path());

        // Write a tokens.json with the "local" sentinel to bypass JWT validation.
        let tokens_path =
            env_utils::config_path::get_token_path().expect("Failed to get token path");
        let tokens_json = serde_json::json!({
            "access_token": "local",
            "id_token": "local",
            "refresh_token": null,
            "expires_at": null,
            "api_endpoint": format!("http://127.0.0.1:{}", port),
            "region": null
        });
        std::fs::write(&tokens_path, tokens_json.to_string()).expect("Failed to write tokens.json");

        // Give the server a moment to start accepting connections.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        TestServer {
            _infra: infra,
            _config_dir: config_dir,
        }
    }

    // ── Module tests ────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_http_list_modules() {
        let _server = start_server().await;

        // The scaffold seeds s3bucket-simple on the "stable" track
        let modules = http_client::http_get_all_latest_modules("stable")
            .await
            .expect("http_get_all_latest_modules failed");

        assert!(!modules.is_empty(), "Expected at least one seeded module");

        let names: Vec<&str> = modules.iter().map(|m| m.module.as_str()).collect();
        assert!(
            names.iter().any(|n| n.contains("s3bucket")),
            "Expected seeded s3bucket module, got: {:?}",
            names
        );
    }

    #[tokio::test]
    async fn test_http_get_module_version() {
        let _server = start_server().await;

        let module = http_client::http_get_module_version("stable", "s3bucketsimple", "1.0.0")
            .await
            .expect("http_get_module_version failed");

        assert_eq!(module.module, "s3bucketsimple");
        assert_eq!(module.version, "1.0.0");
    }

    #[tokio::test]
    async fn test_http_get_module_version_not_found() {
        let _server = start_server().await;

        let result =
            http_client::http_get_module_version("stable", "nonexistent-module", "0.0.0").await;

        assert!(result.is_err(), "Expected error for nonexistent module");
    }

    #[tokio::test]
    async fn test_http_get_all_versions_for_module() {
        let _server = start_server().await;

        let versions =
            http_client::http_get_all_versions_for_module("stable", "s3bucketsimple", false)
                .await
                .expect("http_get_all_versions_for_module failed");

        assert!(!versions.is_empty(), "Expected at least one version");
        assert!(versions.iter().any(|v| v.version == "1.0.0"));
    }

    // ── Provider tests ──────────────────────────────────────────────────

    #[tokio::test]
    async fn test_http_list_providers() {
        let _server = start_server().await;

        // The scaffold seeds the aws-5 provider
        let providers = http_client::http_get_all_latest_providers()
            .await
            .expect("http_get_all_latest_providers failed");

        assert!(
            !providers.is_empty(),
            "Expected at least one seeded provider"
        );
    }

    // ── Project tests ───────────────────────────────────────────────────

    #[tokio::test]
    async fn test_http_list_projects() {
        let _server = start_server().await;

        // In local mode with no JWT claims, get_projects filters out all
        // projects (no allowed_projects claim). The test verifies the HTTP
        // round-trip succeeds without error.
        let result = http_client::http_get_all_projects().await;
        assert!(
            result.is_ok(),
            "http_get_all_projects should succeed, got: {:?}",
            result.err()
        );
    }

    /// The region the local server runs in: `AWS_REGION`, else the default
    /// `start_local_infrastructure` sets. Never hard-code one here, or the
    /// tests break wherever the env names another region.
    fn region() -> String {
        std::env::var("AWS_REGION").unwrap_or_else(|_| "us-west-2".to_string())
    }

    // ── Deployment tests (protected routes) ─────────────────────────────

    #[tokio::test]
    async fn test_http_list_deployments_empty() {
        let _server = start_server().await;

        let region = region();
        // No deployments have been created, so the list should be empty
        let deployments = http_client::http_get_deployments("000000000000", &region)
            .await
            .expect("http_get_deployments failed");

        assert!(
            deployments.is_empty(),
            "Expected no deployments in fresh scaffold, got: {}",
            deployments.len()
        );
    }

    #[tokio::test]
    async fn test_http_describe_deployment_not_found() {
        let _server = start_server().await;

        let region = region();
        let result = http_client::http_describe_deployment(
            "000000000000",
            &region,
            "dev/staging",
            "nonexistent/deployment",
        )
        .await;

        // Should return null for a non-existent deployment (not crash)
        assert!(
            result.is_ok(),
            "Expected graceful handling of missing deployment, got: {:?}",
            result.err()
        );
        let value = result.unwrap();
        assert!(
            value.is_null() || value == serde_json::json!(null),
            "Expected null for non-existent deployment"
        );
    }

    // ── Policy tests ────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_http_list_policies_empty() {
        let _server = start_server().await;

        let policies = http_client::http_get_policies("dev")
            .await
            .expect("http_get_policies failed");

        assert!(
            policies.is_empty(),
            "Expected no policies in fresh scaffold"
        );
    }

    // ── Initiator on server-built payloads ─────────────────────────────
    //
    // /reapply, /apply with a raw claim, and /destroy by deployment id build
    // the deployment payload on the server. The record must name the
    // authenticated caller, not the server's own placeholder identity.

    const PROJECT: &str = "000000000000";
    const ENVIRONMENT: &str = "playground/initiator";
    const CALLER: &str = "initiator-test-sub";
    const PLACEHOLDER: &str = "arn:aws:iam::000000000000:user/local-user";

    /// POST as an authenticated person allowed into PROJECT, the way the API
    /// Gateway hands requests to the router: `x-auth-user` plus the verified
    /// claims. No `username` claim, so the caller is recorded as the sub.
    async fn post_as_caller(path: &str, body: serde_json::Value) -> (u16, String) {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let claims = serde_json::json!({ "sub": CALLER, "custom:allowed_projects": PROJECT });
        let endpoint = std::env::var("INFRAWEAVE_API_ENDPOINT").unwrap();
        let response = reqwest::Client::new()
            .post(format!("{}{}", endpoint, path))
            .header("content-type", "application/json")
            .header("x-auth-user", CALLER)
            .header(
                "x-infraweave-verified-claims",
                URL_SAFE_NO_PAD.encode(claims.to_string()),
            )
            .body(body.to_string())
            .send()
            .await
            .expect("request failed");
        let status = response.status().as_u16();
        (status, response.text().await.unwrap_or_default())
    }

    async fn workload_handler() -> env_common::interface::GenericCloudHandler {
        env_common::interface::GenericCloudHandler::workload(PROJECT, &region()).await
    }

    /// A finished deployment of the bootstrap module, started by someone else.
    async fn insert_finished_deployment(deployment_id: &str, name: &str) {
        use env_defs::{CloudProviderCommon, DeploymentResp, DeploymentStatus, Initiator};
        let deployment = DeploymentResp {
            epoch: 0,
            deployment_id: deployment_id.to_string(),
            status: DeploymentStatus::Successful,
            job_id: "finished-job-id".to_string(),
            environment: ENVIRONMENT.to_string(),
            project_id: PROJECT.to_string(),
            region: region(),
            module: "s3bucketsimple".to_string(),
            module_version: "1.0.0".to_string(),
            module_type: "module".to_string(),
            module_track: "stable".to_string(),
            drift_detection: Default::default(),
            next_drift_check_epoch: -1,
            has_drifted: false,
            variables: serde_json::json!({ "bucket_name": name, "enable_acl": false }),
            output: serde_json::json!({}),
            policy_results: vec![],
            error_text: String::new(),
            deleted: false,
            dependencies: vec![],
            initiated_by: Initiator::User("someone-earlier".to_string()),
            cpu: "1024".to_string(),
            memory: "4096".to_string(),
            reference: "https://example.com/claim.yaml".to_string(),
            tf_resources: None,
            runtime_context: vec![],
            extra_data: Default::default(),
        };
        workload_handler()
            .await
            .set_deployment(&deployment, false)
            .await
            .expect("set_deployment failed");
    }

    async fn recorded_initiator(deployment_id: &str) -> String {
        use env_defs::CloudProvider;
        workload_handler()
            .await
            .get_deployment(deployment_id, ENVIRONMENT, false)
            .await
            .expect("get_deployment failed")
            .expect("deployment not found")
            .initiated_by
            .to_string()
    }

    fn assert_recorded_caller(initiated_by: &str) {
        assert_ne!(initiated_by, format!("User | {}", PLACEHOLDER));
        assert_eq!(initiated_by, format!("User | {}", CALLER));
    }

    #[tokio::test]
    async fn test_http_reapply_records_the_caller() {
        let _server = start_server().await;
        let deployment_id = "s3bucketsimple/reapply-bucket";
        insert_finished_deployment(deployment_id, "reapply-bucket").await;

        let (status, body) = post_as_caller(
            "/api/v1/reapply",
            serde_json::json!({
                "project": PROJECT,
                "region": region(),
                "environment": ENVIRONMENT,
                "deployment_id": deployment_id,
            }),
        )
        .await;
        assert_eq!(status, 200, "reapply failed: {}", body);

        assert_recorded_caller(&recorded_initiator(deployment_id).await);
    }

    #[tokio::test]
    async fn test_http_apply_raw_claim_records_the_caller() {
        let _server = start_server().await;
        let claim = format!(
            "apiVersion: infraweave.io/v1\n\
             kind: S3BucketSimple\n\
             metadata:\n  name: raw-claim-bucket\n\
             spec:\n  moduleVersion: 1.0.0\n  region: {}\n  variables:\n    bucketName: raw-claim-bucket\n",
            region()
        );

        let (status, body) = post_as_caller(
            "/api/v1/apply",
            serde_json::json!({
                "project": PROJECT,
                "environment": ENVIRONMENT,
                "claim": claim,
            }),
        )
        .await;
        assert_eq!(status, 200, "apply failed: {}", body);

        assert_recorded_caller(&recorded_initiator("s3bucketsimple/raw-claim-bucket").await);
    }

    #[tokio::test]
    async fn test_http_destroy_by_id_records_the_caller() {
        let _server = start_server().await;
        let deployment_id = "s3bucketsimple/destroy-bucket";
        insert_finished_deployment(deployment_id, "destroy-bucket").await;

        let (status, body) = post_as_caller(
            "/api/v1/destroy",
            serde_json::json!({
                "project": PROJECT,
                "region": region(),
                "environment": ENVIRONMENT,
                "deployment_id": deployment_id,
            }),
        )
        .await;
        assert_eq!(status, 200, "destroy failed: {}", body);

        assert_recorded_caller(&recorded_initiator(deployment_id).await);
    }
}
