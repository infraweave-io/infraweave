//! `infraweave local`: a throwaway InfraWeave backend in Docker.
//!
//! Two containers: floci (AWS emulator) and the local API server,
//! internal-api-local (internal-api/Dockerfile.local.debian). The API
//! joins floci's network namespace, so both it and the host reach floci at
//! `localhost:4566`. That keeps the S3 presigned URLs the API hands out usable
//! from the host.
//!
//! Plan/apply jobs run the way they do when deployed: the API starts an ECS
//! task, and floci runs it as a runner container next to itself. floci gets
//! the Docker socket for that, and launches those containers into
//! [`NETWORK`], where its DNS resolves `localhost.floci.io` to itself.

use anyhow::{bail, Context, Result};
use colored::Colorize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const FLOCI_CONTAINER: &str = "infraweave-local-floci";
const API_CONTAINER: &str = "infraweave-local-api";
/// Docker network floci and the runner containers it starts share.
const NETWORK: &str = "infraweave-local";
/// Same image and port as internal_api::local_setup.
/// The floci release `local up` is tested with; --floci-image overrides it.
const FLOCI_IMAGE: &str = "floci/floci:2.7.0";
const FLOCI_PORT: u16 = 4566;
const DEFAULT_IMAGE_REPO: &str = "ghcr.io/infraweave-io/infraweave/internal-api-local";
const DEFAULT_RUNNER_IMAGE_REPO: &str = "ghcr.io/infraweave-io/infraweave/runner";
/// Provider downloads for landing zone applies, kept across `local up`s.
const PLUGIN_CACHE_VOLUME: &str = "infraweave-local-tf-plugins";
/// Region the local API runs in (internal_api::local_setup's default).
const LOCAL_REGION: &str = "us-west-2";
/// The registry proxy for container images (nginx in floci's namespace).
const IMAGE_PROXY_CONTAINER: &str = "infraweave-local-images";
const IMAGE_PROXY_IMAGE: &str = "nginx:1.27-alpine";
/// floci's data directory, shared with the proxy for floci's TLS certificate.
const FLOCI_DATA_VOLUME: &str = "infraweave-local-floci-data";

/// The image in `repo` published for this CLI version. docker.yml tags images
/// with the version, '+' replaced by '-'.
fn published_image(repo: &str) -> String {
    format!("{}:{}", repo, env!("APP_VERSION").replace('+', "-"))
}

/// The published runner image. Only its -fasttime variant can speed providers up.
fn default_runner_image(speedup: bool) -> String {
    let image = published_image(DEFAULT_RUNNER_IMAGE_REPO);
    if speedup {
        format!("{image}-fasttime")
    } else {
        image
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn up(
    port: u16,
    image: Option<String>,
    runner_image: Option<String>,
    floci_image: Option<String>,
    floci_env: Vec<String>,
    landing_zone: Option<PathBuf>,
    registry_proxy: bool,
    registry_map: Vec<String>,
    pull_through: Vec<String>,
    runner_vpc: Option<String>,
    speedup: Vec<String>,
) -> Result<()> {
    if port == FLOCI_PORT {
        bail!("Port {} is used by floci; pick another --port", FLOCI_PORT);
    }
    // Checked before anything starts, so a typo doesn't cost a full startup.
    let speedup = resolve_speedup(&speedup, std::env::var(SPEEDUP_ENV).ok().as_deref())?;
    let landing_zone = landing_zone.map(|dir| landing_zone_dir(&dir)).transpose()?;
    let registry_map = parse_registry_map(&registry_map)?;
    let pull_through = parse_pull_through(&pull_through)?;
    let floci_overrides = parse_floci_env(&floci_env)?;
    let (floci_env, floci_warnings) = resolve_floci_env(&floci_overrides);
    for warning in &floci_warnings {
        eprintln!("{} {}", "warning:".yellow(), warning);
    }
    // Before the local endpoint replaces the login below.
    let registry_proxy = if registry_proxy {
        Some(snapshot_real_login().await?)
    } else {
        None
    };
    docker(&["info"]).context("Docker is required for `infraweave local`")?;
    if !container_states()?.is_empty() {
        bail!("A local setup already exists; run `infraweave local down` first");
    }

    let image = image.unwrap_or_else(|| published_image(DEFAULT_IMAGE_REPO));
    let runner_image = runner_image.unwrap_or_else(|| default_runner_image(!speedup.is_empty()));
    ensure_image(&runner_image)?;
    let floci_image = floci_image.unwrap_or_else(|| FLOCI_IMAGE.to_string());
    ensure_image(&floci_image)?;
    let endpoint = format!("http://localhost:{}", port);

    // On failure, remove only what this invocation created: a concurrent
    // `local up` may own containers with the same names.
    let mut created = Vec::new();
    let started = start(
        port,
        &image,
        &runner_image,
        &floci_image,
        &floci_env,
        registry_proxy.as_ref(),
        &registry_map,
        &pull_through,
        &endpoint,
        &speedup,
        &mut created,
    );
    if let Err(e) = started.await {
        if created.contains(&API_CONTAINER) {
            if let Ok(logs) = docker(&["logs", "--tail", "30", API_CONTAINER]) {
                eprintln!("{}\n{}", "Local API logs:".dimmed(), logs);
            }
        }
        remove_best_effort(&created);
        return Err(e);
    }

    if let Some(dir) = &landing_zone {
        if let Err(e) = apply_landing_zone(dir, &runner_image) {
            remove_best_effort(&created);
            return Err(e.context("Landing zone apply failed; removed the local containers"));
        }
    }

    if let Some(vpc) = &runner_vpc {
        if let Err(e) = configure_runner_vpc(vpc).await {
            remove_best_effort(&created);
            return Err(
                e.context("Failed to put the runners in that VPC; removed the local containers")
            );
        }
    }

    if let Err(e) = crate::commands::auth::store_local_tokens(&endpoint) {
        remove_best_effort(&created);
        return Err(
            e.context("Failed to store the local API endpoint; removed the local containers")
        );
    }

    println!("\n{}", "✓ Local InfraWeave is running.".green());
    println!("  API:    {}", endpoint);
    println!(
        "  floci:  http://localhost:{} (in-memory; data is lost on `infraweave local down`)",
        FLOCI_PORT
    );
    println!("  runner: {}", runner_image);
    if !speedup.is_empty() {
        let providers: Vec<String> = speedup
            .iter()
            .map(|(name, n)| format!("{name} {n}x"))
            .collect();
        println!("  speedup: {}", providers.join(", "));
    }
    if floci_image != FLOCI_IMAGE {
        println!("  floci image: {}", floci_image);
    }
    // Names only: a value may be a token, and this output ends up in CI logs.
    // (An override of one of local up's own settings also prints its values,
    // in the warning above; none of those takes a secret.)
    if !floci_overrides.is_empty() {
        let names: Vec<&str> = floci_overrides.keys().map(String::as_str).collect();
        println!("  floci env: {}", names.join(", "));
    }
    if let Some(dir) = &landing_zone {
        println!("  landing zone: {}", dir.display());
    }
    if let Some(proxy) = &registry_proxy {
        println!(
            "  registry proxy: {} (for modules, stacks and providers not published locally)",
            proxy.endpoint
        );
    }
    for (from, to) in &registry_map {
        println!("  images: {} -> {}", from, to);
    }
    for (prefix, upstream) in &pull_through {
        println!("  pull-through: {}/ -> {}", prefix, upstream);
    }
    println!("\nTry:");
    println!("  infraweave provider list");
    println!("  infraweave module publish dev <path-to-module>");
    println!("  infraweave apply <environment> <claim.yaml>");
    warn_about_overriding_env(&endpoint);
    println!(
        "{}",
        "The CLI now points at the local API. Run `infraweave login --api-endpoint <url>` to switch back."
            .dimmed()
    );
    Ok(())
}

/// Starts both containers, recording in `created` each one this call created.
#[allow(clippy::too_many_arguments)]
async fn start(
    port: u16,
    image: &str,
    runner_image: &str,
    floci_image: &str,
    floci_env: &BTreeMap<String, String>,
    registry_proxy: Option<&RegistryProxy>,
    registry_map: &[(String, String)],
    pull_through: &[(String, String)],
    endpoint: &str,
    speedup: &BTreeMap<String, u32>,
    created: &mut Vec<&'static str>,
) -> Result<()> {
    ensure_network()?;

    println!("Starting floci...");
    // Publish the API port here as well: the API container shares this
    // container's network namespace and cannot publish ports itself.
    let mut floci_args = vec![
        "--network".to_string(),
        NETWORK.to_string(),
        "-p".to_string(),
        format!("127.0.0.1:{0}:{0}", FLOCI_PORT),
        "-p".to_string(),
        format!("127.0.0.1:{0}:{0}", port),
        // floci runs ECS tasks (the runners) as sibling containers.
        "-v".to_string(),
        "/var/run/docker.sock:/var/run/docker.sock".to_string(),
        // The image proxy reads floci's certificate from here.
        "-v".to_string(),
        format!("{}:/app/data", FLOCI_DATA_VOLUME),
    ];
    for (name, value) in floci_env {
        floci_args.push("-e".to_string());
        floci_args.push(format!("{}={}", name, value));
    }
    floci_args.push(floci_image.to_string());
    let floci_args: Vec<&str> = floci_args.iter().map(String::as_str).collect();
    run_container(FLOCI_CONTAINER, &floci_args, created)?;
    // Any HTTP response means floci is listening.
    wait_for(
        &format!("http://localhost:{}/", FLOCI_PORT),
        FLOCI_CONTAINER,
        false,
    )
    .await?;

    start_image_proxy(registry_map, pull_through, created)?;

    println!("Starting local API ({})...", image);
    let mut args = vec![
        "--network".to_string(),
        format!("container:{}", FLOCI_CONTAINER),
        "-e".to_string(),
        format!("FLOCI_ENDPOINT=http://localhost:{}", FLOCI_PORT),
        "-e".to_string(),
        format!("PORT={}", port),
        "-e".to_string(),
        format!("INFRAWEAVE_RUNNER_IMAGE={}", runner_image),
    ];
    // The local API passes it on to the runners, which run tofu through
    // fasttime when it is above 1 (see terraform_runner/fasttime/).
    if !speedup.is_empty() {
        let entries: Vec<String> = speedup
            .iter()
            .map(|(name, n)| format!("{name}={n}"))
            .collect();
        args.extend([
            "-e".to_string(),
            format!("{}={}", SPEEDUP_ENV, entries.join(",")),
        ]);
    }
    if let Some(proxy) = registry_proxy {
        args.extend(proxy.docker_args());
    }

    let cache = provider_cache_dir()?;
    args.extend([
        "-v".to_string(),
        format!("{}:/provider-cache", cache.display()),
        "-e".to_string(),
        "PROVIDER_CACHE_DIR=/provider-cache".to_string(),
        "-e".to_string(),
        format!("PROVIDER_TARGET=linux_{}", docker_arch()?),
    ]);
    // As your user: it writes to the cache and the login copy, both yours.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = tokio::fs::metadata(&cache).await?;
        args.extend([
            "--user".to_string(),
            format!("{}:{}", meta.uid(), meta.gid()),
        ]);
    }
    args.push(image.to_string());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run_container(API_CONTAINER, &args, created)?;
    // The API creates tables and buckets before it starts listening.
    wait_for(&format!("{}/api/v1/meta", endpoint), API_CONTAINER, true).await
}

/// The real API the local one reads through to (`--registry-proxy`), and
/// where its login is kept for the local API container.
struct RegistryProxy {
    endpoint: String,
    dir: PathBuf,
}

impl RegistryProxy {
    /// Mounts the login and turns the proxy on in the local API (which runs as
    /// your user, so it can read the token file and save refreshed tokens).
    fn docker_args(&self) -> Vec<String> {
        let mut args = vec![
            "-v".to_string(),
            format!("{}:/registry-proxy", self.dir.display()),
            "-e".to_string(),
            "INFRAWEAVE_CONFIG_DIR=/registry-proxy".to_string(),
            "-e".to_string(),
            "INFRAWEAVE_REGISTRY_PROXY=1".to_string(),
        ];
        // A `login --ci` login also needs the WAF header, and GitHub's OIDC
        // request variables to exchange again when the token expires. A bare
        // `-e NAME` passes the value on without putting it in the command line.
        for name in [
            http_client::CI_HEADER_ENV,
            "ACTIONS_ID_TOKEN_REQUEST_URL",
            "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
        ] {
            if std::env::var_os(name).is_some() {
                args.extend(["-e".to_string(), name.to_string()]);
            }
        }
        args
    }
}

/// Copies the current login, to the real API, to `<config dir>/registry-proxy`:
/// `local up` replaces the login with the local endpoint afterwards. When the
/// login already is the local one (a second `local up`), the earlier copy is
/// used.
async fn snapshot_real_login() -> Result<RegistryProxy> {
    use http_client::tokens::{load_tokens, load_tokens_from, store_tokens_at};

    let dir = env_utils::config_path::get_config_dir()?.join("registry-proxy");
    let copy = dir.join("tokens.json");
    let is_local =
        |endpoint: &str| endpoint.contains("localhost") || endpoint.contains("127.0.0.1");

    let tokens = match load_tokens().await {
        Ok(tokens) if !is_local(&tokens.api_endpoint) => {
            tokio::fs::create_dir_all(&dir)
                .await
                .with_context(|| format!("Failed to create {}", dir.display()))?;
            store_tokens_at(&copy, &tokens)?;
            tokens
        }
        _ => load_tokens_from(&copy).map_err(|_| {
            anyhow::anyhow!(
                "--registry-proxy reads through to the API you are logged in to; \
                 run `infraweave login` first"
            )
        })?,
    };
    Ok(RegistryProxy {
        endpoint: tokens.api_endpoint,
        dir,
    })
}

/// Absolute path of a landing zone directory, which must hold `.tf` files.
fn landing_zone_dir(dir: &Path) -> Result<PathBuf> {
    let dir = dir
        .canonicalize()
        .with_context(|| format!("Landing zone {} not found", dir.display()))?;
    let has_tf = std::fs::read_dir(&dir)
        .with_context(|| format!("Landing zone {} is not a readable directory", dir.display()))?
        .filter_map(|entry| entry.ok())
        .any(|entry| entry.path().extension().is_some_and(|ext| ext == "tf"));
    if !has_tf {
        bail!("Landing zone {} has no .tf files", dir.display());
    }
    Ok(dir)
}

/// Applies the landing zone to floci with the runner image's tofu, from a
/// container in floci's network namespace. The state stays in that throwaway
/// container: floci is in-memory, so every `local up` starts from nothing.
fn apply_landing_zone(dir: &Path, runner_image: &str) -> Result<()> {
    println!("Applying landing zone {}...", dir.display());
    let mount = format!("{}:/landing-zone:ro", dir.display());
    let cache = format!("{}:/plugin-cache", PLUGIN_CACHE_VOLUME);
    let floci = format!("AWS_ENDPOINT_URL=http://localhost:{}", FLOCI_PORT);
    let region = format!("AWS_REGION={}", LOCAL_REGION);
    let default_region = format!("AWS_DEFAULT_REGION={}", LOCAL_REGION);
    // Work on a copy: tofu writes .terraform and state next to the code, and
    // a host .terraform holds providers for the host's platform.
    let script = "set -e; cp -R /landing-zone /tmp/lz; cd /tmp/lz; \
                  rm -rf .terraform terraform.tfstate terraform.tfstate.backup; \
                  tofu init -input=false; tofu apply -input=false -auto-approve";
    let status = Command::new("docker")
        .args([
            "run",
            "--rm",
            "--network",
            &format!("container:{}", FLOCI_CONTAINER),
            // root, to write to the plugin cache volume
            "--user",
            "0:0",
            "--entrypoint",
            "sh",
            "-v",
            &mount,
            "-v",
            &cache,
            "-e",
            "TF_PLUGIN_CACHE_DIR=/plugin-cache",
            "-e",
            "TF_IN_AUTOMATION=1",
            "-e",
            &floci,
            "-e",
            "AWS_ACCESS_KEY_ID=test",
            "-e",
            "AWS_SECRET_ACCESS_KEY=test",
            "-e",
            &region,
            "-e",
            &default_region,
            // Bucket hostnames under localhost don't resolve in the container.
            "-e",
            "AWS_S3_USE_PATH_STYLE=true",
            runner_image,
            "-c",
            script,
        ])
        .stdin(Stdio::null())
        .status()
        .context("Failed to run `docker`; is it installed and on PATH?")?;
    if !status.success() {
        bail!("tofu apply of {} exited with {}", dir.display(), status);
    }
    Ok(())
}

/// floci's environment, as `local up` sets it. `--floci-env` may override any
/// of these (see [`resolve_floci_env`]), so the defaults live here only; any
/// other `FLOCI_*` can be added.
const FLOCI_DEFAULT_ENV: &[(&str, &str)] = &[
    ("FLOCI_SERVICES_DOCKER_NETWORK", NETWORK),
    ("FLOCI_STORAGE_MODE", "memory"),
    ("FLOCI_SERVICES_UI_ENABLED", "false"),
    // HTTPS with floci's CA, which the containers floci starts (runners,
    // EKS nodes) trust. With the DNS override, AWS names there resolve to
    // floci, and its certificate covers them.
    ("FLOCI_TLS_ENABLED", "true"),
    ("FLOCI_DNS_SPOOF_AWS_ENDPOINTS", "true"),
    // Port 443 in floci's namespace is the image proxy's, which passes
    // everything but registry traffic on to floci.
    ("FLOCI_TLS_AWS_HTTPS_PORT", "0"),
    // Runner tasks get their task role's credentials, as on ECS, instead
    // of floci's default account: what they may do (in an EKS cluster,
    // say) then depends on that role, as deployed.
    ("FLOCI_SERVICES_ECS_TASK_ROLE_CREDENTIALS_ENABLED", "true"),
    ("FLOCI_SERVICES_ECS_DOCKER_NETWORK", NETWORK),
    // A Docker network per VPC; an awsvpc task (a runner) joins its VPC's
    // at its ENI address, so floci sees it inside that VPC (see --runner-vpc).
    ("FLOCI_SERVICES_EC2_VPC_NETWORKS_ENABLED", "true"),
    ("FLOCI_SERVICES_EC2_MOCK", "false"),
];

/// Environment default for `--speedup`, in the same NAME=N form; also how the
/// value reaches the local API, the runners and fasttime in them.
const SPEEDUP_ENV: &str = "INFRAWEAVE_LOCAL_SPEEDUP";

/// `--speedup NAME=N` values, else `INFRAWEAVE_LOCAL_SPEEDUP`'s: the factor
/// of each provider sped up (above 1; a later value for a provider wins).
fn resolve_speedup(flag: &[String], env: Option<&str>) -> Result<BTreeMap<String, u32>> {
    let from_env = flag.is_empty();
    let values: Vec<&str> = if from_env {
        env.unwrap_or_default().split(',').collect()
    } else {
        flag.iter().map(String::as_str).collect()
    };
    let mut speedup = BTreeMap::new();
    for value in values.into_iter().map(str::trim).filter(|v| !v.is_empty()) {
        let parsed = value.split_once('=').and_then(|(name, n)| {
            let name = name.trim();
            let valid_name = !name.is_empty()
                && (name.bytes())
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            let n = n
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|n| (1..=100).contains(n))?;
            valid_name.then(|| (name.to_string(), n))
        });
        let Some((name, n)) = parsed else {
            let source = if from_env { SPEEDUP_ENV } else { "--speedup" };
            bail!("{source} takes NAME=N, a provider type and a whole number from 1 to 100 (e.g. aws=10), not {value:?}");
        };
        speedup.insert(name, n);
    }
    speedup.retain(|_, n| *n > 1);
    Ok(speedup)
}

/// Parses `--floci-env NAME=VALUE` values. Any `FLOCI_*` name is accepted, so
/// a setting of a floci service added later needs no change here.
fn parse_floci_env(values: &[String]) -> Result<BTreeMap<String, String>> {
    let mut parsed = BTreeMap::new();
    for value in values {
        let (name, setting) = value
            .split_once('=')
            .filter(|(name, _)| !name.is_empty() && !name.contains(char::is_whitespace))
            // Not echoing the argument: it may hold a mistyped secret.
            .ok_or_else(|| anyhow::anyhow!("--floci-env expects NAME=VALUE"))?;
        if !name.starts_with("FLOCI_") {
            bail!(
                "--floci-env takes floci's own settings, which start with FLOCI_: {}",
                name
            );
        }
        if parsed
            .insert(name.to_string(), setting.to_string())
            .is_some()
        {
            bail!("--floci-env names {} twice", name);
        }
    }
    Ok(parsed)
}

/// floci's environment: [`FLOCI_DEFAULT_ENV`] with the `--floci-env` values
/// applied. Returns a warning for each default that was overridden, since the
/// rest of the setup (TLS, the image proxy, the runner network) may rely on it.
fn resolve_floci_env(
    overrides: &BTreeMap<String, String>,
) -> (BTreeMap<String, String>, Vec<String>) {
    let mut env: BTreeMap<String, String> = FLOCI_DEFAULT_ENV
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    let mut warnings = Vec::new();
    for (name, value) in overrides {
        if let Some(default) = env.insert(name.clone(), value.clone()) {
            warnings.push(format!(
                "You have overridden {} ({} -> {}). `local up` sets it for the rest of the setup; you are on your own.",
                name, default, value
            ));
        }
    }
    (env, warnings)
}

/// Parses `--registry-map FROM=TO` values.
fn parse_registry_map(values: &[String]) -> Result<Vec<(String, String)>> {
    values
        .iter()
        .map(|value| {
            let (from, to) = value
                .split_once('=')
                .filter(|(from, to)| !from.trim().is_empty() && !to.trim().is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("--registry-map expects FROM=TO, got '{}'", value)
                })?;
            let host = |s: &str| {
                s.trim()
                    .trim_start_matches("https://")
                    .trim_end_matches('/')
                    .to_string()
            };
            Ok((host(from), host(to)))
        })
        .collect()
}

/// Parses `--pull-through PREFIX=UPSTREAM` values.
fn parse_pull_through(values: &[String]) -> Result<Vec<(String, String)>> {
    let mut rules: Vec<(String, String)> = Vec::new();
    for value in values {
        let (prefix, upstream) = value
            .split_once('=')
            .map(|(prefix, upstream)| {
                (
                    prefix.trim().trim_matches('/'),
                    upstream
                        .trim()
                        .trim_start_matches("https://")
                        .trim_end_matches('/'),
                )
            })
            .filter(|(prefix, upstream)| {
                !prefix.is_empty()
                    && prefix
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._/-".contains(c))
                    && is_registry_host(upstream)
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "--pull-through expects PREFIX=REGISTRY (e.g. ghcr=ghcr.io), got '{}'",
                    value
                )
            })?;
        if rules.iter().any(|(seen, _)| seen == prefix) {
            bail!("--pull-through names the prefix {} twice", prefix);
        }
        rules.push((prefix.to_string(), upstream.to_string()));
    }
    Ok(rules)
}

/// Whether `host` is a registry host name, optionally with a port. It goes
/// into the nginx configuration, so nothing else is let through.
fn is_registry_host(host: &str) -> bool {
    let (name, port) = match host.split_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
        && port.is_none_or(|p| {
            p.chars().all(|c| c.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|port| port > 0)
        })
}

/// nginx directives that set the `Authorization` header to `scheme credential`.
/// An ECR login is several KB, and nginx takes at most 4 KB per parameter: set
/// it in parts and join them in the header.
fn authorization_directives(scheme: &str, credential: &str) -> String {
    let mut lines = String::new();
    let mut joined = String::new();
    for (i, part) in credential.as_bytes().chunks(2000).enumerate() {
        lines.push_str(&format!(
            "set $auth{} \"{}\";\n      ",
            i,
            String::from_utf8_lossy(part)
        ));
        joined.push_str(&format!("$auth{}", i));
    }
    format!(
        "{}proxy_set_header Authorization \"{} {}\";",
        lines, scheme, joined
    )
}

/// The `Authorization` scheme and credential `registry` takes for a Docker
/// login `basic` (base64 of `user:secret`). ghcr.io takes the secret alone as
/// a Bearer token, not Basic. The login itself is found under the registry as
/// written in the rule, so `ghcr.io:443` needs a login stored under that name.
fn registry_authorization(registry: &str, basic: &str) -> (&'static str, String) {
    use base64::Engine as _;
    // by host name: ghcr.io:443 is the same registry
    let host = registry.split_once(':').map_or(registry, |(host, _)| host);
    if host == "ghcr.io" {
        let secret = base64::engine::general_purpose::STANDARD
            .decode(basic)
            .ok()
            .and_then(|decoded| String::from_utf8(decoded).ok())
            .and_then(|login| login.split_once(':').map(|(_, secret)| secret.to_string()));
        if let Some(secret) = secret {
            return (
                "Bearer",
                base64::engine::general_purpose::STANDARD.encode(secret),
            );
        }
    }
    ("Basic", basic.to_string())
}

/// The nginx `map` (http level) `pull_through_locations` needs: the client's
/// `Authorization` when it is a Bearer token, nothing otherwise.
fn pull_through_map(rules: &[(String, String)]) -> String {
    if rules.is_empty() {
        return String::new();
    }
    "  map $http_authorization $pt_auth {\n    \"~*^Bearer \" $http_authorization;\n    default \"\";\n  }\n".to_string()
}

/// The nginx locations that serve each `--pull-through` rule: a request for
/// `/v2/<prefix>/<path>` on a registry host becomes `/v2/<path>` on the
/// upstream, as a pull-through cache rule of a cloud's registry does. With a
/// Docker login for the upstream the proxy sends it. Without one, only a
/// Bearer token of the client goes through (see [`pull_through_map`]), so the
/// client can answer the upstream's token challenge itself while the login it
/// holds for the registry host here (floci's ECR) never reaches the upstream.
fn pull_through_locations(
    rules: &[(String, String)],
    login: impl Fn(&str) -> Option<String>,
) -> String {
    if rules.is_empty() {
        return String::new();
    }
    // nginx takes the first location that matches: the longest prefix first.
    let mut rules: Vec<&(String, String)> = rules.iter().collect();
    rules.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));
    let mut locations = String::new();
    for (prefix, upstream) in rules {
        let authorization = match login(upstream) {
            Some(basic) => {
                let (scheme, credential) = registry_authorization(upstream, &basic);
                authorization_directives(scheme, &credential)
            }
            None => "proxy_set_header Authorization $pt_auth;".to_string(),
        };
        locations.push_str(&format!(
            r#"
    location ~ ^/v2/{prefix_pattern}/(?<pt_path>.+)$ {{
      # a pull cache only reads: a push to the local registry must not reach
      # the upstream, whatever its login may write
      limit_except GET {{ deny all; }}
      proxy_pass https://{upstream}/v2/$pt_path$is_args$args;
      proxy_set_header Host {upstream};
      {authorization}
      proxy_intercept_errors on;
      error_page 301 302 303 307 308 = @pull_through_redirect;
    }}
"#,
            prefix_pattern = prefix.replace('.', "\\."),
        ));
    }
    // Layers are served from a CDN the registry redirects to. Followed here:
    // floci's DNS would send the CDN's name to floci.
    locations.push_str(
        r#"
    location @pull_through_redirect {
      set $target $upstream_http_location;
      proxy_pass $target;
      proxy_set_header Authorization "";
    }
"#,
    );
    locations
}

/// Starts nginx in floci's network namespace, on port 443, where floci's DNS
/// sends every AWS name. It answers as:
/// - each `--registry-map` FROM: forwarded to TO with the Docker login for TO,
///   following TO's redirects itself (ECR sends layers to S3, whose names
///   floci's DNS would otherwise send to floci);
/// - each `--pull-through` PREFIX, under a registry host floci serves:
///   forwarded to the upstream registry (see [`pull_through_locations`]);
/// - any other `<account>.dkr.ecr.<region>.amazonaws.com`: floci's ECR, which
///   floci only serves under its own names;
/// - everything else: floci, as without it.
fn start_image_proxy(
    registry_map: &[(String, String)],
    pull_through: &[(String, String)],
    created: &mut Vec<&'static str>,
) -> Result<()> {
    println!("Starting the registry proxy...");
    let mut mapped = String::new();
    for (from, to) in registry_map {
        let authorization = match registry_auth(to) {
            Some(auth) => authorization_directives("Basic", &auth),
            None => {
                eprintln!(
                    "{}",
                    format!(
                        "No Docker login for {}; pulls through it are anonymous (run `docker login {}`).",
                        to, to
                    )
                    .yellow()
                );
                String::new()
            }
        };
        mapped.push_str(&format!(
            r#"
  server {{
    listen 443 ssl;
    server_name {from};
    location / {{
      proxy_pass https://{to};
      proxy_set_header Host {to};
      {authorization}
      proxy_intercept_errors on;
      error_page 301 302 303 307 308 = @redirect;
    }}
    location @redirect {{
      set $target $upstream_http_location;
      proxy_pass $target;
      proxy_set_header Authorization "";
    }}
  }}
"#,
        ));
    }

    let logins: HashMap<&str, Option<String>> = pull_through
        .iter()
        .map(|(_, upstream)| (upstream.as_str(), registry_auth(upstream)))
        .collect();
    for (upstream, login) in &logins {
        if login.is_none() {
            eprintln!(
                "{}",
                format!(
                    "No Docker login for {}; pulls through it are anonymous (run `docker login {}` for a private registry).",
                    upstream, upstream
                )
                .yellow()
            );
        }
    }
    let pull_through_map = pull_through_map(pull_through);
    let pull_through = pull_through_locations(pull_through, |registry| {
        logins.get(registry).cloned().flatten()
    });

    let nginx_config = format!(
        r#"events {{}}
http {{
  client_max_body_size 0;
  proxy_request_buffering off;
  proxy_buffering off;
  proxy_http_version 1.1;
  proxy_read_timeout 600s;
  proxy_ssl_server_name on;
  # Docker's DNS, not floci's: real registries and their S3 redirects.
  resolver 127.0.0.11 ipv6=off;
  ssl_certificate     /floci-data/tls/floci-server.crt;
  ssl_certificate_key /floci-data/tls/floci-server.key;
{pull_through_map}{mapped}
  server {{
    listen 443 ssl;
    server_name ~^(?<acct>[0-9]+)\.dkr\.ecr\.(?<reg>[a-z0-9-]+)\.amazonaws\.com$;{pull_through}
    location / {{
      proxy_pass http://127.0.0.1:{port};
      proxy_set_header Host $acct.dkr.ecr.$reg.localhost:{port};
    }}
  }}
  server {{
    listen 443 ssl default_server;
    location / {{
      proxy_pass https://127.0.0.1:{port};
      proxy_ssl_verify off;
      proxy_set_header Host $host;
    }}
  }}
}}
"#,
        port = FLOCI_PORT
    );

    let args = [
        "--network".to_string(),
        format!("container:{}", FLOCI_CONTAINER),
        "-v".to_string(),
        format!("{}:/floci-data:ro", FLOCI_DATA_VOLUME),
        "-e".to_string(),
        format!("NGINX_CONF={}", nginx_config),
        IMAGE_PROXY_IMAGE.to_string(),
        "sh".to_string(),
        "-c".to_string(),
        r#"printf '%s' "$NGINX_CONF" > /etc/nginx/nginx.conf && exec nginx -g 'daemon off;'"#
            .to_string(),
    ];
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run_container(IMAGE_PROXY_CONTAINER, &args, created)
}

/// The Docker login for `registry` as a Basic credential (base64 of
/// `user:secret`): from `auths` in the Docker config, or from the credential
/// helper it names.
fn registry_auth(registry: &str) -> Option<String> {
    use base64::Engine as _;
    let config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(docker_config_file()?).ok()?).ok()?;
    for key in [registry.to_string(), format!("https://{}", registry)] {
        if let Some(auth) = config["auths"][&key]["auth"].as_str() {
            return Some(auth.to_string());
        }
    }
    let helper = config["credHelpers"][registry]
        .as_str()
        .or_else(|| config["credsStore"].as_str())?;
    let mut child = Command::new(format!("docker-credential-{}", helper))
        .arg("get")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    {
        use std::io::Write;
        child.stdin.take()?.write_all(registry.as_bytes()).ok()?;
    }
    let output = child.wait_with_output().ok()?;
    let credential: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let (user, secret) = (
        credential["Username"].as_str()?,
        credential["Secret"].as_str()?,
    );
    Some(base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", user, secret)))
}

/// Points the runner at a VPC (`--runner-vpc`), as the workload module's
/// `subnet_ids` do when deployed: its private subnets (all of them when none is
/// named `*private*`) and its default security group go into the SSM
/// parameters `start_runner` reads. With floci's VPC networks on, a runner then
/// joins that VPC, so it reaches what lives there under the addresses and
/// names a caller inside gets (an EKS cluster's private endpoint, say).
async fn configure_runner_vpc(vpc_name: &str) -> Result<()> {
    let vpcs = floci_ec2(&[
        ("Action", "DescribeVpcs"),
        ("Filter.1.Name", "tag:Name"),
        ("Filter.1.Value.1", vpc_name),
    ])
    .await?;
    let vpc_id = xml_values(&vpcs, "vpcId")
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("No VPC named '{}' (from the landing zone?)", vpc_name))?;

    let subnets_in = |name_filter: Option<&'static str>| {
        let vpc_id = vpc_id.clone();
        async move {
            let mut params = vec![
                ("Action", "DescribeSubnets"),
                ("Filter.1.Name", "vpc-id"),
                ("Filter.1.Value.1", vpc_id.as_str()),
            ];
            if let Some(filter) = name_filter {
                params.extend([("Filter.2.Name", "tag:Name"), ("Filter.2.Value.1", filter)]);
            }
            floci_ec2(&params)
                .await
                .map(|xml| xml_values(&xml, "subnetId"))
        }
    };
    let mut subnets = subnets_in(Some("*private*")).await?;
    if subnets.is_empty() {
        subnets = subnets_in(None).await?;
    }
    if subnets.is_empty() {
        bail!("VPC '{}' ({}) has no subnets", vpc_name, vpc_id);
    }
    let groups = floci_ec2(&[
        ("Action", "DescribeSecurityGroups"),
        ("Filter.1.Name", "vpc-id"),
        ("Filter.1.Value.1", &vpc_id),
        ("Filter.2.Name", "group-name"),
        ("Filter.2.Value.1", "default"),
    ])
    .await?;
    let security_group = xml_values(&groups, "groupId")
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("VPC '{}' has no default security group", vpc_name))?;

    let environment = "dev"; // internal_api::local_setup's ENVIRONMENT default
    for (name, value) in [
        ("workload_ecs_subnet_id", subnets.join(",")),
        ("workload_ecs_security_group", security_group),
    ] {
        floci_json(
            "ssm",
            "AmazonSSM.PutParameter",
            serde_json::json!({
                "Name": format!("/infraweave/{}/{}/{}", LOCAL_REGION, environment, name),
                "Value": value,
                "Type": "String",
                "Overwrite": true,
            }),
        )
        .await?;
    }
    println!(
        "Runners run in {} ({}: {})",
        vpc_name,
        vpc_id,
        subnets.join(", ")
    );
    Ok(())
}

/// The credential scope floci reads the region from; it doesn't check signatures.
fn floci_authorization(service: &str) -> String {
    format!(
        "AWS4-HMAC-SHA256 Credential=test/20260101/{}/{}/aws4_request, SignedHeaders=host, Signature=0",
        LOCAL_REGION, service
    )
}

/// An EC2 (query protocol) call to floci; returns the XML response.
async fn floci_ec2(params: &[(&str, &str)]) -> Result<String> {
    let mut form = vec![("Version", "2016-11-15")];
    form.extend_from_slice(params);
    let response = reqwest::Client::new()
        .post(format!("http://localhost:{}/", FLOCI_PORT))
        .header("Authorization", floci_authorization("ec2"))
        .form(&form)
        .send()
        .await
        .context("Failed to reach floci")?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!("EC2 {} failed: {} {}", params[0].1, status, body);
    }
    Ok(body)
}

/// A JSON-protocol call (SSM, ...) to floci.
async fn floci_json(service: &str, target: &str, body: serde_json::Value) -> Result<()> {
    let response = reqwest::Client::new()
        .post(format!("http://localhost:{}/", FLOCI_PORT))
        .header("Content-Type", "application/x-amz-json-1.1")
        .header("X-Amz-Target", target)
        .header("Authorization", floci_authorization(service))
        .json(&body)
        .send()
        .await
        .context("Failed to reach floci")?;
    let status = response.status();
    if !status.is_success() {
        bail!(
            "{} failed: {} {}",
            target,
            status,
            response.text().await.unwrap_or_default()
        );
    }
    Ok(())
}

/// The texts of every <tag>…</tag> in `xml`, in order.
fn xml_values(xml: &str, tag: &str) -> Vec<String> {
    let (open, close) = (format!("<{}>", tag), format!("</{}>", tag));
    let mut values = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        rest = &rest[start + open.len()..];
        let Some(end) = rest.find(&close) else { break };
        if !values.iter().any(|v| v == &rest[..end]) {
            values.push(rest[..end].to_string());
        }
        rest = &rest[end + close.len()..];
    }
    values
}

/// `<config dir>/local/provider-cache`, created if needed; `down` keeps it.
fn provider_cache_dir() -> Result<PathBuf> {
    let dir = env_utils::config_path::get_config_dir()?
        .join("local")
        .join("provider-cache");
    std::fs::create_dir_all(&dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    Ok(dir)
}

/// The Docker host's architecture as Terraform names it: arm64 or amd64.
fn docker_arch() -> Result<&'static str> {
    Ok(
        match docker(&["info", "--format", "{{.Architecture}}"])?.as_str() {
            "aarch64" | "arm64" => "arm64",
            _ => "amd64",
        },
    )
}

/// Where the Docker CLI keeps its login, looked up as it does.
fn docker_config_file() -> Option<PathBuf> {
    std::env::var_os("DOCKER_CONFIG")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".docker")))
        .map(|dir| dir.join("config.json"))
        .filter(|path| path.exists())
}

pub fn down() -> Result<()> {
    let existing = container_states()?;
    let networks = floci_networks()?;
    let launched = floci_containers(&networks)?;
    if existing.is_empty() && launched.is_empty() && networks.is_empty() {
        println!("No local InfraWeave setup to stop.");
        return Ok(());
    }
    // What floci started (runners, the ECR registry, EKS nodes, the task
    // credentials helper) outlives it, and a later floci refuses to start
    // tasks while old runners exist.
    for id in &launched {
        docker(&["rm", "-f", id]).with_context(|| format!("Failed to remove container {}", id))?;
    }
    // API first: it lives in floci's network namespace.
    for name in [API_CONTAINER, IMAGE_PROXY_CONTAINER, FLOCI_CONTAINER] {
        if existing.contains_key(name) {
            docker(&["rm", "-f", name]).with_context(|| format!("Failed to remove {}", name))?;
        }
    }
    // What is still attached to a network, and floci started without its
    // labels (an EKS cluster's container, say), would keep the network from
    // being removed. Everything on these networks is part of this setup. A
    // container may be gone already (floci's children stop with it), so this
    // is best effort: removing the network below is the check.
    for network in &networks {
        for name in network_members(network) {
            let _ = docker(&["rm", "-f", &name]);
        }
    }
    // floci's per-VPC networks, then the shared one.
    for network in networks.iter().filter(|n| n.as_str() != NETWORK) {
        docker(&["network", "rm", network]).with_context(|| {
            format!(
                "Failed to remove network {}{}",
                network,
                attached_note(&network_members(network))
            )
        })?;
    }
    if network_exists()? {
        docker(&["network", "rm", NETWORK]).map_err(|e| {
            anyhow::anyhow!(
                "Failed to remove the local network{}: {:#}",
                attached_note(&network_members(NETWORK)),
                e
            )
        })?;
    }
    // floci keeps an EKS cluster's data and the ECR registry on volumes; a
    // cluster created again under the same name would start on the old data.
    // The provider cache (PLUGIN_CACHE_VOLUME) is kept on purpose.
    let mut volumes: Vec<String> = docker(&["volume", "ls", "-q", "--filter", "name=floci-aws-"])?
        .lines()
        .filter(|v| v.starts_with("floci-aws-"))
        .map(str::to_string)
        .collect();
    volumes.push(FLOCI_DATA_VOLUME.to_string());
    for volume in &volumes {
        let _ = docker(&["volume", "rm", "-f", volume]);
    }
    println!("{}", "✓ Local InfraWeave stopped.".green());
    Ok(())
}

/// The shared network and the per-VPC networks floci created on it
/// (`floci-aws-vpc-<port>-...`).
fn floci_networks() -> Result<Vec<String>> {
    let out = docker(&["network", "ls", "--format", "{{.Name}}"])?;
    let vpc_prefix = format!("floci-aws-vpc-{}-", FLOCI_PORT);
    Ok(out
        .lines()
        .filter(|n| *n == NETWORK || n.starts_with(&vpc_prefix))
        .map(str::to_string)
        .collect())
}

/// Containers floci started on this setup's networks: ECS tasks (the
/// runners), the ECR registry, EKS nodes, helpers.
fn floci_containers(networks: &[String]) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for network in networks {
        for label in ["io.floci", "floci"] {
            let out = docker(&[
                "ps",
                "-aq",
                "--filter",
                &format!("label={}", label),
                "--filter",
                &format!("network={}", network),
            ])?;
            for id in out.lines() {
                if !ids.iter().any(|known| known == id) {
                    ids.push(id.to_string());
                }
            }
        }
    }
    Ok(ids)
}

/// Names of the containers with an endpoint on a network (the ones that keep
/// it from being removed); none when the network is gone.
fn network_members(network: &str) -> Vec<String> {
    docker(&[
        "network",
        "inspect",
        network,
        "--format",
        "{{range .Containers}}{{.Name}} {{end}}",
    ])
    .map(|out| parse_network_members(&out))
    .unwrap_or_default()
}

fn parse_network_members(out: &str) -> Vec<String> {
    out.split_whitespace().map(str::to_string).collect()
}

/// " (attached: a, b)" for an error message; nothing when none are known.
fn attached_note(members: &[String]) -> String {
    if members.is_empty() {
        String::new()
    } else {
        format!(" (attached: {})", members.join(", "))
    }
}

fn network_exists() -> Result<bool> {
    let out = docker(&[
        "network",
        "ls",
        "-q",
        "--filter",
        &format!("name=^{}$", NETWORK),
    ])?;
    Ok(!out.is_empty())
}

/// Creates the shared network unless it exists; it outlives a failed `up` so
/// it is never contested, and `down` removes it.
fn ensure_network() -> Result<()> {
    if !network_exists()? {
        docker(&["network", "create", NETWORK]).context("Failed to create the local network")?;
    }
    Ok(())
}

pub fn status() -> Result<()> {
    let states = container_states()?;
    for name in [FLOCI_CONTAINER, API_CONTAINER, IMAGE_PROXY_CONTAINER] {
        let state = states.get(name).map_or("not created", String::as_str);
        println!("{:<24} {}", name, state);
    }
    Ok(())
}

/// Polls `url` until it answers (successfully, if `require_success`), failing
/// early if `container` stops.
async fn wait_for(url: &str, container: &str, require_success: bool) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()?;
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if let Ok(resp) = client.get(url).send().await {
            if !require_success || resp.status().is_success() {
                return Ok(());
            }
        }
        let running = docker(&[
            "container",
            "inspect",
            "-f",
            "{{.State.Running}}",
            container,
        ])?;
        if running != "true" {
            bail!("Container {} exited during startup", container);
        }
        if Instant::now() > deadline {
            bail!("Timed out waiting for {}", url);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// The stored endpoint loses to these variables (see http_client's
/// `is_http_mode_enabled` and `get_api_endpoint`), so say so.
fn warn_about_overriding_env(endpoint: &str) {
    if let Ok(other) = std::env::var("INFRAWEAVE_API_ENDPOINT") {
        if other.trim_end_matches('/') != endpoint {
            eprintln!(
                "{}",
                format!(
                    "Warning: INFRAWEAVE_API_ENDPOINT={} overrides the local API; unset it to use {}.",
                    other, endpoint
                )
                .yellow()
            );
        }
    } else if env_utils::runtime_env::has_local_provider_endpoints() {
        eprintln!(
            "{}",
            "Warning: a local database endpoint variable is set (DYNAMODB_ENDPOINT, \
             AWS_ENDPOINT_URL_DYNAMODB, AWS_ENDPOINT_URL_S3, MINIO_ENDPOINT, \
             AZURE_STORAGE_CONNECTION_STRING, AZURITE_CONNECTION_STRING or COSMOS_DB_ENDPOINT), \
             so the CLI will bypass the local API. Unset it to use the local API."
                .yellow()
        );
    }
}

/// State ("running", "exited", ...) of each of this setup's containers that
/// exists. Docker errors propagate, so an empty map means none exist.
fn container_states() -> Result<HashMap<String, String>> {
    // The name filter matches substrings; keep exact matches only.
    let out = docker(&[
        "ps",
        "-a",
        "--filter",
        "name=infraweave-local-",
        "--format",
        "{{.Names}}\t{{.State}}",
    ])?;
    Ok(out
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(name, _)| [FLOCI_CONTAINER, API_CONTAINER, IMAGE_PROXY_CONTAINER].contains(name))
        .map(|(name, state)| (name.to_string(), state.to_string()))
        .collect())
}

/// Pulls `image` unless the Docker daemon already has it, with your Docker
/// login. floci starts runner tasks through the Docker socket and pulls
/// without credentials, so a private runner image would fail every run with
/// "unauthorized"; pulled here, floci finds it locally instead. A private
/// --floci-image needs the same login.
fn ensure_image(image: &str) -> Result<()> {
    if docker(&["image", "inspect", "--format", "{{.Id}}", image]).is_ok() {
        return Ok(());
    }
    println!("Pulling {}...", image);
    docker(&["pull", "--quiet", image]).with_context(|| {
        format!(
            "Failed to pull {}; run `docker login` for its registry, or pass an image \
             Docker already has with --runner-image",
            image
        )
    })?;
    Ok(())
}

/// `docker run -d --name <name> <args>`, recording `name` in `created` if
/// this call may have created the container.
fn run_container(name: &'static str, args: &[&str], created: &mut Vec<&'static str>) -> Result<()> {
    let mut full = vec!["run", "-d", "--name", name];
    full.extend_from_slice(args);
    let result = docker(&full);
    // A failed run can still leave a created container behind (when the port
    // is taken, say). A name conflict means the container belongs to someone else.
    let name_conflict = matches!(&result, Err(e) if e.to_string().contains("is already in use"));
    if !name_conflict {
        created.push(name);
    }
    result.map(|_| ())
}

/// Removes `created` in reverse creation order (API before floci, whose
/// network namespace it shares), ignoring errors: used on failed startup.
fn remove_best_effort(created: &[&str]) {
    for name in created.iter().rev() {
        let _ = docker(&["rm", "-f", name]);
    }
}

fn docker(args: &[&str]) -> Result<String> {
    let output = Command::new("docker")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("Failed to run `docker`; is it installed and on PATH?")?;
    if !output.status.success() {
        bail!(
            "`docker {}` failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    #[test]
    fn runner_image_has_fasttime_only_when_sped_up() {
        let plain = default_runner_image(false);
        assert!(plain.starts_with("ghcr.io/infraweave-io/infraweave/runner:"));
        assert!(!plain.contains("fasttime"));
        assert_eq!(default_runner_image(true), format!("{plain}-fasttime"));
    }

    #[test]
    fn speedup_comes_from_the_flag_then_the_environment() {
        let speedup = |flag: &[&str], env| resolve_speedup(&strings(flag), env).unwrap();
        let expected = |pairs: &[(&str, u32)]| -> BTreeMap<String, u32> {
            pairs
                .iter()
                .map(|(name, n)| (name.to_string(), *n))
                .collect()
        };
        assert_eq!(
            speedup(&["aws=30"], Some("aws=10")),
            expected(&[("aws", 30)])
        );
        assert_eq!(
            speedup(&[], Some(" aws=10, auth0 = 5 ,")),
            expected(&[("auth0", 5), ("aws", 10)])
        );
        let repeated = speedup(&["aws=10", "google-beta=3", "aws=20"], None);
        assert_eq!(repeated, expected(&[("aws", 20), ("google-beta", 3)]));
        for none in [(&[][..], None), (&[][..], Some("")), (&["aws=1"][..], None)] {
            assert!(speedup(none.0, none.1).is_empty());
        }
        for invalid in [
            "aws",
            "aws=0",
            "aws=101",
            "aws=fast",
            "=10",
            "AWS=10",
            "terraform_provider=2",
        ] {
            assert!(
                resolve_speedup(&strings(&[invalid]), None).is_err(),
                "{invalid}"
            );
            assert!(resolve_speedup(&[], Some(invalid)).is_err(), "{invalid}");
        }
    }

    #[test]
    fn network_members_are_the_names_in_the_inspect_output() {
        assert_eq!(
            parse_network_members("floci-aws-eks-us-west-2.pipeline-eks-1 floci-aws-ec2-i-0abc \n"),
            strings(&[
                "floci-aws-eks-us-west-2.pipeline-eks-1",
                "floci-aws-ec2-i-0abc"
            ])
        );
        assert!(parse_network_members("").is_empty());
        assert!(parse_network_members("  \n").is_empty());
    }

    #[test]
    fn the_attached_note_names_the_containers_or_is_empty() {
        assert_eq!(attached_note(&[]), "");
        assert_eq!(attached_note(&strings(&["a", "b"])), " (attached: a, b)");
    }

    #[test]
    fn floci_env_keeps_the_value_after_the_first_equals_sign() {
        let parsed = parse_floci_env(&strings(&[
            "FLOCI_SERVICES_EKS_WORKER_NODES=k3s-agent",
            "FLOCI_X=a=b",
            "FLOCI_EMPTY=",
        ]))
        .unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed["FLOCI_SERVICES_EKS_WORKER_NODES"], "k3s-agent");
        assert_eq!(parsed["FLOCI_X"], "a=b");
        assert_eq!(parsed["FLOCI_EMPTY"], "");
    }

    #[test]
    fn floci_env_rejects_a_value_without_a_name() {
        for bad in ["FLOCI_X", "=value", "FLOCI X=1", ""] {
            assert!(parse_floci_env(&strings(&[bad])).is_err(), "{bad:?}");
        }
    }

    fn env_value<'a>(env: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
        env.get(name).map(String::as_str)
    }

    #[test]
    fn floci_env_without_overrides_is_the_defaults() {
        let (env, warnings) = resolve_floci_env(&BTreeMap::new());
        assert_eq!(env.len(), FLOCI_DEFAULT_ENV.len());
        assert!(warnings.is_empty());
        assert_eq!(env_value(&env, "FLOCI_TLS_ENABLED"), Some("true"));
    }

    #[test]
    fn floci_env_adds_a_new_name_without_a_warning() {
        let overrides =
            parse_floci_env(&strings(&["FLOCI_SERVICES_EKS_WORKER_NODES=k3s-agent"])).unwrap();
        let (env, warnings) = resolve_floci_env(&overrides);
        assert_eq!(
            env_value(&env, "FLOCI_SERVICES_EKS_WORKER_NODES"),
            Some("k3s-agent")
        );
        assert!(warnings.is_empty());
    }

    #[test]
    fn floci_env_overrides_a_default_and_warns() {
        let overrides = parse_floci_env(&strings(&["FLOCI_STORAGE_MODE=hybrid"])).unwrap();
        let (env, warnings) = resolve_floci_env(&overrides);
        assert_eq!(env.len(), FLOCI_DEFAULT_ENV.len());
        assert_eq!(env_value(&env, "FLOCI_STORAGE_MODE"), Some("hybrid"));
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("FLOCI_STORAGE_MODE (memory -> hybrid)"));
    }

    #[test]
    fn floci_env_accepts_any_floci_name_and_nothing_else() {
        assert!(parse_floci_env(&strings(&["FLOCI_SERVICES_SOMETHING_NEW_ENABLED=true"])).is_ok());
        for bad in ["JAVA_TOOL_OPTIONS=-Xmx1g", "floci_x=1", "XFLOCI_X=1"] {
            assert!(parse_floci_env(&strings(&[bad])).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn floci_env_rejects_a_name_given_twice() {
        assert!(parse_floci_env(&strings(&["FLOCI_X=1", "FLOCI_X=2"])).is_err());
    }

    #[test]
    fn pull_through_parses_prefix_and_registry() {
        let rules = parse_pull_through(&strings(&[
            "ghcr=ghcr.io",
            " docker-hub/ = https://registry-1.docker.io/",
        ]))
        .unwrap();
        assert_eq!(
            rules,
            vec![
                ("ghcr".to_string(), "ghcr.io".to_string()),
                ("docker-hub".to_string(), "registry-1.docker.io".to_string()),
            ]
        );
    }

    #[test]
    fn pull_through_rejects_malformed_rules() {
        for bad in [
            "ghcr",
            "=ghcr.io",
            "ghcr=",
            "ghcr=ghcr.io/org",
            "GHCR=ghcr.io",
            "a b=ghcr.io",
            "a;b=ghcr.io",
        ] {
            assert!(parse_pull_through(&strings(&[bad])).is_err(), "{bad:?}");
        }
        assert!(parse_pull_through(&strings(&["ghcr=ghcr.io", "ghcr=quay.io"])).is_err());
    }

    #[test]
    fn ghcr_login_becomes_a_bearer_token_of_the_secret() {
        use base64::Engine as _;
        let basic = base64::engine::general_purpose::STANDARD.encode("someone:s3cret");
        let (scheme, credential) = registry_authorization("ghcr.io", &basic);
        assert_eq!(scheme, "Bearer");
        assert_eq!(
            credential,
            base64::engine::general_purpose::STANDARD.encode("s3cret")
        );
        // An explicit port is the same registry.
        assert_eq!(registry_authorization("ghcr.io:443", &basic).0, "Bearer");
        // Another registry keeps the Docker login as it is.
        assert_eq!(
            registry_authorization("quay.io", &basic),
            ("Basic", basic.clone())
        );
    }

    #[test]
    fn pull_through_locations_forward_the_prefix_to_the_upstream() {
        let rules = parse_pull_through(&strings(&[
            "ghcr=ghcr.io",
            "docker.hub=registry-1.docker.io",
        ]))
        .unwrap();
        let config = pull_through_locations(&rules, |registry| {
            (registry == "ghcr.io").then(|| "dXNlcjpzZWNyZXQ=".to_string())
        });
        assert!(config.contains("location ~ ^/v2/ghcr/(?<pt_path>.+)$"));
        assert!(config.contains("proxy_pass https://ghcr.io/v2/$pt_path$is_args$args;"));
        assert!(config.contains("proxy_set_header Host registry-1.docker.io;"));
        // The prefix is a regex: its dot is escaped.
        assert!(config.contains("location ~ ^/v2/docker\\.hub/"));
        // Only the upstream with a login gets an Authorization header set.
        assert_eq!(
            config
                .matches("proxy_set_header Authorization \"Bearer")
                .count(),
            1
        );
        assert!(config.contains("location @pull_through_redirect"));
    }

    #[test]
    fn no_pull_through_rules_add_nothing() {
        assert_eq!(pull_through_locations(&[], |_| None), "");
    }

    #[test]
    fn pull_through_rejects_a_registry_that_is_not_a_host() {
        for bad in [
            "a=x;y",
            "a=x y",
            "a=x\"y",
            "a=x{y}",
            "a=$host",
            "a=GHCR.io",
            "a=ghcr.io:",
            "a=ghcr.io:80a",
            "a=ghcr.io:0",
            "a=ghcr.io:65536",
            "a=@x",
        ] {
            assert!(parse_pull_through(&strings(&[bad])).is_err(), "{bad:?}");
        }
        assert!(parse_pull_through(&strings(&["a=localhost:5000"])).is_ok());
        assert!(parse_pull_through(&strings(&["a=ghcr.io:65535"])).is_ok());
        assert!(parse_pull_through(&strings(&["a=ghcr.io:0000"])).is_err());
    }

    #[test]
    fn pull_through_puts_the_longest_prefix_first() {
        let rules = parse_pull_through(&strings(&["a=one.io", "a/b=two.io"])).unwrap();
        let config = pull_through_locations(&rules, |_| None);
        assert!(config.find("^/v2/a/b/").unwrap() < config.find("^/v2/a/(").unwrap());
    }

    #[test]
    fn a_pull_through_location_only_reads() {
        let rules = parse_pull_through(&strings(&["ghcr=ghcr.io"])).unwrap();
        for login in [None, Some("dXNlcjpzZWNyZXQ=".to_string())] {
            let config = pull_through_locations(&rules, |_| login.clone());
            assert!(config.contains("limit_except GET { deny all; }"));
        }
    }

    #[test]
    fn every_pull_through_location_only_reads() {
        let rules = parse_pull_through(&strings(&["ghcr=ghcr.io", "quay=quay.io"])).unwrap();
        let config = pull_through_locations(&rules, |_| None);
        assert_eq!(config.matches("location ~ ^/v2/").count(), 2);
        assert_eq!(config.matches("limit_except GET { deny all; }").count(), 2);
    }

    #[test]
    fn without_a_login_only_a_bearer_token_of_the_client_goes_upstream() {
        let rules = parse_pull_through(&strings(&["ghcr=ghcr.io"])).unwrap();
        let config = pull_through_locations(&rules, |_| None);
        assert!(config.contains("proxy_set_header Authorization $pt_auth;"));
        let map = pull_through_map(&rules);
        // the scheme is case-insensitive
        assert!(map.contains("\"~*^Bearer \" $http_authorization;"));
        assert!(map.contains("default \"\";"));
        assert_eq!(pull_through_map(&[]), "");
    }
}
