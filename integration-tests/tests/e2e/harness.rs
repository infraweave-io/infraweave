//! InfraWeave's own AWS infrastructure (`terraform/aws/central` and
//! `terraform/aws/workload`) installed into floci with IAM enforcement on, so
//! tests can check what the real roles and policies allow, and use the web API
//! as a signed-in user would: a Cognito token, API Gateway's JWT authorizer,
//! then the internal-api Lambda built from this checkout.
//!
//! One installation serves every test of a run: the first test process to take
//! the lock starts floci, applies the Terraform in `integration-tests/tests/e2e/terraform/aws`
//! and records the result; later processes attach to it. The floci container
//! outlives that first process and is removed by the run's reaper (see `reaper`).
//!
//! The harness installs with account-root credentials, which floci does not
//! subject to IAM enforcement. Everything a test checks must run as a role:
//! start from [`AwsHarness::api_role_config`], the internal-api Lambda's role,
//! or go through the web API, where the Lambda runs as that role.
//!
//! floci listens on the same port inside its container as on the host, so the
//! URLs it hands out (token issuer, API endpoint, presigned URLs, the endpoint
//! it gives Lambda functions) work from both sides.

use aws_config::{BehaviorVersion, Region, SdkConfig};
use aws_credential_types::provider::SharedCredentialsProvider;
use aws_credential_types::Credentials;
use integration_tests::reaper::{
    ensure_reaper, floci_namespace, lock, run_dir, run_id, state_dir, RUN_LABEL,
};
use integration_tests::scaffold::{
    container_labels, get_image_name, integration_tests_dir, FLOCI_IMAGE,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;
use testcontainers::core::{IntoContainerPort, Mount, WaitFor};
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
/// The internal-api Lambda behind the web API.
pub const API_FUNCTION: &str = "infraweave-central-api-dev";
/// The workload accounts' runner cluster.
pub const RUNNER_CLUSTER: &str = "terraform-ecs-cluster-dev";
/// The only user the harness's publish policy lets publish.
pub const PUBLISHER: &str = "publisher";
/// Password of every user the harness signs in.
const PASSWORD: &str = "Harness-Passw0rd!";
/// Image the harness builds the internal-api Lambda into.
const INTERNAL_API_IMAGE: &str = "infraweave-test/internal-api";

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
    /// The web API: API Gateway with its JWT authorizer, then the internal-api Lambda.
    pub api_endpoint: String,
    /// The Cognito pool and app client whose ID tokens the web API accepts.
    pub user_pool_id: String,
    pub user_pool_client_id: String,
}

/// What signing in to the user pool returns.
#[derive(Clone, Debug)]
pub struct SignedIn {
    pub username: String,
    pub id_token: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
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

    /// Creates `username` in the user pool and signs in as them. `allowed_projects`
    /// becomes the `custom:allowed_projects` claim; `None` leaves it out.
    pub async fn sign_in_new_user(
        &self,
        username: &str,
        allowed_projects: Option<&str>,
    ) -> SignedIn {
        use aws_sdk_cognitoidentityprovider::types::{
            AttributeType, AuthFlowType, MessageActionType,
        };
        let cognito = aws_sdk_cognitoidentityprovider::Client::new(
            &self.root_config(&self.central_account_id),
        );
        let attribute = |name: &str, value: &str| {
            AttributeType::builder()
                .name(name)
                .value(value)
                .build()
                .unwrap()
        };
        let mut attributes = vec![attribute("email", &format!("{username}@example.test"))];
        if let Some(projects) = allowed_projects {
            attributes.push(attribute("custom:allowed_projects", projects));
        }
        cognito
            .admin_create_user()
            .user_pool_id(&self.user_pool_id)
            .username(username)
            .set_user_attributes(Some(attributes))
            .message_action(MessageActionType::Suppress)
            .send()
            .await
            .unwrap_or_else(|e| panic!("Failed to create user {username}: {e:?}"));
        cognito
            .admin_set_user_password()
            .user_pool_id(&self.user_pool_id)
            .username(username)
            .password(PASSWORD)
            .permanent(true)
            .send()
            .await
            .unwrap_or_else(|e| panic!("Failed to set {username}'s password: {e:?}"));

        let response = cognito
            .initiate_auth()
            .client_id(&self.user_pool_client_id)
            .auth_flow(AuthFlowType::UserPasswordAuth)
            .auth_parameters("USERNAME", username)
            .auth_parameters("PASSWORD", PASSWORD)
            .send()
            .await
            .unwrap_or_else(|e| panic!("Failed to sign in as {username}: {e:?}"));
        let result = response
            .authentication_result()
            .unwrap_or_else(|| panic!("Signing in as {username} returned a challenge"));
        SignedIn {
            username: username.to_string(),
            id_token: result.id_token().expect("No ID token").to_string(),
            access_token: result.access_token().expect("No access token").to_string(),
            refresh_token: result.refresh_token().map(str::to_string),
        }
    }

    /// Points the CLI's HTTP mode, in this process, at the web API as `user`:
    /// the `tokens.json` that `infraweave login` would write, in `config_dir`.
    pub fn use_cli_as(&self, user: &SignedIn, config_dir: &Path) {
        std::fs::create_dir_all(config_dir).expect("Failed to create the CLI config dir");
        let tokens = serde_json::json!({
            "access_token": user.access_token,
            "id_token": user.id_token,
            "refresh_token": user.refresh_token,
            "expires_at": null,
            "api_endpoint": self.api_endpoint,
            "region": REGION,
        });
        std::fs::write(config_dir.join("tokens.json"), tokens.to_string())
            .expect("Failed to write tokens.json");
        std::env::set_var("INFRAWEAVE_CONFIG_DIR", config_dir);
        std::env::set_var("INFRAWEAVE_API_ENDPOINT", &self.api_endpoint);
        // What a user's shell has: no cloud provider, so the CLI talks HTTP only.
        std::env::set_var("CLOUD_PROVIDER", "http");
    }

    /// The internal-api Lambda's log so far, for failure messages.
    pub async fn api_log(&self) -> String {
        tail(&self.full_api_log().await, 80)
    }

    /// Everything the internal-api Lambda has logged so far.
    pub async fn full_api_log(&self) -> String {
        let logs = aws_sdk_cloudwatchlogs::Client::new(&self.root_config(&self.central_account_id));
        let group = format!("/aws/lambda/{API_FUNCTION}");
        let Ok(streams) = logs
            .describe_log_streams()
            .log_group_name(&group)
            .send()
            .await
        else {
            return format!("(no log group {group})");
        };
        let mut lines = Vec::new();
        for stream in streams.log_streams() {
            let Some(name) = stream.log_stream_name() else {
                continue;
            };
            if let Ok(events) = logs
                .get_log_events()
                .log_group_name(&group)
                .log_stream_name(name)
                .start_from_head(true)
                .send()
                .await
            {
                lines.extend(
                    events
                        .events()
                        .iter()
                        .filter_map(|event| event.message().map(str::to_string)),
                );
            }
        }
        lines.join("\n")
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

/// Providers and modules published through the web API by [`PUBLISHER`], once
/// per run. Leaves the CLI in this process signed in as the publisher.
pub async fn published_modules(harness: &AwsHarness) {
    let dir = run_dir();
    let done = dir.join("e2e-aws-published");
    let _lock = lock(&dir, "e2e-aws-publish").await;
    if done.exists() {
        return;
    }

    let publisher = harness.sign_in_new_user(PUBLISHER, None).await;
    harness.use_cli_as(&publisher, &dir.join("cli-publisher"));
    let handler = env_common::interface::GenericCloudHandler::workload("", REGION).await;
    let fixtures = integration_tests_dir();
    env_common::publish_provider(
        &handler,
        fixtures.join("providers/aws-5").to_str().unwrap(),
        None,
        None,
        Some("0.1.2"),
    )
    .await
    .expect("Failed to publish provider aws-5 through the web API");
    let (built, zip) = env_common::build_module(
        &handler,
        fixtures.join("modules/s3bucket-dev").to_str().unwrap(),
        false,
    )
    .await
    .expect("Failed to build module s3bucket-dev");
    env_common::publish_module(&handler, Some("0.1.2-dev+test.10"), "dev", built, zip)
        .await
        .expect("Failed to publish module s3bucket-dev through the web API");

    std::fs::write(&done, "").expect("Failed to record the publish");
}

async fn install(work_dir: &Path) -> AwsHarness {
    // A failed attempt may have left state behind; nextest retries start over.
    let _ = tokio::fs::remove_dir_all(work_dir).await;
    tokio::fs::create_dir_all(work_dir).await.unwrap();

    let internal_api_image = internal_api_image(work_dir).await;

    let port = free_port();
    // Cognito puts <base url>/<pool id> in its tokens' iss. API Gateway fetches
    // the keys from there, and the Lambda finds the token endpoint there to
    // refresh tokens. floci accepts a plain-HTTP issuer only at a literal
    // private address, so the issuer is floci's address on a network of its
    // own, which the containers floci starts join too.
    let (network, floci_ip) = create_network().await;
    let token_issuer_base_url = format!("http://{floci_ip}:{port}");
    let docker_socket = std::env::var("TESTCONTAINERS_DOCKER_SOCKET_OVERRIDE")
        .unwrap_or_else(|_| "/var/run/docker.sock".to_string());
    let (image, tag) = get_image_name(FLOCI_IMAGE, FLOCI_E2E_TAG);
    let container = GenericImage::new(&image, &tag)
        .with_exposed_port(port.tcp())
        .with_wait_for(WaitFor::message_on_stdout(format!(
            "Listening on: http://0.0.0.0:{port}"
        )))
        .with_mapped_port(port, port.tcp())
        .with_network(&network)
        .with_labels(container_labels())
        .with_env_var("QUARKUS_HTTP_PORT", port.to_string())
        .with_env_var("FLOCI_DEFAULT_REGION", REGION)
        // Unsigned calls (Cognito sign-in) go to the default account.
        .with_env_var("FLOCI_DEFAULT_ACCOUNT_ID", CENTRAL_ACCOUNT_ID)
        .with_env_var("FLOCI_BASE_URL", &token_issuer_base_url)
        .with_env_var("FLOCI_SECURITY_ALLOW_PRIVATE_JWT_TARGETS", "true")
        .with_env_var("FLOCI_STORAGE_MODE", "memory")
        .with_env_var("FLOCI_SERVICES_UI_ENABLED", "false")
        .with_env_var("FLOCI_SERVICES_IAM_ENFORCEMENT_ENABLED", "true")
        // RunTask is still authorized (PassRole included); the task just doesn't
        // start a container.
        .with_env_var("FLOCI_SERVICES_ECS_MOCK", "true")
        // Lambda functions run as containers floci starts; the reaper removes
        // them by this namespace.
        .with_mount(Mount::bind_mount(docker_socket, "/var/run/docker.sock"))
        .with_env_var("FLOCI_DOCKER_RESOURCE_NAMESPACE", floci_namespace())
        .with_env_var("FLOCI_SERVICES_DOCKER_NETWORK", &network)
        .start()
        .await
        .expect("Failed to start floci");
    let actual_ip = docker_output(&[
        "inspect",
        "--format",
        &format!("{{{{(index .NetworkSettings.Networks \"{network}\").IPAddress}}}}"),
        container.id(),
    ])
    .await;
    assert_eq!(
        actual_ip, floci_ip,
        "floci did not get the first address of {network}, so tokens name the wrong issuer"
    );
    // Some clients put the account id in front of the host (S3 Control:
    // <account>.<host>), which an IP can't take. floci's wildcard name resolves
    // every subdomain to 127.0.0.1; floci gives Lambda functions the same name.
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
    platform_vars.push(("internal_api_image_uri", internal_api_image));
    platform_vars.push(("token_issuer_base_url", token_issuer_base_url));
    platform.apply(&platform_vars).await;
    let output =
        |raw: String| -> String { serde_json::from_str(&raw).expect("Unexpected platform output") };

    let harness = AwsHarness {
        endpoint,
        central_account_id: CENTRAL_ACCOUNT_ID.to_string(),
        workload_a: workload_accounts["a"].clone(),
        workload_b: workload_accounts["b"].clone(),
        api_endpoint: output(platform.output("api_endpoint").await),
        user_pool_id: output(platform.output("user_pool_id").await),
        user_pool_client_id: output(platform.output("user_pool_client_id").await),
    };
    trust_harness_as_lambda(&harness).await;

    // Keep floci running for the other test processes.
    std::mem::forget(container);
    harness
}

/// The internal-api Lambda image, as the release builds it: the static musl
/// binary in `internal-api/Dockerfile.lambda.debian`. For the Docker host's
/// architecture, whatever the central module declares; floci runs the image as is.
///
/// `INFRAWEAVE_INTERNAL_API_IMAGE` names a ready image instead;
/// `INFRAWEAVE_INTERNAL_API_BINARY` a ready binary. Otherwise the binary is
/// built with `cross`, as the release does (incremental after the first time).
async fn internal_api_image(work_dir: &Path) -> String {
    if let Ok(image) = std::env::var("INFRAWEAVE_INTERNAL_API_IMAGE") {
        return image;
    }
    let arch = docker_arch().await;
    let binary = match std::env::var_os("INFRAWEAVE_INTERNAL_API_BINARY") {
        Some(path) => PathBuf::from(path),
        None => cross_build_internal_api(&arch, work_dir).await,
    };

    // The Dockerfile copies binaries/internal-api-aws-unified-<os>-<arch>-musl.
    let context = work_dir.join("internal-api-image");
    let binaries = context.join("binaries");
    tokio::fs::create_dir_all(&binaries).await.unwrap();
    tokio::fs::copy(
        &binary,
        binaries.join(format!("internal-api-aws-unified-linux-{arch}-musl")),
    )
    .await
    .unwrap_or_else(|e| panic!("Failed to copy {}: {e}", binary.display()));

    let image = format!("{INTERNAL_API_IMAGE}:{}", run_id().to_lowercase());
    let dockerfile = workspace_dir().join("internal-api/Dockerfile.lambda.debian");
    run_logged(
        tokio::process::Command::new("docker")
            .arg("build")
            .arg("--platform")
            .arg(format!("linux/{arch}"))
            .arg("--file")
            .arg(&dockerfile)
            // The reaper removes the image with the run's containers.
            .arg("--label")
            .arg(format!("{RUN_LABEL}={}", run_id()))
            .arg("--tag")
            .arg(&image)
            .arg(&context),
        &work_dir.join("internal-api-image.log"),
        "docker build of the internal-api image",
    )
    .await;
    image
}

async fn cross_build_internal_api(arch: &str, work_dir: &Path) -> PathBuf {
    let target = match arch {
        "arm64" => "aarch64-unknown-linux-musl",
        "amd64" => "x86_64-unknown-linux-musl",
        other => panic!("No internal-api build for Docker architecture {other}"),
    };
    let workspace = workspace_dir();
    // No -p: building the package alone drops the workspace's vendored OpenSSL.
    run_logged(
        tokio::process::Command::new("cross")
            .current_dir(&workspace)
            .args(["build", "--release", "--locked", "--target", target])
            .args(["--bin", "internal-api-aws-unified"]),
        &work_dir.join("internal-api-build.log"),
        "cross build of internal-api (set INFRAWEAVE_INTERNAL_API_BINARY to skip it)",
    )
    .await;
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.join("target"))
        .join(target)
        .join("release/internal-api-aws-unified")
}

async fn docker_arch() -> String {
    docker_output(&["version", "--format", "{{.Server.Arch}}"]).await
}

fn workspace_dir() -> PathBuf {
    integration_tests_dir()
        .parent()
        .expect("integration-tests is inside the workspace")
        .to_path_buf()
}

/// Runs `command`, writing its output to `log`; panics with the log's tail on failure.
async fn run_logged(command: &mut tokio::process::Command, log: &Path, what: &str) {
    let output = command
        .output()
        .await
        .unwrap_or_else(|e| panic!("Failed to run the {what}: {e}"));
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = tokio::fs::write(log, &text).await;
    if !output.status.success() {
        panic!(
            "The {what} failed (log: {}):\n{}",
            log.display(),
            tail(&text, 40)
        );
    }
}

/// A Docker network of this run, with a subnet of its own, and the address its
/// first container (floci) gets: Docker hands out addresses in order.
async fn create_network() -> (String, String) {
    // A name per attempt: a failed install leaves its network behind until the
    // reaper removes it, and Docker refuses a second one with the same name.
    let name = format!("{}-{:08x}", floci_namespace(), rand::random::<u32>());
    let mut last_error = String::new();
    for _ in 0..20 {
        let (x, y) = (rand::random::<u8>(), rand::random::<u8>());
        let output = tokio::process::Command::new("docker")
            .args(["network", "create", "--driver", "bridge"])
            .arg("--subnet")
            .arg(format!("10.{x}.{y}.0/24"))
            // The reaper removes the network after the run's containers.
            .arg("--label")
            .arg(format!("{RUN_LABEL}={}", run_id()))
            .arg(&name)
            .output()
            .await
            .expect("Failed to run docker network create");
        if output.status.success() {
            return (name, format!("10.{x}.{y}.2"));
        }
        last_error = String::from_utf8_lossy(&output.stderr).to_string();
        // Another network holds the subnet; try another.
        if !last_error.contains("overlap") {
            break;
        }
    }
    panic!("Failed to create the Docker network {name}: {last_error}");
}

async fn docker_output(args: &[&str]) -> String {
    let output = tokio::process::Command::new("docker")
        .args(args)
        .output()
        .await
        .expect("Failed to run docker");
    assert!(
        output.status.success(),
        "docker {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A port free on the host now, for floci to listen on inside and outside its container.
fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .expect("Failed to find a free port")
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
