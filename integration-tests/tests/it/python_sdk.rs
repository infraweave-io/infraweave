//! Integration test for the compiled `infraweave` Python SDK. Starts the local
//! backend (floci via testcontainers, seeded with the aws-5 provider and the
//! s3bucketsimple module), then runs infraweave_py/tests with pytest against an
//! already built wheel. uv supplies Python, pytest and the installed wheel.
//!
//! The module runs in `aws_direct` mode. (`http` mode discovers no modules at
//! import: NoCloudProvider::get_all_latest_module returns nothing.)
//!
//! apply()/destroy() block until the deployment is terminal. Instead of running
//! the real terraform_runner, the loop below impersonates it (start_runner is
//! short-circuited via TEST_MODE): it watches for the submitted deployment,
//! checks its payload, and marks it Successful so the SDK call returns.
//!
//! Ignored by default, since it needs a wheel. Locally:
//! `make python-sdk-integration-test`. In CI: the python-sdk job in ci.yml,
//! with the wheels a release ships.
//!
//! - `INFRAWEAVE_PY_WHEEL_DIR`: directory holding the wheel to test, and possibly
//!   wheels for other Python versions.
//! - `INFRAWEAVE_PY_VERSION`: Python to test on (default 3.11).

#[cfg(test)]
mod python_sdk_tests {
    use env_common::interface::GenericCloudHandler;
    use env_defs::{CloudProvider, CloudProviderCommon, DeploymentStatus};

    use std::path::{Path, PathBuf};
    use tokio::process::Command;

    /// Oldest Python we release a wheel for.
    const DEFAULT_PYTHON: &str = "3.11";
    const PYTEST: &str = "pytest==9.2.0";

    // Must match what `test_local_sdk.py::test_deployment_lifecycle` submits.
    const APPLY_ENV: &str = "python/dev"; // namespace "dev" is normalized to "python/dev"
    const APPLY_DEPLOYMENT_ID: &str = "s3bucketsimple/pytest-bucket"; // "<module>/<name>"
    const APPLY_VERSION: &str = "1.0.0";
    const APPLY_BUCKET_NAME: &str = "pytest-bucket-abc123";

    /// The wheel for `python` (e.g. "3.11") in `INFRAWEAVE_PY_WHEEL_DIR`, which may
    /// hold one wheel per Python version. Two for the same version is an error, so
    /// a stale wheel is never tested by accident.
    fn wheel_to_test(python: &str) -> PathBuf {
        let dir = std::env::var("INFRAWEAVE_PY_WHEEL_DIR").expect(
            "INFRAWEAVE_PY_WHEEL_DIR must name a directory holding the wheel to test; \
             run `make python-sdk-integration-test` to build one",
        );
        // Wheels are named <name>-<version>-<python>-<abi>-<platform>.whl
        let tag = format!("-cp{}-", python.replace('.', ""));
        let mut wheels: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("cannot read INFRAWEAVE_PY_WHEEL_DIR {dir}: {e}"))
            .map(|entry| entry.expect("failed to read wheel directory entry").path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(".whl") && name.contains(&tag))
            })
            .collect();
        assert_eq!(
            wheels.len(),
            1,
            "expected exactly one wheel for Python {python} in {dir}, found {wheels:?}"
        );
        // Absolute, since pytest runs from another directory.
        wheels
            .remove(0)
            .canonicalize()
            .expect("failed to resolve the wheel path")
    }

    /// Impersonates the terraform_runner: when the deployment is in-progress,
    /// checks the SDK submitted the expected payload, then marks it Successful so
    /// the blocking apply()/destroy() poll loop returns. Returns the job_id it
    /// completed this tick (each command — apply, destroy — is a distinct job), or
    /// None if nothing was in-progress. Uses get_deployment (exact-PK) since
    /// get_all_deployments' begins_with(PK, …) query is rejected.
    async fn complete_busy_deployment(handler: &GenericCloudHandler) -> Option<String> {
        let mut dep = match handler
            .get_deployment(APPLY_DEPLOYMENT_ID, APPLY_ENV, true)
            .await
        {
            Ok(Some(dep)) if dep.status.is_busy() => dep,
            _ => return None, // not submitted yet, already terminal, or backend not ready
        };

        assert_eq!(
            dep.module_version, APPLY_VERSION,
            "submitted claim has unexpected module version"
        );
        assert_eq!(
            dep.variables.get("bucket_name").and_then(|v| v.as_str()),
            Some(APPLY_BUCKET_NAME),
            "submitted claim has unexpected variables: {}",
            dep.variables
        );

        dep.status = DeploymentStatus::Successful;
        dep.error_text = String::new();
        if dep.output.is_null() {
            dep.output = serde_json::json!({});
        }
        let job_id = dep.job_id.clone();
        if let Err(e) = handler.set_deployment(&dep, false).await {
            eprintln!("fake runner: failed to mark deployment Successful: {}", e);
        }
        Some(job_id)
    }

    #[tokio::test]
    #[ignore = "needs a built wheel: make python-sdk-integration-test"]
    async fn test_python_sdk_against_local_backend() {
        let python =
            std::env::var("INFRAWEAVE_PY_VERSION").unwrap_or_else(|_| DEFAULT_PYTHON.to_string());
        // Before the backend starts, so a missing wheel fails at once.
        let wheel = wheel_to_test(&python);

        // Seeding resolves paths relative to the workspace root.
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("integration-tests must be inside the workspace");
        std::env::set_current_dir(workspace_root).expect("Failed to set CWD to workspace root");

        // Starts floci, bootstraps tables/buckets, seeds the provider + module,
        // and sets CLOUD_PROVIDER / AWS creds / endpoints in our env. Held until
        // the end of the test; dropping it removes the backend container.
        let _infra = internal_api_local::local_setup::start_local_infrastructure()
            .await
            .expect("Failed to start local infrastructure");

        env_common::interface::initialize_project_id_and_region().await;

        // Run outside the repo, so `import infraweave` finds the installed wheel and
        // not the source folder. The child inherits the endpoints and dummy
        // credentials start_local_infrastructure set in our env.
        let cwd = tempfile::tempdir().expect("failed to create temp dir");
        println!("Testing {} on Python {python}", wheel.display());
        let mut pytest = Command::new("uv")
            .args(["run", "--no-project", "--isolated", "--python", &python])
            .arg("--with")
            .arg(&wheel)
            .args(["--with", PYTEST, "python", "-m", "pytest", "-v"])
            .arg(workspace_root.join("infraweave_py/tests"))
            .current_dir(cwd.path())
            // TEST_MODE short-circuits start_runner (no ECS); the loop below plays
            // the runner. INFRAWEAVE_TEST_APPLY enables the deployment lifecycle
            // test, which only completes because of that loop.
            .env("TEST_MODE", "1")
            .env("INFRAWEAVE_TEST_APPLY", "1")
            // Keep a developer's own AWS setup out of the test.
            .env_remove("AWS_PROFILE")
            .env_remove("AWS_SESSION_TOKEN")
            .kill_on_drop(true)
            .spawn()
            .expect("failed to run `uv`; install it from https://docs.astral.sh/uv/");

        // Play the runner until pytest exits: once a second, complete any
        // in-progress deployment so the SDK's blocking calls can return.
        let handler = GenericCloudHandler::default().await;
        let mut completed_jobs: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let status = loop {
            tokio::select! {
                // wait() is cancel-safe, so re-polling it after the timer wins is fine.
                status = pytest.wait() => break status.expect("failed to wait for pytest"),
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {
                    if let Some(job_id) = complete_busy_deployment(&handler).await {
                        completed_jobs.insert(job_id);
                    }
                }
            }
        };

        assert!(status.success(), "Python SDK pytest failed ({status})");
        // Sanity: the fake runner actually completed at least one in-progress
        // deployment (so the payload assertions above ran).
        assert!(
            !completed_jobs.is_empty(),
            "harness never saw an in-progress deployment — the SDK apply path was \
             not exercised (did the deployment lifecycle test run?)"
        );

        // Explicitly confirm both commands ran — not just two jobs, but an apply
        // *and* a destroy. Each event records the command verbatim in its `event`
        // field; get_events uses an exact-PK query, so it works on the local backend.
        let commands: std::collections::HashSet<String> = handler
            .get_events(APPLY_DEPLOYMENT_ID, APPLY_ENV)
            .await
            .expect("failed to read deployment events")
            .into_iter()
            .map(|e| e.event)
            .collect();
        assert!(
            commands.contains("apply"),
            "no apply event recorded for the deployment; events seen: {commands:?}"
        );
        assert!(
            commands.contains("destroy"),
            "no destroy event recorded — the context-manager auto-destroy did not \
             run; events seen: {commands:?}"
        );
    }
}
