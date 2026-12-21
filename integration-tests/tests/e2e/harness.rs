//! InfraWeave's own AWS infrastructure (`terraform/aws/central` and
//! `terraform/aws/workload`) installed into floci with IAM enforcement on, so
//! tests can check what the real roles and policies allow.
//!
//! One installation serves every test of a run: the first test process to take
//! the lock starts floci, applies the Terraform in `integration-tests/tests/e2e/terraform/aws`
//! and records the result; later processes attach to it. The floci container
//! outlives that first process and is removed by the run's reaper (see `reaper`).
//!
//! The harness installs with account-root credentials, which floci does not
//! subject to IAM enforcement. Everything a test checks must run as a role:
//! start from [`AwsHarness::api_role_config`], the internal-api Lambda's role.

use aws_config::{BehaviorVersion, Region, SdkConfig};
use aws_credential_types::provider::SharedCredentialsProvider;
use aws_credential_types::Credentials;
use integration_tests::reaper::{ensure_reaper, lock, run_dir, state_dir};
use integration_tests::scaffold::{
    container_labels, get_image_name, integration_tests_dir, FLOCI_IMAGE, FLOCI_PORT,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::{runners::AsyncRunner, GenericImage, ImageExt};

/// floci before 2.7 does not carry AssumeRole session tags into policy
/// evaluation, which InfraWeave's account scoping depends on. The other
/// integration tests stay on `scaffold::FLOCI_TAG`.
pub const FLOCI_E2E_TAG: &str = "2.7.0";
/// floci's management account; the Organization and central install live here.
pub const CENTRAL_ACCOUNT_ID: &str = "111111111111";
pub const REGION: &str = "us-west-2";
pub const ENVIRONMENT: &str = "dev";
/// Public DNS name whose every subdomain resolves to 127.0.0.1.
const FLOCI_HOSTNAME: &str = "localhost.floci.io";

/// Role the internal-api Lambda runs as, in the central account.
pub const API_ROLE: &str = "infraweave_api_role-dev";

/// Statement added to the API role's trust policy so the harness can act as the
/// Lambda; the role otherwise trusts only lambda.amazonaws.com.
const HARNESS_TRUST_SID: &str = "AwsHarnessActsAsLambda";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AwsHarness {
    /// Host-reachable floci endpoint.
    pub endpoint: String,
    pub central_account_id: String,
    /// The two workload accounts, members of the central account's Organization.
    pub workload_a: String,
    pub workload_b: String,
}

impl AwsHarness {
    /// SDK config for `credentials` against floci.
    pub fn config(&self, credentials: Credentials) -> SdkConfig {
        SdkConfig::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new(REGION))
            .endpoint_url(&self.endpoint)
            .credentials_provider(SharedCredentialsProvider::new(credentials))
            .build()
    }

    /// Root of `account`: not subject to IAM enforcement, so for setup only.
    pub fn root_config(&self, account: &str) -> SdkConfig {
        self.config(Credentials::new(account, "floci", None, None, "e2e-root"))
    }

    /// The internal-api Lambda's own credentials: a session of [`API_ROLE`].
    pub async fn api_role_config(&self) -> SdkConfig {
        let root = self.root_config(&self.central_account_id);
        let response = aws_sdk_sts::Client::new(&root)
            .assume_role()
            .role_arn(self.role_arn(&self.central_account_id, API_ROLE))
            .role_session_name("e2e-lambda")
            .send()
            .await
            .expect("Failed to assume the API role");
        let config = self.config(session_credentials(response.credentials()));

        // Requests that only appear to run as the role prove nothing.
        let identity = aws_sdk_sts::Client::new(&config)
            .get_caller_identity()
            .send()
            .await
            .expect("Failed to read the API role session's identity");
        let expected = format!(
            "arn:aws:sts::{}:assumed-role/{}/",
            self.central_account_id, API_ROLE
        );
        assert!(
            identity.arn().unwrap_or_default().starts_with(&expected),
            "Expected a session of {API_ROLE}, got {:?}",
            identity.arn()
        );
        config
    }

    pub fn role_arn(&self, account: &str, role_name: &str) -> String {
        format!("arn:aws:iam::{account}:role/{role_name}")
    }
}

/// SDK credentials from an STS response.
pub fn session_credentials(credentials: Option<&aws_sdk_sts::types::Credentials>) -> Credentials {
    let credentials = credentials.expect("STS returned no credentials");
    Credentials::new(
        credentials.access_key_id(),
        credentials.secret_access_key(),
        Some(credentials.session_token().to_string()),
        None,
        "e2e-session",
    )
}

/// The installation shared by this run's tests, installing it first if needed.
pub async fn aws_harness() -> AwsHarness {
    let dir = run_dir();
    let state_path = dir.join("e2e-aws.json");
    // Attaching processes hold a reaper connection too, or the last test running
    // would see floci reaped under it.
    ensure_reaper().await;
    let _lock = lock(&dir, "e2e-aws").await;

    if let Some(harness) = read_state(&state_path) {
        if is_alive(&harness.endpoint) {
            return harness;
        }
        let _ = tokio::fs::remove_file(&state_path).await;
    }

    let harness = install(&dir.join("e2e-aws")).await;
    write_state(&state_path, &harness);
    harness
}

async fn install(work_dir: &Path) -> AwsHarness {
    // A failed attempt may have left state behind; nextest retries start over.
    let _ = tokio::fs::remove_dir_all(work_dir).await;

    let (image, tag) = get_image_name(FLOCI_IMAGE, FLOCI_E2E_TAG);
    let container = GenericImage::new(&image, &tag)
        .with_exposed_port(FLOCI_PORT.tcp())
        .with_wait_for(WaitFor::message_on_stdout(format!(
            "Listening on: http://0.0.0.0:{FLOCI_PORT}"
        )))
        .with_labels(container_labels())
        .with_env_var("FLOCI_DEFAULT_REGION", REGION)
        .with_env_var("FLOCI_STORAGE_MODE", "memory")
        .with_env_var("FLOCI_SERVICES_UI_ENABLED", "false")
        .with_env_var("FLOCI_SERVICES_IAM_ENFORCEMENT_ENABLED", "true")
        // RunTask is still authorized (PassRole included); the task just doesn't
        // start a container, so floci needs no Docker socket.
        .with_env_var("FLOCI_SERVICES_ECS_MOCK", "true")
        .start()
        .await
        .expect("Failed to start floci");
    let port = container.get_host_port_ipv4(FLOCI_PORT).await.unwrap();
    // Some clients put the account id in front of the host (S3 Control:
    // <account>.<host>), which an IP can't take. floci's wildcard name resolves
    // every subdomain to 127.0.0.1.
    let endpoint = format!("http://{FLOCI_HOSTNAME}:{port}");

    let roots = integration_tests_dir()
        .join("tests")
        .join("e2e")
        .join("terraform")
        .join("aws");
    let common_vars = [
        ("central_account_id", CENTRAL_ACCOUNT_ID.to_string()),
        ("region", REGION.to_string()),
    ];

    let org = Stage::new(&roots, work_dir, "org", &endpoint);
    org.apply(&common_vars).await;
    let workload_accounts: BTreeMap<String, String> =
        serde_json::from_str(&org.output("workload_account_ids").await)
            .expect("Unexpected workload_account_ids output");

    let platform = Stage::new(&roots, work_dir, "platform", &endpoint);
    let mut platform_vars = common_vars.to_vec();
    platform_vars.push(("environment", ENVIRONMENT.to_string()));
    platform_vars.push((
        "workload_account_ids",
        serde_json::to_string(&workload_accounts).unwrap(),
    ));
    platform.apply(&platform_vars).await;

    let harness = AwsHarness {
        endpoint,
        central_account_id: CENTRAL_ACCOUNT_ID.to_string(),
        workload_a: workload_accounts["a"].clone(),
        workload_b: workload_accounts["b"].clone(),
    };
    trust_harness_as_lambda(&harness).await;

    // Keep floci running for the other test processes.
    std::mem::forget(container);
    harness
}

/// Lets the central account's root assume [`API_ROLE`], keeping its other statements.
async fn trust_harness_as_lambda(harness: &AwsHarness) {
    let iam = aws_sdk_iam::Client::new(&harness.root_config(&harness.central_account_id));
    let role = iam
        .get_role()
        .role_name(API_ROLE)
        .send()
        .await
        .expect("API role missing after install");
    let document = role
        .role()
        .and_then(|role| role.assume_role_policy_document())
        .expect("API role has no trust policy");
    // IAM returns policy documents URL-encoded; decoding plain JSON is a no-op.
    let document = percent_encoding::percent_decode_str(document)
        .decode_utf8()
        .expect("API role trust policy is not UTF-8");
    let mut policy: serde_json::Value =
        serde_json::from_str(&document).expect("API role trust policy is not JSON");
    let statements = policy["Statement"]
        .as_array_mut()
        .expect("API role trust policy has no Statement list");
    statements.retain(|statement| statement["Sid"] != HARNESS_TRUST_SID);
    statements.push(serde_json::json!({
        "Sid": HARNESS_TRUST_SID,
        "Effect": "Allow",
        "Principal": { "AWS": format!("arn:aws:iam::{}:root", harness.central_account_id) },
        "Action": "sts:AssumeRole",
    }));
    iam.update_assume_role_policy()
        .role_name(API_ROLE)
        .policy_document(policy.to_string())
        .send()
        .await
        .expect("Failed to let the harness assume the API role");
}

/// One Terraform root of the harness, with its state and `.terraform` in the
/// run's work dir so the repository stays clean.
struct Stage {
    root: std::path::PathBuf,
    data_dir: std::path::PathBuf,
    endpoint: String,
}

impl Stage {
    fn new(roots: &Path, work_dir: &Path, name: &str, endpoint: &str) -> Self {
        Stage {
            root: roots.join(name),
            data_dir: work_dir.join(name),
            endpoint: endpoint.to_string(),
        }
    }

    async fn apply(&self, vars: &[(&str, String)]) {
        tokio::fs::create_dir_all(&self.data_dir).await.unwrap();
        let state = self.data_dir.join("terraform.tfstate");
        self.run(
            "init",
            &[
                "init".to_string(),
                "-input=false".to_string(),
                format!("-backend-config=path={}", state.display()),
            ],
        )
        .await;

        let mut args = vec![
            "apply".to_string(),
            "-auto-approve".to_string(),
            "-input=false".to_string(),
            "-parallelism=30".to_string(),
        ];
        for (name, value) in vars {
            args.push("-var".to_string());
            args.push(format!("{name}={value}"));
        }
        self.run("apply", &args).await;
    }

    async fn output(&self, name: &str) -> String {
        self.run(
            "output",
            &["output".to_string(), "-json".to_string(), name.to_string()],
        )
        .await
    }

    /// Runs tofu in this stage, returning stdout; panics with the log on failure.
    async fn run(&self, step: &str, args: &[String]) -> String {
        let mut command = tokio::process::Command::new(
            std::env::var("INFRAWEAVE_TF_CMD").unwrap_or_else(|_| "tofu".to_string()),
        );
        command
            .arg(format!("-chdir={}", self.root.display()))
            .args(args)
            .arg("-no-color")
            .env("TF_DATA_DIR", self.data_dir.join(".terraform"))
            .env("TF_IN_AUTOMATION", "1")
            .env("TF_PLUGIN_CACHE_DIR", plugin_cache_dir())
            .env("AWS_ENDPOINT_URL", &self.endpoint)
            // Only the provider blocks' floci credentials and the endpoint above.
            .env("AWS_CONFIG_FILE", "/dev/null")
            .env("AWS_SHARED_CREDENTIALS_FILE", "/dev/null");
        for (key, _) in std::env::vars() {
            let ambient = matches!(
                key.as_str(),
                "AWS_PROFILE" | "AWS_ACCESS_KEY_ID" | "AWS_SECRET_ACCESS_KEY" | "AWS_SESSION_TOKEN"
            ) || key.starts_with("AWS_ENDPOINT_URL_");
            if ambient {
                command.env_remove(&key);
            }
        }

        let output = command
            .output()
            .await
            .unwrap_or_else(|e| panic!("Failed to run tofu {step}: {e}. Is OpenTofu installed?"));
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let log = self.data_dir.join(format!("{step}.log"));
        let _ = tokio::fs::write(&log, format!("{stdout}\n{stderr}")).await;
        if !output.status.success() {
            panic!(
                "tofu {step} failed in {} (log: {}):\n{}",
                self.root.display(),
                log.display(),
                tail(&format!("{stdout}\n{stderr}"), 60)
            );
        }
        stdout
    }
}

/// The AWS provider is several hundred MB; without a cache every run would
/// download it again into its own work dir.
fn plugin_cache_dir() -> std::path::PathBuf {
    let dir = std::env::var_os("TF_PLUGIN_CACHE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| state_dir().join("tf-plugin-cache"));
    std::fs::create_dir_all(&dir).expect("Failed to create the OpenTofu plugin cache dir");
    dir
}

fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

fn is_alive(endpoint: &str) -> bool {
    endpoint
        .trim_start_matches("http://")
        .to_socket_addrs()
        .ok()
        .and_then(|mut addrs| addrs.next())
        .is_some_and(|addr| TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok())
}

fn read_state(path: &Path) -> Option<AwsHarness> {
    let content = std::fs::read_to_string(path).ok()?;
    Some(serde_json::from_str(&content).expect("Corrupt e2e harness state"))
}

fn write_state(path: &Path, harness: &AwsHarness) {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string(harness).unwrap())
        .expect("Failed to write e2e harness state");
    std::fs::rename(&tmp, path).expect("Failed to write e2e harness state");
}
