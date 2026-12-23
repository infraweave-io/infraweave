use env_common::interface::GenericCloudHandler;
use env_common::logic::{build_module, publish_module, publish_provider};
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::{runners::AsyncRunner, ContainerAsync, GenericImage, ImageExt};

/// Local AWS emulator serving DynamoDB and S3 from one endpoint.
pub const FLOCI_IMAGE: &str = "floci/floci";
pub const FLOCI_TAG: &str = "2.7.0";
pub const FLOCI_PORT: u16 = 4566;

pub struct LocalInfra {
    /// `None` when floci runs outside this process (`FLOCI_ENDPOINT`).
    pub floci: Option<ContainerAsync<GenericImage>>,
}

/// Whether to start the embedded floci container.
///
/// When `false`, the server skips local infrastructure and talks to whatever
/// cloud resources the process environment points at (e.g. a sourced `.env`
/// with real AWS credentials). Auth stays bypassed either way: that is the
/// policy `internal-api-local` builds its router with. Controlled by `LOCAL_INFRA`
/// (`1`/`true`/`yes`/`on`).
pub fn local_infra_enabled() -> bool {
    match std::env::var("LOCAL_INFRA") {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => false,
    }
}

pub async fn start_local_infrastructure() -> anyhow::Result<LocalInfra> {
    println!("Starting local infrastructure...");

    // FLOCI_ENDPOINT points at a floci that is already running, e.g. the one
    // `infraweave local up` starts next to this server's container.
    let (floci_container, floci_endpoint) = match std::env::var("FLOCI_ENDPOINT") {
        Ok(endpoint) => {
            let endpoint = format!("{}/", endpoint.trim_end_matches('/'));
            println!("Using floci at {}", endpoint);
            (None, endpoint)
        }
        Err(_) => {
            let container = GenericImage::new(FLOCI_IMAGE, FLOCI_TAG)
                .with_exposed_port(FLOCI_PORT.tcp())
                .with_wait_for(WaitFor::message_on_stdout(format!(
                    "Listening on: http://0.0.0.0:{}",
                    FLOCI_PORT
                )))
                .with_env_var("FLOCI_STORAGE_MODE", "memory")
                .with_env_var("FLOCI_SERVICES_UI_ENABLED", "false")
                .start()
                .await
                .map_err(|e| anyhow::anyhow!("Failed to start floci: {}", e))?;

            let floci_port = container.get_host_port_ipv4(FLOCI_PORT).await?;
            // Force use of localhost for Colima compatibility (avoids issues with non-localhost container hosts)
            let endpoint = format!("http://localhost:{}/", floci_port);
            println!("floci started at {}", endpoint);
            (Some(container), endpoint)
        }
    };

    // Set env vars so standard AWS SDK usage picks them up
    std::env::set_var("DYNAMODB_ENDPOINT", &floci_endpoint);
    std::env::set_var("DYNAMODB_ENDPOINT_URL", &floci_endpoint);
    std::env::set_var("AWS_ENDPOINT_URL_DYNAMODB", &floci_endpoint);
    std::env::set_var("MINIO_ENDPOINT", &floci_endpoint);
    std::env::set_var("AWS_ENDPOINT_URL_S3", &floci_endpoint);
    std::env::set_var("AWS_S3_FORCE_PATH_STYLE", "true");
    // Everything else (STS, ECS, SSM, CloudWatch Logs) goes to floci too, so
    // starting a runner takes the same assume-role + RunTask path as deployed.
    std::env::set_var("AWS_ENDPOINT_URL", &floci_endpoint);

    // Configure AWS auth for local; floci accepts any credentials
    std::env::set_var("AWS_ACCESS_KEY_ID", "test");
    std::env::set_var("AWS_SECRET_ACCESS_KEY", "test");

    // Set default business logic env vars if they are missing
    if std::env::var("CLOUD_PROVIDER").is_err() {
        std::env::set_var("CLOUD_PROVIDER", "aws");
    }
    if std::env::var("AWS_REGION").is_err() {
        std::env::set_var("AWS_REGION", "us-west-2");
    }
    if std::env::var("ENVIRONMENT").is_err() {
        std::env::set_var("ENVIRONMENT", "dev");
    }
    if std::env::var("INFRAWEAVE_ENVIRONMENT").is_err() {
        std::env::set_var("INFRAWEAVE_ENVIRONMENT", "dev");
    }
    if std::env::var("INFRAWEAVE_ENV").is_err() {
        std::env::set_var("INFRAWEAVE_ENV", "dev");
    }
    if std::env::var("ACCOUNT_ID").is_err() {
        std::env::set_var("ACCOUNT_ID", "000000000000");
    }

    if std::env::var("CENTRAL_ACCOUNT_ID").is_err() {
        std::env::set_var("CENTRAL_ACCOUNT_ID", "000000000000");
    }
    // The central account's scoped access roles (see env_aws_direct's
    // central_creds); bootstrap_workload creates them in floci.
    for (var, role) in CENTRAL_ACCESS_ROLES {
        if std::env::var(var).is_err() {
            let central = std::env::var("CENTRAL_ACCOUNT_ID").unwrap_or_default();
            let environment = std::env::var("ENVIRONMENT").unwrap_or_default();
            std::env::set_var(
                var,
                format!("arn:aws:iam::{}:role/{}-{}", central, role, environment),
            );
        }
    }
    if std::env::var("NOTIFICATION_TOPIC_ARN").is_err() {
        let region = std::env::var("AWS_REGION").unwrap_or_else(|_| "us-west-2".to_string());
        std::env::set_var(
            "NOTIFICATION_TOPIC_ARN",
            format!(
                "arn:aws:sns:{}:000000000000:infraweave-notifications",
                region
            ),
        );
    }

    // Bootstrap tables/buckets
    bootstrap_resources().await?;
    bootstrap_workload(&floci_endpoint).await?;

    Ok(LocalInfra {
        floci: floci_container,
    })
}

/// Roles the API assumes in a workload account (see `start_runner_cross_account`,
/// `get_job_status_cross_account` and `read_logs_cross_account`).
const WORKLOAD_ROLES: &[&str] = &["infraweave_api_execute_runner", "infraweave_api_read_log"];
/// Env var naming each central access role, and the role's local name.
const CENTRAL_ACCESS_ROLES: &[(&str, &str)] = &[
    (
        "INFRAWEAVE_WORKLOAD_ACCESS_ROLE_ARN",
        "infraweave_workload_access",
    ),
    (
        "INFRAWEAVE_PUBLISH_ACCESS_ROLE_ARN",
        "infraweave_publish_access",
    ),
];
const LOCAL_ECS_CLUSTER: &str = "infraweave-local";
/// Runner image for the seeded task definition unless INFRAWEAVE_RUNNER_IMAGE
/// says otherwise (`infraweave local up` always sets it).
const DEFAULT_RUNNER_IMAGE: &str = "ghcr.io/infraweave-io/infraweave/runner:latest";

/// Seeds what the workload terraform module creates for running deployments,
/// so a plan/apply launches a real runner container through floci's ECS:
/// the roles the API assumes, the ECS cluster and runner task definition, the
/// runner log group and the SSM parameters `start_runner_cross_account` reads.
///
/// Runner tasks only start when floci can reach Docker (`infraweave local up`
/// mounts the socket); without it the seeding still succeeds and RunTask fails.
async fn bootstrap_workload(floci_endpoint: &str) -> anyhow::Result<()> {
    use anyhow::Context;

    let region = std::env::var("AWS_REGION").unwrap_or_else(|_| "us-west-2".to_string());
    let environment = std::env::var("ENVIRONMENT").unwrap_or_else(|_| "dev".to_string());
    let account_id = std::env::var("ACCOUNT_ID").unwrap_or_else(|_| "000000000000".to_string());
    let central_account_id =
        std::env::var("CENTRAL_ACCOUNT_ID").unwrap_or_else(|_| account_id.clone());
    let runner_image = std::env::var("INFRAWEAVE_RUNNER_IMAGE")
        .unwrap_or_else(|_| DEFAULT_RUNNER_IMAGE.to_string());
    // How runner containers reach floci: floci's DNS answers this name on the
    // Docker network it launches tasks into, whereas `floci_endpoint` is this
    // process's own view.
    let task_floci_endpoint = std::env::var("RUNNER_FLOCI_ENDPOINT")
        .unwrap_or_else(|_| format!("http://localhost.floci.io:{}", FLOCI_PORT));

    let config = aws_config::from_env()
        .endpoint_url(floci_endpoint)
        .region(aws_config::Region::new(region.clone()))
        .load()
        .await;
    let iam = aws_sdk_iam::Client::new(&config);
    let ecs = aws_sdk_ecs::Client::new(&config);
    let ssm = aws_sdk_ssm::Client::new(&config);
    let logs = aws_sdk_cloudwatchlogs::Client::new(&config);

    // The notification topic (central's `infraweave-<env>`). Deployed, the
    // runner reaches it through the workload API; locally it talks to floci
    // directly and publishes itself, so it gets the ARN too.
    let topic_arn = std::env::var("NOTIFICATION_TOPIC_ARN")
        .context("NOTIFICATION_TOPIC_ARN should have a local default")?;
    let topic_name = topic_arn.rsplit(':').next().unwrap_or_default();
    aws_sdk_sns::Client::new(&config)
        .create_topic()
        .name(topic_name)
        .send()
        .await
        .with_context(|| format!("Failed to create SNS topic {}", topic_name))?;

    let trust_policy = serde_json::json!({
        "Version": "2012-10-17",
        "Statement": [{
            "Effect": "Allow",
            "Principal": { "AWS": format!("arn:aws:iam::{}:root", central_account_id) },
            // The central access roles are assumed with session tags.
            "Action": ["sts:AssumeRole", "sts:TagSession"]
        }]
    })
    .to_string();
    // floci keeps one IAM namespace here, as central and workload account are
    // the same local account.
    let role_names = WORKLOAD_ROLES
        .iter()
        .chain(CENTRAL_ACCESS_ROLES.iter().map(|(_, role)| role))
        .map(|role| format!("{}-{}", role, environment));
    for name in role_names {
        let result = iam
            .create_role()
            .role_name(&name)
            .assume_role_policy_document(&trust_policy)
            .send()
            .await;
        if let Err(e) = result {
            if !e
                .as_service_error()
                .is_some_and(|e| e.is_entity_already_exists_exception())
            {
                return Err(e).with_context(|| format!("Failed to create role {}", name));
            }
        }
    }

    // The runner's task role, as the workload module creates it
    // (ecs-infraweave-<region>-<env>-service-role): runners act as it (floci
    // vends task role credentials), and modules grant it access by that name.
    let task_role_name = format!("ecs-infraweave-{}-{}-service-role", region, environment);
    let ecs_tasks_trust = serde_json::json!({
        "Version": "2012-10-17",
        "Statement": [{
            "Effect": "Allow",
            "Principal": { "Service": "ecs-tasks.amazonaws.com" },
            "Action": "sts:AssumeRole"
        }]
    })
    .to_string();
    let task_role_arn = match iam
        .create_role()
        .role_name(&task_role_name)
        .assume_role_policy_document(&ecs_tasks_trust)
        .send()
        .await
    {
        Ok(created) => created.role().map(|r| r.arn().to_string()),
        Err(e)
            if e.as_service_error()
                .is_some_and(|e| e.is_entity_already_exists_exception()) =>
        {
            None
        }
        Err(e) => {
            return Err(e).with_context(|| format!("Failed to create role {}", task_role_name))
        }
    }
    .unwrap_or_else(|| format!("arn:aws:iam::{}:role/{}", account_id, task_role_name));

    ecs.create_cluster()
        .cluster_name(LOCAL_ECS_CLUSTER)
        .send()
        .await
        .context("Failed to create the ECS cluster")?;

    let log_group = format!("/infraweave/{}/{}/runner", region, environment);
    // Which providers' waits run faster in the runner, and by how much,
    // against floci only (`infraweave local up --speedup aws=10`; see
    // terraform_runner/fasttime). Unset is normal speed.
    let speedup = std::env::var("INFRAWEAVE_LOCAL_SPEEDUP").unwrap_or_default();
    if let Err(e) = logs
        .create_log_group()
        .log_group_name(&log_group)
        .send()
        .await
    {
        if !e
            .as_service_error()
            .is_some_and(|e| e.is_resource_already_exists_exception())
        {
            return Err(e).with_context(|| format!("Failed to create log group {}", log_group));
        }
    }

    // Mirrors the runner task definition in the workload terraform module,
    // plus the endpoints that point the runner (and terraform's S3 backend) at floci.
    use aws_sdk_ecs::types::{ContainerDefinition, KeyValuePair, LogConfiguration, LogDriver};
    let env = |name: &str, value: &str| KeyValuePair::builder().name(name).value(value).build();
    let container = ContainerDefinition::builder()
        .name("runner")
        .image(&runner_image)
        .essential(true)
        .cpu(1024)
        .memory(2048)
        .log_configuration(
            LogConfiguration::builder()
                .log_driver(LogDriver::Awslogs)
                .options("awslogs-group", &log_group)
                .options("awslogs-region", &region)
                .options("awslogs-stream-prefix", "ecs")
                .build()?,
        )
        .environment(env("LOG_LEVEL", "info"))
        .environment(env("ACCOUNT_ID", &account_id))
        .environment(env("TF_BUCKET", "tf-state"))
        .environment(env("INFRAWEAVE_ENV", &environment))
        .environment(env("REGION", &region))
        .environment(env("MODULE_NAME", "infraweave"))
        .environment(env("DYNAMODB_ENDPOINT", &task_floci_endpoint))
        .environment(env("AWS_ENDPOINT_URL_S3", &task_floci_endpoint))
        .environment(env("NOTIFICATION_TOPIC_ARN", &topic_arn))
        .environment(env("INFRAWEAVE_LOCAL_SPEEDUP", &speedup))
        .build();
    ecs.register_task_definition()
        .family(format!("infraweave-runner-{}", environment))
        .task_role_arn(&task_role_arn)
        .network_mode(aws_sdk_ecs::types::NetworkMode::Awsvpc)
        .requires_compatibilities(aws_sdk_ecs::types::Compatibility::Fargate)
        .cpu("1024")
        .memory("2048")
        .container_definitions(container)
        .send()
        .await
        .context("Failed to register the runner task definition")?;

    // RunTask checks the network configuration against EC2; floci comes with
    // a default VPC, so use its subnets and default security group.
    let ec2 = aws_sdk_ec2::Client::new(&config);
    let default_vpc = aws_sdk_ec2::types::Filter::builder()
        .name("default-for-az")
        .values("true")
        .build();
    let subnets: Vec<String> = ec2
        .describe_subnets()
        .filters(default_vpc)
        .send()
        .await
        .context("Failed to look up floci's default subnets")?
        .subnets()
        .iter()
        .filter_map(|s| s.subnet_id().map(str::to_string))
        .collect();
    if subnets.is_empty() {
        anyhow::bail!("floci has no default subnets to run runner tasks in");
    }
    let security_group = ec2
        .describe_security_groups()
        .filters(
            aws_sdk_ec2::types::Filter::builder()
                .name("group-name")
                .values("default")
                .build(),
        )
        .send()
        .await
        .context("Failed to look up floci's default security group")?
        .security_groups()
        .first()
        .and_then(|g| g.group_id().map(str::to_string))
        .ok_or_else(|| anyhow::anyhow!("floci has no default security group"))?;

    let subnets = subnets.join(",");
    let parameters = [
        ("workload_ecs_cluster_name", LOCAL_ECS_CLUSTER),
        ("workload_ecs_subnet_id", subnets.as_str()),
        ("workload_ecs_security_group", security_group.as_str()),
    ];
    for (name, value) in parameters {
        let name = format!("/infraweave/{}/{}/{}", region, environment, name);
        ssm.put_parameter()
            .name(&name)
            .value(value)
            .r#type(aws_sdk_ssm::types::ParameterType::String)
            .overwrite(true)
            .send()
            .await
            .with_context(|| format!("Failed to put SSM parameter {}", name))?;
    }

    println!("Workload seeded: runner image {}", runner_image);
    Ok(())
}

async fn bootstrap_resources() -> anyhow::Result<()> {
    let dynamodb_endpoint = std::env::var("DYNAMODB_ENDPOINT")?;
    let s3_endpoint = std::env::var("AWS_ENDPOINT_URL_S3")?;
    let region = std::env::var("AWS_REGION").unwrap_or_else(|_| "us-west-2".to_string());

    // Create DynamoDB tables and seed data
    env_aws_direct::bootstrap_dynamodb_tables(&dynamodb_endpoint, &region).await?;

    // Create S3 buckets
    env_aws_direct::create_s3_buckets(&s3_endpoint, &region).await?;

    // Publish a sample module from integration tests
    let handler = GenericCloudHandler::default().await;

    // Publish fake provider (aws-5) first
    let provider_path = "integration-tests/providers/aws-5";
    if std::path::Path::new(provider_path).exists() {
        println!("Publishing sample provider: {}", provider_path);
        match publish_provider(&handler, provider_path, None, None, Some("0.1.2")).await {
            Ok(_) => println!("Provider aws published successfully!"),
            Err(e) => println!("Warning: Failed to publish provider: {:?}", e),
        }
    } else {
        println!("Warning: Provider path '{}' not found.", provider_path);
    }

    // Assume running from workspace root
    let module_path = "integration-tests/modules/s3bucket-simple";
    if std::path::Path::new(module_path).exists() {
        println!("Publishing sample module: {}", module_path);
        // Using "stable" track and version "1.0.0"
        let result = match build_module(&handler, module_path, false).await {
            Ok((module, zip)) => {
                publish_module(&handler, Some("1.0.0"), "stable", module, zip).await
            }
            Err(e) => Err(e),
        };
        match result {
            Ok(_) => println!("Module s3bucket-simple published successfully!"),
            Err(e) => println!("Warning: Failed to publish module: {:?}", e),
        }
    } else {
        println!(
            "Warning: Module path '{}' not found. Cannot publish sample module.",
            module_path
        );
    }

    println!("\nLocal infrastructure ready!");
    println!("To point the CLI at it:");
    println!("  cargo run -p cli -- login --api-endpoint http://127.0.0.1:<PORT>");

    Ok(())
}

/// Start the HTTP server on a random port and return that port.
/// Runs for the lifetime of the process; no shutdown is provided.
pub fn start_test_server() -> u16 {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // Debug builds of the deployment routes overflow tokio's default 2 MiB
        // worker stack.
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_stack_size(8 * 1024 * 1024)
            .build()
            .expect("Failed to create server runtime");
        rt.block_on(async {
            let app = internal_api::http_router::create_router_with_auth(crate::LOCAL_BYPASS);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("Failed to bind test server");
            let port = listener.local_addr().unwrap().port();
            tx.send(port).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
    });
    rx.recv()
        .expect("Failed to receive port from server thread")
}
