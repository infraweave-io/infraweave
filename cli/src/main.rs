use clap::{Args, Parser, Subcommand};
use cli::{
    commands::{self, stack::StackPromoteArgs},
    get_environment, resolve_environment_and_deployment, resolve_environment_id,
    resolve_environment_id_for_new_deployment, resolve_http_project_and_region,
};
use env_common::interface::initialize_project_id_and_region;
use env_defs::validate_flags;
use env_utils::{check_for_container_runtime, setup_logging};
use log::error;

/// Build extra terraform flags from CLI arguments
fn build_extra_flags(
    no_refresh: bool,
    targets: &[String],
    replaces: &[String],
    parallelism: Option<usize>,
) -> Vec<String> {
    let mut flags = Vec::new();
    if no_refresh {
        flags.push("-refresh=false".to_string());
    }
    for t in targets {
        flags.push(format!("-target={}", t));
    }
    for r in replaces {
        flags.push(format!("-replace={}", r));
    }
    if let Some(p) = parallelism {
        flags.push(format!("-parallelism={}", p));
    }
    if let Err(e) = validate_flags(&flags) {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    }
    flags
}

/// Get the default branch from the remote repository
fn get_default_branch() -> String {
    std::process::Command::new("git")
        .args(&["symbolic-ref", "refs/remotes/origin/HEAD", "--short"])
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                String::from_utf8(o.stdout)
                    .ok()
                    .map(|s| s.trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "origin/main".to_string())
}

/// InfraWeave CLI - Handles all InfraWeave CLI operations
#[derive(Parser)]
#[command(name = "InfraWeave CLI")]
#[command(version = env!("APP_VERSION"))]
#[command(bin_name = "infraweave")]
#[command(author = "InfraWeave <opensource@infraweave.com>")]
#[command(about = "Handles all InfraWeave CLI operations")]
struct Cli {
    /// Output in JSON format
    #[arg(global = true, long)]
    json: bool,

    /// Enable verbose logging (includes AWS SDK logs in JSON format)
    #[arg(global = true, long)]
    verbose: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Handles provider operations
    #[command(alias = "providers", alias = "p")]
    Provider {
        #[command(subcommand)]
        command: ProviderCommands,
    },
    /// Handles module operations
    #[command(alias = "modules", alias = "m")]
    Module {
        #[command(subcommand)]
        command: ModuleCommands,
    },
    /// Handles stack operations
    #[command(alias = "stacks", alias = "s")]
    Stack {
        #[command(subcommand)]
        command: StackCommands,
    },
    /// Handles track operations
    #[command(alias = "tracks", alias = "t")]
    Track {
        #[command(subcommand)]
        command: TrackCommands,
    },
    /// Handles policy operations
    #[command(alias = "policies", alias = "pol")]
    Policy {
        #[command(subcommand)]
        command: PolicyCommands,
    },
    /// GitOps operations for detecting and processing manifest changes
    #[command(alias = "g")]
    Gitops {
        #[command(subcommand)]
        command: GitopsCommands,
    },
    /// Get current project
    GetCurrentProject,
    /// Get all projects
    GetAllProjects,
    /// Plan a claim to a specific environment
    #[command(alias = "pl")]
    Plan {
        /// Claim file to deploy, e.g. claim.yaml
        claim: String,
        /// Environment id used when planning, e.g. `default` (prompts with `default` as the default if not provided)
        #[arg(short, long)]
        environment_id: Option<String>,
        /// Project ID (AWS account ID) for HTTP mode
        #[arg(short, long)]
        project: Option<String>,
        /// Flag to indicate if output files should be stored
        #[arg(long)]
        store_files: bool,
        /// Flag to plan a destroy operation
        #[arg(long)]
        destroy: bool,
        /// Disable Terraform refresh during plan (equivalent to -refresh=false)
        #[arg(long)]
        no_refresh: bool,
        /// Target specific resources (can be specified multiple times, e.g. --target aws_instance.foo)
        #[arg(long)]
        target: Vec<String>,
        /// Force replacement of specific resources (can be specified multiple times, e.g. --replace helm_release.istio)
        #[arg(long)]
        replace: Vec<String>,
        /// Limit the number of concurrent operations (e.g. --parallelism 5)
        #[arg(long)]
        parallelism: Option<usize>,
    },
    /// Check drift of a deployment in a specific environment
    #[command(alias = "dc")]
    Driftcheck {
        /// Deployment id to check, e.g. s3bucket/my-s3-bucket (optional, will prompt if not provided)
        deployment_id: Option<String>,
        /// Environment id used when checking drift, e.g. cli/default (optional, will prompt if not provided)
        #[arg(short, long)]
        environment_id: Option<String>,
        /// Project ID (AWS account ID) for HTTP mode
        #[arg(short, long)]
        project: Option<String>,
        /// Region for the deployment, only used in HTTP mode (ignored otherwise)
        #[arg(long)]
        region: Option<String>,
        /// Flag to indicate if remediate should be performed
        #[arg(long)]
        remediate: bool,
    },
    /// Apply a claim to a specific environment
    #[command(alias = "a")]
    Apply {
        /// Claim file to apply, e.g. claim.yaml
        claim: String,
        /// Environment id used when applying, e.g. `default` (prompts with `default` as the default if not provided)
        #[arg(short, long)]
        environment_id: Option<String>,
        /// Project ID (AWS account ID) for HTTP mode
        #[arg(short, long)]
        project: Option<String>,
        /// Flag to indicate if output files should be stored
        #[arg(long)]
        store_files: bool,
        /// Do not stream progress; return immediately after the job is submitted
        #[arg(long)]
        no_follow: bool,
        /// Disable Terraform refresh during apply (equivalent to -refresh=false)
        #[arg(long)]
        no_refresh: bool,
        /// Target specific resources (can be specified multiple times, e.g. --target aws_instance.foo)
        #[arg(long)]
        target: Vec<String>,
        /// Force replacement of specific resources (can be specified multiple times, e.g. --replace helm_release.istio)
        #[arg(long)]
        replace: Vec<String>,
        /// Limit the number of concurrent operations (e.g. --parallelism 5)
        #[arg(long)]
        parallelism: Option<usize>,
    },
    /// Delete resources in cloud
    #[command(alias = "des")]
    Destroy {
        /// Deployment id to remove, e.g. s3bucket/my-s3-bucket (optional, will prompt if not provided)
        deployment_id: Option<String>,
        /// Environment id where the deployment exists, e.g. cli/default (optional, will prompt if not provided)
        #[arg(short, long)]
        environment_id: Option<String>,
        /// Project ID (AWS account ID) for HTTP mode
        #[arg(long)]
        project: Option<String>,
        /// Region for the deployment, only used in HTTP mode (ignored otherwise)
        #[arg(long)]
        region: Option<String>,
        /// Optional override version of module/stack used during destroy
        #[arg(short, long)]
        version: Option<String>,
        /// Flag to indicate if output files should be stored
        #[arg(long)]
        store_files: bool,
        /// Do not stream progress; return immediately after the job is submitted
        #[arg(long)]
        no_follow: bool,
        /// Disable Terraform refresh during destroy (equivalent to -refresh=false)
        #[arg(long)]
        no_refresh: bool,
        /// Target specific resources (can be specified multiple times, e.g. --target aws_instance.foo)
        #[arg(long)]
        target: Vec<String>,
        /// Limit the number of concurrent operations (e.g. --parallelism 5)
        #[arg(long)]
        parallelism: Option<usize>,
    },
    /// Get YAML claim from a deployment
    #[command(alias = "gc")]
    GetClaim {
        /// Deployment id to get claim for, e.g. s3bucket/my-s3-bucket (optional, will prompt if not provided)
        deployment_id: Option<String>,
        /// Environment id of the existing deployment, e.g. cli/default (optional, will prompt if not provided)
        #[arg(short, long)]
        environment_id: Option<String>,
        /// Project ID, only used in HTTP mode (ignored otherwise)
        #[arg(long)]
        project: Option<String>,
        /// Region for the deployment, only used in HTTP mode (ignored otherwise)
        #[arg(long)]
        region: Option<String>,
    },
    /// Download logs for a specific job ID
    #[command(alias = "gl")]
    GetLogs {
        /// Job ID to download logs for
        job_id: String,
        /// Project ID, only used in HTTP mode (ignored otherwise)
        #[arg(long)]
        project: Option<String>,
        /// Region for the deployment, only used in HTTP mode (ignored otherwise)
        #[arg(long)]
        region: Option<String>,
        /// Optional output file path (prints to stdout if not specified)
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Work with deployments
    #[command(alias = "deployments", alias = "d")]
    Deployment {
        #[command(subcommand)]
        command: DeploymentCommands,
    },
    /// Admin operations for advanced users (workspace setup, state file access)
    /// Requires elevated permissions to perform operations
    #[command(alias = "adm")]
    Admin {
        #[command(subcommand)]
        command: AdminCommands,
    },
    /// Launch interactive TUI for exploring modules and deployments
    Ui,
    /// Sign in to the InfraWeave API in the browser, or with a CI OIDC token (--ci)
    Login {
        /// API endpoint URL (e.g., https://api.example.com/v1) or use INFRAWEAVE_API_ENDPOINT env var
        #[arg(short, long)]
        api_endpoint: Option<String>,
        /// Log in from a CI job without a browser or AWS credentials: exchange the
        /// CI system's OIDC token (from --oidc-token-file, INFRAWEAVE_OIDC_TOKEN, or
        /// GitHub Actions) for an InfraWeave access token. The token is renewed
        /// automatically when it expires.
        #[arg(long)]
        ci: bool,
        /// File containing the CI OIDC token (re-read on renewal)
        #[arg(long, value_name = "PATH", requires = "ci")]
        oidc_token_file: Option<std::path::PathBuf>,
        /// Audience to request when fetching the OIDC token from GitHub Actions
        #[arg(
            long,
            value_name = "AUD",
            requires = "ci",
            default_value = http_client::ci_auth::DEFAULT_CI_AUDIENCE
        )]
        audience: String,
        /// Space- or comma-separated scopes to request on top of the default
        /// (read and the sensitive reads), sent as given, e.g.
        /// "iw/apply,iw/destroy" or "iw/module:publish". This always signs in
        /// again; deployment scopes work for 60 minutes after that sign-in.
        /// With --ci: the exact scopes to request (default: whatever the
        /// exchange policy grants).
        #[arg(long, value_name = "SCOPES")]
        scope: Option<String>,
    },
    /// Sign out: revoke the refresh token and remove the stored tokens
    Logout,
    /// Show your identity and the scopes you can use in each project
    Access,
    /// Run a local InfraWeave backend in Docker for trying things out
    Local {
        #[command(subcommand)]
        command: LocalCommands,
    },
    /// Start MCP (Model Context Protocol) server for AI tool integration
    #[command(
        about = "MCP server commands for AI tools like Claude Desktop, VSCode Copilot, etc."
    )]
    Mcp {
        #[command(subcommand)]
        command: Option<McpCommands>,
    },
    /// Generate markdown documentation (hidden)
    #[command(hide = true)]
    GenerateDocs,
    /// Upgrade to the latest released version of InfraWeave
    #[command(alias = "up")]
    Upgrade {
        /// Only check for available upgrades without installing
        #[arg(long)]
        check: bool,
        /// Include pre-release versions (e.g. beta, rc)
        #[arg(long)]
        prerelease: bool,
    },
}

// Parsed once per run, so the size of `Up` costs nothing worth boxing for.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum LocalCommands {
    /// Start floci and a local API server in Docker, and point the CLI at it
    Up {
        /// Host port for the local API
        #[arg(long, default_value_t = 9090)]
        port: u16,
        /// Local API image (defaults to the published image for this CLI version)
        #[arg(long)]
        image: Option<String>,
        /// Runner image that plan/apply jobs run in (defaults to the published
        /// image for this CLI version). Must be pullable or already in the local
        /// daemon, and contain fasttime to use --speedup.
        #[arg(long)]
        runner_image: Option<String>,
        /// floci image (defaults to the floci release this CLI is tested with).
        /// Must be pullable or already in the local daemon; a private image is
        /// pulled with your Docker login.
        #[arg(long, value_name = "IMAGE")]
        floci_image: Option<String>,
        /// Extra environment variable for floci (any FLOCI_*), e.g.
        /// FLOCI_SERVICES_EKS_WORKER_NODES=k3s-agent. Repeatable. For what a
        /// test needs from floci beyond the defaults. One of `local up`'s own
        /// (TLS, networks, storage, ...) can be overridden too, with a
        /// warning: the rest of the setup may rely on it. Values are visible
        /// in `docker inspect`; keep secrets out.
        #[arg(long = "floci-env", value_name = "NAME=VALUE")]
        floci_env: Vec<String>,
        /// Terraform directory applied to floci once the stack is up, for what
        /// a real account already has (VPCs, roles, ...). Applied after the
        /// local seeding, so it can override seeded SSM parameters.
        #[arg(long)]
        landing_zone: Option<std::path::PathBuf>,
        /// Read modules, stacks and providers that are not published locally
        /// from the API you are logged in to (read only, over its HTTP API).
        /// Deploying one copies that version into the local setup.
        #[arg(long)]
        registry_proxy: bool,
        /// Pull container images and Helm charts asked from registry FROM from
        /// registry TO instead, with your Docker login for TO (`docker login TO`
        /// first). E.g. <account>.dkr.ecr.<region>.amazonaws.com=<another
        /// account>.dkr.ecr.<region>.amazonaws.com to use a real account's ECR.
        /// Repeatable. Account registries not mapped are floci's ECR.
        #[arg(long = "registry-map", value_name = "FROM=TO")]
        registry_map: Vec<String>,
        /// Serve what is asked from a registry floci serves (the account's
        /// ECR host) under /PREFIX/PATH from REGISTRY/PATH, as a pull-through
        /// cache rule of a cloud's registry does, e.g. ghcr=ghcr.io for
        /// <account>.dkr.ecr.<region>.amazonaws.com/ghcr/... Images and Helm
        /// charts alike. With a Docker login for REGISTRY the proxy sends it;
        /// without one the pull is anonymous (a Bearer token of the client
        /// still passes, for the registry's token flow). REGISTRY is a host,
        /// so Docker Hub's library/ namespace must be in the name. Repeatable.
        #[arg(long = "pull-through", value_name = "PREFIX=REGISTRY")]
        pull_through: Vec<String>,
        /// Run the runners in this VPC (by Name tag; from the landing zone),
        /// as the workload module's subnet_ids do when deployed: its private
        /// subnets and default security group. A runner then reaches what
        /// lives in the VPC as a caller inside it does, e.g. an EKS cluster's
        /// private endpoint.
        #[arg(long, value_name = "NAME")]
        runner_vpc: Option<String>,
        /// Make a provider's sleeps, polling and retry backoff in the runners
        /// N times shorter, e.g. aws=10 (its resource timeouts shrink by as
        /// much). NAME is the provider's type: aws, azurerm, auth0, ...; N is
        /// 1 to 100, 1 being normal speed. Repeatable, or comma-separated.
        /// Defaults to $INFRAWEAVE_LOCAL_SPEEDUP (the same form); else none.
        #[arg(long, value_name = "NAME=N", value_delimiter = ',')]
        speedup: Vec<String>,
    },
    /// Stop and remove the local containers (all local data is lost)
    Down,
    /// Show the state of the local containers
    Status,
}

#[derive(Subcommand)]
enum ProviderCommands {
    #[command(alias = "pu")]
    Publish(ProviderPublishArgs),
    #[command(alias = "l", alias = "ls")]
    List,
}

#[derive(Args)]
struct ProviderPublishArgs {
    /// Path to the provider to publish, e.g. provider.yaml
    path: String,
    /// Metadata field for storing revision, e.g. a git commit hash
    #[arg(short, long)]
    revision: Option<String>,
    /// Metadata field for storing details about the publish (might be runid from github, or a reason)
    #[arg(short, long)]
    comment: Option<String>,
    #[arg(short, long)]
    description: Option<String>,
    /// Set version instead of in the provider file, only stable version allowed e.g. "1.0.2"
    #[arg(short, long)]
    version: Option<String>,
}

#[derive(Subcommand)]
enum McpCommands {
    /// Setup MCP server in VS Code settings
    #[command(about = "Configure MCP server in VS Code's global settings")]
    SetupVscode,
    /// Setup MCP server in Claude Desktop settings
    #[command(about = "Configure MCP server in Claude Desktop's config")]
    SetupClaude,
}

#[derive(Subcommand)]
enum ModuleCommands {
    /// Upload and publish a module to a specific track
    #[command(alias = "pu")]
    Publish(ModulePublishArgs),
    /// Promote a module to a track
    #[command(alias = "pr")]
    Promote(commands::module::ModulePromoteArgs),
    /// Check that a module builds and prints variables and outputs
    #[command(alias = "c")]
    Check {
        path: String,
        /// Generate a CycloneDX SBOM for the downloaded providers and save it as providers-sbom.json in the current working directory
        #[arg(long)]
        generate_sbom: bool,
    },
    /// List all latest versions of modules from a specific track
    #[command(
        alias = "l",
        alias = "ls",
        after_help = r#"Example:
```
$ infraweave module list dev
s3bucket         v0.1.4
ec2instance      v0.2.1
rdspostgres      v1.0.0
```"#
    )]
    List {
        /// Optional track to list from (stable, rc, beta, alpha, dev). If omitted, lists all tracks.
        track: Option<String>,
    },
    /// List information about specific version of a module
    #[command(
        alias = "g",
        after_help = r#"Example:
```
$ infraweave module get s3bucket dev 0.1.4
Name: s3bucket
Version: 0.1.4
Track: dev
Created: 2025-10-15 14:30:00
```"#
    )]
    Get {
        /// Module name to get, e.g. s3bucket
        module: String,
        /// Track to get from, e.g. dev, beta, stable
        track: String,
        /// Version to get, e.g. 0.1.4
        version: String,
    },
    /// List all versions of a specific module on a track
    #[command(
        alias = "v",
        alias = "vs",
        after_help = r#"Example:
```
$ infraweave module versions s3bucket dev
VERSION    STATUS       CREATED
v0.1.4     Active       2025-10-15 14:30:00
v0.1.3     DEPRECATED   2025-10-12 10:20:00
v0.1.2     Active       2025-10-10 09:15:00
```"#
    )]
    Versions {
        /// Module name, e.g. s3bucket
        module: String,
        /// Track to list from, e.g. dev, beta, stable
        track: String,
        /// Also list deprecated versions (HTTP mode only)
        #[arg(long)]
        include_deprecated: bool,
    },
    /// Configure versions for a module
    Version {
        #[command(subcommand)]
        command: ModuleVersionCommands,
    },
    /// Deprecate a specific version of a module
    #[command(alias = "dep")]
    Deprecate {
        /// Module name to deprecate, e.g. s3bucket
        module: String,
        /// Track of the module, e.g. dev, beta, stable
        track: String,
        /// Version to deprecate, e.g. 0.1.4
        version: String,
        /// Optional message explaining why the module version is deprecated
        #[arg(short, long)]
        message: Option<String>,
    },
    /// Generate an example module with a given name and path (if provided) defaults to current directory with example name
    #[command(alias = "ex")]
    Example {
        /// Path to the module directory containing the src folder
        ///
        /// Defaults to current directory if not specified, tries to locate src folder in the provided path or current directory
        path: Option<String>,

        /// Comma-separated list of example names to generate
        ///
        /// Example names correspond to the examples defined in the module file.
        /// If not specified, all examples will be generated.
        #[arg(short, long, value_delimiter = ',')]
        examples: Option<Vec<String>>,
    },
}

#[derive(Args)]
struct ModulePublishArgs {
    /// Track to publish to, e.g. dev, beta, stable
    track: String,
    /// Path to the module to publish, e.g. ./src
    path: String,
    /// Metadata field for storing revision, e.g. a git commit hash
    #[arg(short, long)]
    revision: Option<String>,
    /// Metadata field for storing details about the publish (might be runid from github, or a reason)
    #[arg(short, long)]
    comment: Option<String>,
    /// Override version instead of using version from the module file
    #[arg(short, long)]
    version: Option<String>,
    /// Generate a CycloneDX SBOM for the downloaded providers and save it as providers-sbom.json in the current working directory
    #[arg(long)]
    generate_sbom: bool,
}

#[derive(Subcommand)]
enum ModuleVersionCommands {
    /// Promote a version of a module to a new track, e.g. add 0.4.7 in dev to 0.4.7 in prod
    Promote,
}

#[derive(Subcommand)]
enum StackCommands {
    /// Preview a stack before publishing
    #[command(alias = "pv")]
    Preview {
        /// Path to the stack to preview, e.g. ./src
        path: String,
    },
    /// Upload and publish a stack to a specific track
    #[command(alias = "pu")]
    Publish(StackPublishArgs),
    /// Promote a stack to a track
    #[command(alias = "pr")]
    Promote(StackPromoteArgs),
    /// List latest stack versions, optionally filtered by track
    #[command(
        alias = "l",
        alias = "ls",
        after_help = r#"Example:
```
$ infraweave stack list
bucketcollection  v0.1.0  dev
networkstack      v0.2.5  stable

$ infraweave stack list dev
bucketcollection  v0.1.0
networkstack      v0.2.5
```"#
    )]
    List {
        /// Track to list from, e.g. dev, beta, stable (optional)
        track: Option<String>,
    },
    /// List information about specific version of a stack
    #[command(
        alias = "g",
        after_help = r#"Example:
```
$ infraweave stack get bucketcollection dev 0.1.0
Name: bucketcollection
Version: 0.1.0
Track: dev
Created: 2025-10-15 14:30:00
```"#
    )]
    Get {
        /// Stack name to get, e.g. bucketcollection
        stack: String,
        /// Track to get from, e.g. dev, beta, stable
        track: String,
        /// Version to get, e.g. 0.1.0
        version: String,
    },
    /// List all versions of a specific stack on a track
    #[command(
        alias = "v",
        alias = "vs",
        after_help = r#"Example:
```
$ infraweave stack versions bucketcollection dev
VERSION    STATUS       CREATED
v0.1.0     Active       2025-10-15 14:30:00
v0.0.9     DEPRECATED   2025-10-12 10:20:00
```"#
    )]
    Versions {
        /// Stack name, e.g. bucketcollection
        stack: String,
        /// Track to list from, e.g. dev, beta, stable
        track: String,
        /// Also list deprecated versions (HTTP mode only)
        #[arg(long)]
        include_deprecated: bool,
    },
    /// Deprecate a specific version of a stack
    #[command(alias = "dep")]
    Deprecate {
        /// Stack name to deprecate, e.g. bucketcollection
        stack: String,
        /// Track of the stack, e.g. dev, beta, stable
        track: String,
        /// Version to deprecate, e.g. 0.1.4
        version: String,
        /// Optional message explaining why the stack version is deprecated
        #[arg(short, long)]
        message: Option<String>,
    },
    /// Check that a stack builds and prints variables and outputs
    #[command(alias = "c")]
    Check {
        path: String,
        /// Generate a CycloneDX SBOM for the downloaded providers and save it as providers-sbom.json in the current working directory
        #[arg(long)]
        generate_sbom: bool,
        /// Specify a path to put the generated stack code
        #[arg(long)]
        output_path: Option<String>,
    },
}

#[derive(Subcommand)]
enum TrackCommands {
    /// List all available tracks
    #[command(alias = "l", alias = "ls")]
    List,
}

#[derive(Args)]
struct StackPublishArgs {
    /// Track to publish to, e.g. dev, beta, stable
    track: String,
    /// Path to the stack to publish, e.g. ./src
    path: String,
    /// Metadata field for storing revision, e.g. a git commit hash
    #[arg(short, long)]
    revision: Option<String>,
    /// Metadata field for storing details about the publish (might be runid from github, or a reason)
    #[arg(short, long)]
    comment: Option<String>,
    /// Override version instead of using version from the stack file
    #[arg(short, long)]
    version: Option<String>,
    /// Generate a CycloneDX SBOM for the downloaded providers and save it as providers-sbom.json in the current working directory
    #[arg(long)]
    generate_sbom: bool,
    // Specify an output path for the generated stack code
    #[arg(long)]
    output_path: Option<String>,
}

#[derive(Subcommand)]
enum PolicyCommands {
    /// Upload and publish a policy
    #[command(alias = "pu")]
    Publish {
        /// Path to the policy to publish, e.g. ./src
        file: String,
        /// Metadata field for storing any type of reference, e.g. a git commit hash
        r#ref: Option<String>,
        /// Metadata field for storing a description of the policy, e.g. a git commit message
        description: Option<String>,
    },
    /// List all latest versions of policies from a specific environment
    #[command(alias = "l", alias = "ls")]
    List {
        /// Environment to list from, e.g. aws, azure (optional, will prompt if not provided)
        environment_id: Option<String>,
    },
    /// List information about specific version of a policy
    #[command(alias = "g")]
    Get {
        /// Policy name to get, e.g. s3bucket
        policy: String,
        /// Version to get, e.g. 0.1.4
        version: String,
        /// Environment id to get from, e.g. cli/default (optional, will prompt if not provided)
        environment_id: Option<String>,
    },
}

#[derive(Subcommand)]
enum GitopsCommands {
    /// Detect changed manifests between two git references
    /// In GitHub Actions, use ${{ github.event.before }} and ${{ github.event.after }}
    /// For local testing, defaults to HEAD~1 (before) and HEAD (after)
    #[command(alias = "d")]
    Diff {
        /// Git reference to compare from (e.g., commit SHA, branch, or HEAD~1 for local testing)
        /// In GitHub Actions: use ${{ github.event.before }}
        #[arg(long)]
        before: Option<String>,
        /// Git reference to compare to (e.g., commit SHA, branch, or HEAD for local testing)  
        /// In GitHub Actions: use ${{ github.event.after }}
        #[arg(long)]
        after: Option<String>,
    },
}

#[derive(Subcommand)]
enum DeploymentCommands {
    /// List all deployments for a specific environment
    #[command(alias = "l", alias = "ls")]
    List {
        /// Project ID to list deployments from (required in HTTP mode)
        #[arg(long)]
        project: Option<String>,
        /// AWS region (defaults to current region)
        #[arg(long)]
        region: Option<String>,
    },
    /// Describe a specific deployment
    #[command(alias = "desc")]
    Describe {
        /// Environment id where the deployment exists, e.g. cli/default (optional, will prompt if not provided)
        environment_id: Option<String>,
        /// Deployment id to describe, e.g. s3bucket/my-s3-bucket (optional, will prompt if not provided)
        deployment_id: Option<String>,
        /// Project ID, only used in HTTP mode (ignored otherwise)
        #[arg(long)]
        project: Option<String>,
        /// Region for the deployment, only used in HTTP mode (ignored otherwise)
        #[arg(long)]
        region: Option<String>,
    },
}

#[derive(Subcommand)]
enum AdminCommands {
    /// Set up a workspace for manual intervention on a specific deployment
    #[command(alias = "sw")]
    SetupWorkspace {
        /// Environment id of the deployment, e.g. cli/default (optional, will prompt if not provided)
        environment_id: Option<String>,
        /// Deployment id to set up workspace for, e.g. s3bucket/s3bucket-my-s3-bucket-7FV (optional, will prompt if not provided)
        deployment_id: Option<String>,
        /// Project ID, only used in HTTP mode (ignored otherwise)
        #[arg(long)]
        project: Option<String>,
        /// Region for the deployment, only used in HTTP mode (ignored otherwise)
        #[arg(long)]
        region: Option<String>,
    },
    /// Download the Terraform state file for a specific deployment
    #[command(alias = "gs")]
    GetState {
        /// Environment id of the deployment, e.g. cli/default (optional, will prompt if not provided)
        environment_id: Option<String>,
        /// Deployment id to get state for, e.g. s3bucket/s3bucket-my-s3-bucket-7FV (optional, will prompt if not provided)
        deployment_id: Option<String>,
        /// Project ID, only used in HTTP mode (ignored otherwise)
        #[arg(long)]
        project: Option<String>,
        /// Region for the deployment, only used in HTTP mode (ignored otherwise)
        #[arg(long)]
        region: Option<String>,
        /// Optional output file path (prints to stdout if not specified)
        #[arg(short, long)]
        output: Option<String>,
    },
}

#[tokio::main]
async fn main() {
    // Choose the crypto provider before anything sets up TLS, as every binary
    // does, rather than rely on rustls picking one from its enabled features.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let cli = Cli::parse();

    match &cli.command {
        Commands::Plan { project, .. }
        | Commands::Apply { project, .. }
        | Commands::Driftcheck { project, .. }
        | Commands::Destroy { project, .. }
        | Commands::GetClaim { project, .. }
        | Commands::GetLogs { project, .. } => {
            if let Some(project_id) = project {
                let _ = env_common::logic::PROJECT_ID.set(project_id.clone());
            }
        }
        Commands::Deployment { command } => match command {
            DeploymentCommands::Describe { project, .. }
            | DeploymentCommands::List { project, .. } => {
                if let Some(project_id) = project {
                    let _ = env_common::logic::PROJECT_ID.set(project_id.clone());
                }
            }
        },
        Commands::Admin { command } => match command {
            AdminCommands::SetupWorkspace { project, .. }
            | AdminCommands::GetState { project, .. } => {
                if let Some(project_id) = project {
                    let _ = env_common::logic::PROJECT_ID.set(project_id.clone());
                }
            }
        },
        _ => {}
    }

    match &cli.command {
        Commands::Plan { claim, .. } | Commands::Apply { claim, .. } => {
            if let Ok(content) = tokio::fs::read_to_string(claim).await {
                match serde_yaml::from_str::<env_defs::DeploymentManifest>(&content) {
                    Ok(manifest) => {
                        let _ = env_common::logic::REGION.set(manifest.spec.region);
                    }
                    Err(e) => {
                        eprintln!(
                            "Warning: Failed to parse claim file '{}' as DeploymentManifest: {}",
                            claim, e
                        );
                    }
                }
            }
        }
        _ => {}
    }

    if http_client::is_http_mode_enabled() {
        // Missing --project / --region are prompted for on a terminal (fuzzy
        // search over the caller's projects and their regions).
        match &cli.command {
            // plan/apply resolve region from each claim's spec.region, so no --region here.
            Commands::Plan { project, .. } => {
                resolve_http_project_and_region(project, None, "plan").await;
            }
            Commands::Apply { project, .. } => {
                resolve_http_project_and_region(project, None, "apply").await;
            }
            Commands::Destroy {
                project, region, ..
            } => {
                resolve_http_project_and_region(project, Some(region), "destroy").await;
            }
            Commands::Driftcheck {
                project, region, ..
            } => {
                resolve_http_project_and_region(project, Some(region), "driftcheck").await;
            }
            Commands::GetClaim {
                project, region, ..
            } => {
                resolve_http_project_and_region(project, Some(region), "get-claim").await;
            }
            Commands::GetLogs {
                project, region, ..
            } => {
                resolve_http_project_and_region(project, Some(region), "get-logs").await;
            }
            Commands::Deployment { command } => match command {
                // No region prompt: without --region, list covers all of the project's regions.
                DeploymentCommands::List { project, .. } => {
                    resolve_http_project_and_region(project, None, "deployment list").await;
                }
                DeploymentCommands::Describe {
                    project, region, ..
                } => {
                    resolve_http_project_and_region(project, Some(region), "deployment describe")
                        .await;
                }
            },
            Commands::Admin { command } => match command {
                AdminCommands::SetupWorkspace {
                    project, region, ..
                } => {
                    resolve_http_project_and_region(project, Some(region), "admin setup-workspace")
                        .await;
                }
                AdminCommands::GetState {
                    project, region, ..
                } => {
                    resolve_http_project_and_region(project, Some(region), "admin get-state").await;
                }
            },
            Commands::Policy {
                command:
                    PolicyCommands::List {
                        environment_id: None,
                    }
                    | PolicyCommands::Get {
                        environment_id: None,
                        ..
                    },
            } => {
                resolve_http_project_and_region(&None, Some(&None), "policy").await;
            }
            _ => {}
        }
    }

    // Skip initialization for documentation generation and MCP server
    // MCP uses stdio for JSON-RPC, so initialization logging would interfere
    let skip_init = matches!(cli.command, Commands::GenerateDocs)
        || matches!(cli.command, Commands::Upgrade { .. })
        || matches!(cli.command, Commands::Login { .. })
        || matches!(cli.command, Commands::Logout)
        || matches!(cli.command, Commands::Local { .. })
        || matches!(cli.command, Commands::Mcp { command: None })
        || matches!(
            cli.command,
            Commands::Mcp {
                command: Some(McpCommands::SetupVscode)
            }
        )
        || matches!(
            cli.command,
            Commands::Mcp {
                command: Some(McpCommands::SetupClaude)
            }
        );

    if !skip_init {
        setup_logging(cli.verbose).unwrap();
        initialize_project_id_and_region().await;
    }

    let json = cli.json;
    match cli.command {
        Commands::Provider { command } => match command {
            ProviderCommands::Publish(args) => {
                commands::provider::handle_publish(
                    &args.path,
                    args.revision.as_deref(),
                    args.comment.as_deref(),
                    args.version.as_deref(),
                )
                .await;
            }
            ProviderCommands::List => {
                commands::provider::handle_list(json).await;
            }
        },
        Commands::Module { command } => match command {
            ModuleCommands::Publish(args) => match check_for_container_runtime().await {
                Ok(_) => {
                    commands::module::handle_publish(
                        &args.path,
                        &args.track,
                        args.revision.as_deref(),
                        args.comment.as_deref(),
                        args.version.as_deref(),
                        args.generate_sbom,
                    )
                    .await
                }
                Err(e) => {
                    error!("Failed to publish module: {}", e);
                    std::process::exit(1);
                }
            },
            ModuleCommands::Promote(args) => {
                commands::module::handle_promote(args).await;
            }
            ModuleCommands::Check {
                path,
                generate_sbom,
            } => match check_for_container_runtime().await {
                Ok(_) => commands::module::handle_check(&path, generate_sbom).await,
                Err(e) => {
                    error!("Failed to check module: {}", e);
                    std::process::exit(1);
                }
            },
            ModuleCommands::List { track } => {
                commands::module::handle_list(track.as_deref(), json).await;
            }
            ModuleCommands::Get {
                module,
                version,
                track,
            } => {
                commands::module::handle_get(&module, &version, &track).await;
            }
            ModuleCommands::Versions {
                module,
                track,
                include_deprecated,
            } => {
                commands::module::handle_versions(&module, &track, include_deprecated, json).await;
            }
            ModuleCommands::Version { command: _ } => {
                eprintln!("Module version promote not yet implemented");
            }
            ModuleCommands::Deprecate {
                module,
                track,
                version,
                message,
            } => {
                commands::module::handle_deprecate(&module, &track, &version, message.as_deref())
                    .await;
            }
            ModuleCommands::Example { examples, path } => {
                commands::module::handle_generate(examples, path).await;
            }
        },
        Commands::Stack { command } => match command {
            StackCommands::Preview { path } => {
                commands::stack::handle_preview(&path).await;
            }
            StackCommands::Publish(args) => match check_for_container_runtime().await {
                Ok(_) => {
                    commands::stack::handle_publish(
                        &args.path,
                        &args.track,
                        args.revision.as_deref(),
                        args.comment.as_deref(),
                        args.version.as_deref(),
                        args.generate_sbom,
                        args.output_path,
                    )
                    .await
                }
                Err(e) => {
                    error!("Failed to publish stack: {}", e);
                    std::process::exit(1);
                }
            },
            StackCommands::Promote(args) => {
                commands::stack::handle_promote(args).await;
            }
            StackCommands::List { track } => {
                commands::stack::handle_list(track.as_deref(), json).await;
            }
            StackCommands::Get {
                stack,
                version,
                track,
            } => {
                commands::stack::handle_get(&stack, &version, &track).await;
            }
            StackCommands::Versions {
                stack,
                track,
                include_deprecated,
            } => {
                commands::stack::handle_versions(&stack, &track, include_deprecated, json).await;
            }
            StackCommands::Deprecate {
                stack,
                track,
                version,
                message,
            } => {
                commands::stack::handle_deprecate(&stack, &track, &version, message.as_deref())
                    .await;
            }
            StackCommands::Check {
                path,
                generate_sbom,
                output_path,
            } => match check_for_container_runtime().await {
                Ok(_) => commands::stack::handle_check(&path, generate_sbom, output_path).await,
                Err(e) => {
                    error!("Failed to check stack: {}", e);
                    std::process::exit(1);
                }
            },
        },
        Commands::Track { command } => match command {
            TrackCommands::List => {
                commands::track::handle_list(json).await;
            }
        },
        Commands::Policy { command } => match command {
            PolicyCommands::Publish {
                file,
                r#ref: _,
                description: _,
            } => {
                commands::policy::handle_publish(&file).await;
            }
            PolicyCommands::List { environment_id } => {
                let environment_id = resolve_environment_id(environment_id).await;
                let env = get_environment(&environment_id);
                commands::policy::handle_list(&env, json).await;
            }
            PolicyCommands::Get {
                policy,
                environment_id,
                version,
            } => {
                let environment_id = resolve_environment_id(environment_id).await;
                let env = get_environment(&environment_id);
                commands::policy::handle_get(&policy, &env, &version).await;
            }
        },
        Commands::Gitops { command } => match command {
            GitopsCommands::Diff { before, after } => {
                // Detect default branch and current branch
                let default_branch_full = get_default_branch(); // e.g., "origin/main"
                let default_branch_name = default_branch_full.trim_start_matches("origin/");

                let current_branch = tokio::process::Command::new("git")
                    .args(&["rev-parse", "--abbrev-ref", "HEAD"])
                    .output()
                    .await
                    .ok()
                    .and_then(|o| {
                        if o.status.success() {
                            String::from_utf8(o.stdout)
                                .ok()
                                .map(|s| s.trim().to_string())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| "HEAD".to_string());

                let is_default_branch = current_branch == default_branch_name;

                // Set defaults based on branch:
                // - On default branch: compare HEAD~1 to HEAD (what just changed)
                // - On feature branch: compare origin/main to HEAD (all changes vs main)
                let before_ref = before.as_deref().unwrap_or_else(|| {
                    if is_default_branch {
                        "HEAD~1"
                    } else {
                        Box::leak(default_branch_full.clone().into_boxed_str())
                    }
                });
                let after_ref = after.as_deref().unwrap_or("HEAD");
                commands::gitops::handle_diff(before_ref, after_ref).await;
            }
        },
        Commands::GetCurrentProject => {
            commands::project::handle_get_current().await;
        }
        Commands::GetAllProjects => {
            commands::project::handle_get_all(json).await;
        }
        Commands::GetClaim {
            environment_id,
            deployment_id,
            project: _,
            region: _,
        } => {
            let (environment_id, deployment_id) =
                resolve_environment_and_deployment(environment_id, deployment_id).await;
            let env = get_environment(&environment_id);
            commands::deployment::handle_get_claim(&deployment_id, &env, json).await;
        }
        Commands::GetLogs {
            job_id,
            project: _,
            region: _,
            output,
        } => {
            commands::deployment::handle_get_logs(&job_id, output.as_deref()).await;
        }
        Commands::Plan {
            environment_id,
            claim,
            project: _,
            store_files,
            destroy,
            no_refresh,
            target,
            replace,
            parallelism,
        } => {
            let environment_id = resolve_environment_id_for_new_deployment(environment_id).await;
            let env = get_environment(&environment_id);
            let extra_flags = build_extra_flags(no_refresh, &target, &replace, parallelism);
            commands::claim::handle_plan(&env, &claim, store_files, destroy, extra_flags).await;
        }
        Commands::Driftcheck {
            environment_id,
            deployment_id,
            project: _,
            region: _,
            remediate,
        } => {
            let (environment_id, deployment_id) =
                resolve_environment_and_deployment(environment_id, deployment_id).await;
            let env = get_environment(&environment_id);
            commands::claim::handle_driftcheck(&deployment_id, &env, remediate).await;
        }
        Commands::Apply {
            environment_id,
            claim,
            project: _,
            store_files,
            no_follow,
            no_refresh,
            target,
            replace,
            parallelism,
        } => {
            let environment_id = resolve_environment_id_for_new_deployment(environment_id).await;
            let env = get_environment(&environment_id);
            let extra_flags = build_extra_flags(no_refresh, &target, &replace, parallelism);
            commands::claim::handle_apply(&env, &claim, store_files, !no_follow, extra_flags).await;
        }
        Commands::Destroy {
            environment_id,
            deployment_id,
            project: _,
            region: _,
            version,
            store_files,
            no_follow,
            no_refresh,
            target,
            parallelism,
        } => {
            let (environment_id, deployment_id) =
                resolve_environment_and_deployment(environment_id, deployment_id).await;
            let env = get_environment(&environment_id);
            let extra_flags = build_extra_flags(no_refresh, &target, &[], parallelism);
            commands::claim::handle_destroy(
                &deployment_id,
                &env,
                version.as_deref(),
                store_files,
                !no_follow,
                extra_flags,
            )
            .await;
        }
        Commands::Deployment { command } => match command {
            DeploymentCommands::List { project, region } => {
                // The project may have been picked in the HTTP-mode prompt above.
                let project = project
                    .clone()
                    .or_else(|| env_common::logic::PROJECT_ID.get().cloned());
                commands::deployment::handle_list(project.as_deref(), region.as_deref(), json)
                    .await;
            }
            DeploymentCommands::Describe {
                environment_id,
                deployment_id,
                project: _,
                region: _,
            } => {
                let (environment_id, deployment_id) =
                    resolve_environment_and_deployment(environment_id, deployment_id).await;
                commands::deployment::handle_describe(&deployment_id, &environment_id, json).await;
            }
        },
        Commands::Admin { command } => match command {
            AdminCommands::SetupWorkspace {
                environment_id,
                deployment_id,
                project: _,
                region: _,
            } => {
                let (environment_id, deployment_id) =
                    resolve_environment_and_deployment(environment_id, deployment_id).await;
                commands::admin::handle_setup_workspace(&deployment_id, &environment_id).await;
            }
            AdminCommands::GetState {
                environment_id,
                deployment_id,
                project: _,
                region: _,
                output,
            } => {
                let (environment_id, deployment_id) =
                    resolve_environment_and_deployment(environment_id, deployment_id).await;
                commands::admin::handle_get_state(
                    &deployment_id,
                    &environment_id,
                    output.as_deref(),
                )
                .await;
            }
        },
        Commands::Ui => {
            if let Err(e) = run_tui().await {
                eprintln!("Error running TUI: {}", e);
                std::process::exit(1);
            }
        }
        Commands::Login {
            api_endpoint,
            ci,
            oidc_token_file,
            audience,
            scope,
        } => {
            // Get endpoint from argument, environment variable, or previously saved config
            let endpoint =
                match api_endpoint.or_else(|| std::env::var("INFRAWEAVE_API_ENDPOINT").ok()) {
                    Some(endpoint) => Some(endpoint),
                    // Try to read from existing config file
                    None => match env_utils::config_path::get_token_path() {
                        Ok(path) => tokio::fs::read_to_string(&path)
                            .await
                            .ok()
                            .and_then(|json| {
                                serde_json::from_str::<serde_json::Value>(&json)
                                    .ok()
                                    .and_then(|v| {
                                        v.get("api_endpoint")
                                            .and_then(|e| e.as_str().map(|s| s.to_string()))
                                    })
                            }),
                        Err(_) => None,
                    },
                }
                .unwrap_or_else(|| {
                    eprintln!("Error: API endpoint must be provided via --api-endpoint");
                    std::process::exit(1);
                });
            let endpoint = commands::auth::normalize_api_endpoint(&endpoint);

            let result = if ci {
                commands::auth::execute_ci_login(endpoint, oidc_token_file, audience, scope).await
            } else {
                commands::auth::execute_login(endpoint, scope).await
            };
            if let Err(e) = result {
                eprintln!("Login failed: {:#}", e);
                std::process::exit(1);
            }
        }
        Commands::Logout => {
            if let Err(e) = commands::auth::execute_logout().await {
                eprintln!("Logout failed: {:#}", e);
                std::process::exit(1);
            }
        }
        Commands::Access => {
            commands::access::handle_show(json).await;
        }
        Commands::Local { command } => {
            let result = match command {
                LocalCommands::Up {
                    port,
                    image,
                    runner_image,
                    floci_image,
                    floci_env,
                    landing_zone,
                    registry_proxy,
                    registry_map,
                    pull_through,
                    runner_vpc,
                    speedup,
                } => {
                    commands::local::up(
                        port,
                        image,
                        runner_image,
                        floci_image,
                        floci_env,
                        landing_zone,
                        registry_proxy,
                        registry_map,
                        pull_through,
                        runner_vpc,
                        speedup,
                    )
                    .await
                }
                LocalCommands::Down => commands::local::down(),
                LocalCommands::Status => commands::local::status(),
            };
            commands::exit_on_err(result);
        }
        Commands::Mcp { command } => {
            match command {
                Some(McpCommands::SetupVscode) => {
                    if let Err(e) = commands::mcp::setup_vscode().await {
                        eprintln!("Failed to setup VS Code: {}", e);
                        std::process::exit(1);
                    }
                }
                Some(McpCommands::SetupClaude) => {
                    if let Err(e) = commands::mcp::setup_claude().await {
                        eprintln!("Failed to setup Claude Desktop: {}", e);
                        std::process::exit(1);
                    }
                }
                None => {
                    // MCP server runs in async context and uses stdio for JSON-RPC
                    // Do NOT initialize project/region as it would log to stderr
                    if let Err(e) = commands::mcp::run_mcp_server().await {
                        eprintln!("MCP server error: {}", e);
                        std::process::exit(1);
                    }
                }
            }
        }
        Commands::GenerateDocs => {
            use clap_markdown::MarkdownOptions;

            let options = MarkdownOptions::new()
                .show_footer(true)
                .show_table_of_contents(false);

            let markdown = clap_markdown::help_markdown_custom::<Cli>(&options);

            // Adjust heading levels based on command depth
            let processed_markdown = markdown
                .lines()
                .map(|line| {
                    if line.starts_with("## `infraweave") {
                        let cmd_start = line.find('`').unwrap() + 1;
                        let cmd_end = line[cmd_start..].find('`').unwrap();
                        let cmd = &line[cmd_start..cmd_start + cmd_end];
                        let depth = cmd.matches(' ').count();
                        let heading = "#".repeat(2 + depth);
                        format!("{} `{}`", heading, cmd)
                    } else {
                        line.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");

            // Replace title and inject ToC
            let output = processed_markdown
                .replace("# Command-Line Help for `infraweave`", "# CLI Reference")
                .replace(
                    "This document contains the help content for the `infraweave` command-line program.",
                    "This document contains the command-line reference for the InfraWeave CLI."
                );

            println!("{}", output);
        }
        Commands::Upgrade { check, prerelease } => {
            commands::upgrade::handle_upgrade(check, prerelease).await;
        }
    }
}

async fn run_tui() -> anyhow::Result<()> {
    use crossterm::{
        execute,
        terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
    };
    use ratatui::{backend::CrosstermBackend, Terminal};
    use std::io;

    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    // Create app and background task channel
    let mut app = cli::tui::App::new();
    let (bg_sender, mut bg_receiver) = cli::tui::background::create_channel();
    app.set_background_sender(bg_sender);

    app.preload_projects();

    // Main loop
    loop {
        // Process all pending background messages (non-blocking)
        cli::tui::background_tasks::process_background_messages(&mut app, &mut bg_receiver);

        // Check if we should trigger a reload after track switch
        app.check_track_switch_timeout();

        // Prepare loading state for pending actions
        if app.has_pending_action() {
            app.prepare_pending_action();
        }

        // Render the UI (will show loading screen if action is pending)
        terminal.draw(|f| cli::tui::ui::render(f, &mut app))?;

        // Process any pending actions after showing loading screen
        if app.has_pending_action() {
            app.process_pending_action().await?;
            continue; // Render the result immediately
        }

        // Handle user input events
        cli::tui::handlers::handle_events(&mut app).await?;

        if app.should_quit {
            break;
        }
    }

    // Restore terminal
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    Ok(())
}
