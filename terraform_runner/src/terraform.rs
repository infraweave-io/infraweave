use env_common::logic::insert_infra_change_record;
use env_common::DeploymentStatusHandler;
use env_common::{interface::GenericCloudHandler, logic::upload_file_to_change_records};
use env_defs::{
    is_allowed_flag, sanitize_resource_changes_from_plan, validate_flags, ApiInfraPayload,
    CloudProvider, DeploymentStatus, InfraChangeRecord, TfLockProvider,
};
use env_utils::{get_epoch, get_extra_environment_variables, get_provider_url_key, get_timestamp};
use futures::stream::{self, StreamExt};
use log::info;
use std::{
    env,
    path::{Path, PathBuf},
};
use tokio::fs;

use serde_json::Value;

use anyhow::{anyhow, Context, Result};

use crate::{post_webhook, run_generic_command, CommandResult};

#[allow(clippy::too_many_arguments)]
#[tracing::instrument(skip_all, fields(
    command = %command,
    args = tracing::field::Empty,
    tf_vars = tracing::field::Empty,
    ok = tracing::field::Empty,
    stdout_bytes = tracing::field::Empty,
    stderr_bytes = tracing::field::Empty,
    error = tracing::field::Empty,
))]
pub async fn run_terraform_command(
    command: &str,
    auto_approve_flag: bool,
    no_input_flag: bool,
    json_flag: bool,
    plan_out: bool,
    plan_in: bool,
    init: bool,
    deployment_id: &str,
    environment: &str,
    max_output_lines: usize,
    extra_environment_variables: Option<&std::collections::HashMap<String, String>>,
    additional_args: &[String],
) -> Result<CommandResult, anyhow::Error> {
    let mut exec = tofu_command();
    exec.arg(command)
        .arg("-no-color")
        .current_dir(Path::new("./"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped()); // Capture stdout
    set_cli_config_file(&mut exec);

    if let Some(env_vars) = extra_environment_variables {
        for (key, value) in env_vars {
            exec.env(format!("TF_VAR_{}", key), value);
        }
    }

    if no_input_flag {
        exec.arg("-input=false");
    }

    if auto_approve_flag {
        exec.arg("-auto-approve");
    }

    if json_flag {
        exec.arg("-json");
    }

    if plan_out {
        exec.arg("-out=planfile");
    }

    // Validate and apply additional args (e.g. -destroy, -refresh-only,
    // -lock=false, -refresh=false, -target=..., -parallelism=N)
    if let Err(e) = validate_flags(additional_args) {
        return Err(anyhow!("{}", e));
    }
    for arg in additional_args {
        exec.arg(arg);
    }

    // planfile must be last (positional argument)
    if plan_in {
        exec.arg("planfile");
    }

    // Log the full command with all flags, and the program actually run
    // (`fasttime tofu ...` when the provider's waits are sped up).
    let std_exec = exec.as_std();
    let args: Vec<String> = std_exec
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    info!(
        "Running: {} {}",
        std_exec.get_program().to_string_lossy(),
        args.join(" ")
    );

    if init {
        GenericCloudHandler::default()
            .await
            .set_backend(&mut exec, deployment_id, environment)
            .await;
    }

    // Record the command line only once every argument is in place, including
    // the backend config — which carries credentials inline, so the values are
    // masked. Deployment variables are passed as TF_VAR_* environment
    // variables and can hold anything, so only their names are recorded.
    let span = tracing::Span::current();
    span.record(
        "args",
        tracing::field::display(env_utils::redact::sanitize_cli_args(
            exec.as_std()
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned()),
        )),
    );
    if let Some(env_vars) = extra_environment_variables {
        let mut names: Vec<&str> = env_vars.keys().map(String::as_str).collect();
        names.sort_unstable();
        span.record("tf_vars", tracing::field::display(names.join(",")));
    }

    // Don't print output for graph, show, or state commands to avoid cluttering
    let print_output = !["graph", "show", "state", "output"].contains(&command);
    let result = run_generic_command(&mut exec, max_output_lines, print_output).await;

    // Without this a failed command is just a span with no reason attached.
    match &result {
        Ok(output) => {
            span.record("ok", true);
            span.record("stdout_bytes", output.stdout.len() as u64);
            span.record("stderr_bytes", output.stderr.len() as u64);
        }
        Err(e) => {
            span.record("ok", false);
            // Bounded: this is terraform's own output, which has no size limit
            // and would otherwise be able to fail the export it travels in.
            span.record(
                "error",
                env_utils::redact::truncate_for_span(&e.to_string()).as_str(),
            );
        }
    }

    result
}

/// Records a failed tofu command on the deployment and returns the error to propagate.
async fn report_tofu_failure(
    cmd: &str,
    status: DeploymentStatus,
    error: anyhow::Error,
    handler: &GenericCloudHandler,
    status_handler: &mut DeploymentStatusHandler<'_>,
) -> anyhow::Error {
    log::info!("Error running \"tofu {}\" command: {:?}", cmd, error);
    status_handler.set_status(status);
    status_handler.set_event_duration();
    status_handler.set_error_text(error.to_string());
    status_handler.send_event(handler).await;
    if let Err(send_error) = status_handler.send_deployment(handler).await {
        return send_error;
    }
    status_handler.set_error_text("".to_string());
    anyhow!("Error running tofu {}: {}", cmd, error)
}

/// How often `tofu init` runs when a provider fails to install.
const INIT_ATTEMPTS: u32 = 3;

#[tracing::instrument(skip_all, fields(cmd = %payload.command, module = %payload.module, version = %payload.module_version))]
pub async fn terraform_init(
    payload: &ApiInfraPayload,
    handler: &GenericCloudHandler,
    status_handler: &mut DeploymentStatusHandler<'_>,
) -> Result<(), anyhow::Error> {
    let deployment_id = &payload.deployment_id;
    let environment = &payload.environment;

    let cmd = "init";
    // A provider download that breaks off ("unexpected EOF") fails the whole
    // init; tofu doesn't retry it, and init is safe to run again.
    let mut attempt = 1;
    let result = loop {
        let result = run_terraform_command(
            cmd,
            false,
            false,
            false,
            false,
            false,
            true,
            deployment_id,
            environment,
            50,
            None,
            &[],
        )
        .await;
        match &result {
            Err(e)
                if attempt < INIT_ATTEMPTS
                    && e.to_string().contains("Failed to install provider") =>
            {
                log::warn!(
                    "tofu init failed to install a provider (attempt {}/{}), retrying: {}",
                    attempt,
                    INIT_ATTEMPTS,
                    e
                );
                tokio::time::sleep(std::time::Duration::from_secs(5 * attempt as u64)).await;
                attempt += 1;
            }
            _ => break result,
        }
    };
    match result {
        Ok(_) => {
            log::info!("Tofu init successful");
            Ok(())
        }
        Err(e) => {
            log::info!("Error running \"tofu {}\" command: {:?}", cmd, e);
            let error_text = e.to_string();
            let status = DeploymentStatus::FailedInit;
            status_handler.set_status(status);
            status_handler.set_event_duration();
            status_handler.set_error_text(error_text);
            status_handler.send_event(handler).await;
            status_handler.send_deployment(handler).await?;
            Err(anyhow!("Error running tofu init: {}", e))
        }
    }
}

#[tracing::instrument(skip_all, fields(cmd = %payload.command, module = %payload.module, version = %payload.module_version))]
pub async fn terraform_validate(
    payload: &ApiInfraPayload,
    handler: &GenericCloudHandler,
    status_handler: &mut DeploymentStatusHandler<'_>,
) -> Result<(), anyhow::Error> {
    let deployment_id = &payload.deployment_id;
    let environment = &payload.environment;

    let cmd = "validate";
    match run_terraform_command(
        cmd,
        false,
        false,
        false,
        false,
        false,
        false,
        deployment_id,
        environment,
        50,
        None,
        &[],
    )
    .await
    {
        Ok(_) => {
            log::info!("Tofu {} successful", cmd);
            Ok(())
        }
        Err(e) => Err(report_tofu_failure(
            cmd,
            DeploymentStatus::FailedValidate,
            e,
            handler,
            status_handler,
        )
        .await),
    }
}

#[tracing::instrument(skip_all, fields(cmd = "graph", module = %payload.module, version = %payload.module_version))]
pub async fn terraform_graph(
    payload: &ApiInfraPayload,
    job_id: &str,
    handler: &GenericCloudHandler,
    status_handler: &mut DeploymentStatusHandler<'_>,
) -> Result<(), anyhow::Error> {
    let deployment_id = &payload.deployment_id;
    let environment = &payload.environment;

    let cmd = "graph";
    match run_terraform_command(
        cmd,
        false,
        false,
        false,
        false,
        false,
        false,
        deployment_id,
        environment,
        usize::MAX,
        None,
        &[],
    )
    .await
    {
        Ok(command_result) => {
            log::info!("Tofu graph successful");

            let graph_dot = "./graph.dot";
            let graph_dot_file_path = Path::new(graph_dot);
            let graph_json = &command_result.stdout;
            // Write the stdout content to the file without parsing to be uploaded later
            fs::write(graph_dot_file_path, graph_json)
                .await
                .expect("Unable to write to file");

            let graph_raw_json_key = format!(
                "{}{}/{}/{}_graph.dot",
                handler.get_storage_basepath(),
                environment,
                deployment_id,
                job_id
            );

            match upload_file_to_change_records(handler, &graph_raw_json_key, graph_json).await {
                Ok(_) => {
                    log::info!("Successfully uploaded graph output file");
                }
                Err(e) => {
                    log::error!("Failed to upload graph output file: {}", e);
                }
            }

            Ok(())
        }
        Err(e) => Err(report_tofu_failure(
            cmd,
            DeploymentStatus::FailedGraph,
            e,
            handler,
            status_handler,
        )
        .await),
    }
}

#[tracing::instrument(skip_all, fields(cmd = %payload.command, module = %payload.module, version = %payload.module_version))]
pub async fn terraform_plan(
    payload: &ApiInfraPayload,
    handler: &GenericCloudHandler,
    status_handler: &mut DeploymentStatusHandler<'_>,
) -> Result<String, anyhow::Error> {
    let deployment_id = &payload.deployment_id;
    let environment = &payload.environment;

    let command = &payload.command;

    // Build full flags list: start with payload flags, add contextual flags.
    // Plan is read-only and doesn't need to hold the state lock.
    let mut all_flags = payload.flags.clone();
    if command == "plan" && !all_flags.contains(&"-lock=false".to_string()) {
        all_flags.push("-lock=false".to_string());
    }
    if command == "destroy" && !all_flags.contains(&"-destroy".to_string()) {
        all_flags.push("-destroy".to_string());
    }
    let additional_args = filter_plan_flags(&all_flags);

    match run_terraform_command(
        "plan",
        false,
        true,
        false,
        true,
        false,
        false,
        deployment_id,
        environment,
        500,
        Some(&get_extra_environment_variables(payload)),
        &additional_args,
    )
    .await
    {
        Ok(command_result) => {
            log::info!("Tofu plan successful");
            Ok(command_result.stdout)
        }
        Err(e) => Err(report_tofu_failure(
            "plan",
            DeploymentStatus::FailedPlan,
            e,
            handler,
            status_handler,
        )
        .await),
    }
}

#[tracing::instrument(skip_all, fields(cmd = %payload.command, infraweave.job_id = %job_id, module = %module.module, version = %module.version))]
pub async fn terraform_show(
    payload: &ApiInfraPayload,
    job_id: &str,
    module: &env_defs::ModuleResp,
    plan_std_output: &str,
    handler: &GenericCloudHandler,
    status_handler: &mut DeploymentStatusHandler<'_>,
    use_planfile: bool,
) -> Result<(), anyhow::Error> {
    let deployment_id = &payload.deployment_id;
    let environment = &payload.environment;
    let project_id = &payload.project_id;
    let region = &payload.region;

    let refresh_only = payload.flags.iter().any(|e| e == "-refresh-only");

    let cmd = "show";
    match run_terraform_command(
        cmd,
        false,
        false,
        true,
        false,
        use_planfile,
        false,
        deployment_id,
        environment,
        5000,
        None,
        &[],
    )
    .await
    {
        Ok(command_result) => {
            log::info!("Tofu {} successful", cmd);

            let (output_filename, upload_suffix) = if use_planfile {
                ("tf_plan.json", "plan_output.json")
            } else {
                ("tf_state.json", "state_output.json")
            };

            let tf_output_file_path = Path::new(output_filename);

            let output_json = &command_result.stdout;

            // Write the stdout content to the file without parsing to be used for OPA policy checks
            fs::write(tf_output_file_path, output_json)
                .await
                .expect("Unable to write to file");

            let content: Value = serde_json::from_str(output_json).unwrap();

            let output_json_key = format!(
                "{}{}/{}/{}_{}",
                handler.get_storage_basepath(),
                environment,
                deployment_id,
                job_id,
                upload_suffix
            );

            match upload_file_to_change_records(handler, &output_json_key, output_json).await {
                Ok(_) => {
                    log::info!(
                        "Successfully uploaded \"tofu {cmd}\" output file ({})",
                        output_filename
                    );
                }
                Err(e) => {
                    log::error!("Failed to upload \"tofu {cmd}\" output file: {}", e);
                }
            }

            if status_handler.is_drift_check() {
                let drift_has_occurred = !content
                    .get("resource_drift")
                    .unwrap_or(&serde_json::from_str("[]").unwrap())
                    .as_array()
                    .unwrap()
                    .is_empty();
                status_handler.set_drift_has_occurred(drift_has_occurred);

                if drift_has_occurred {
                    for webhook in &payload.drift_detection.webhooks {
                        match &webhook.url {
                            Some(url) => {
                                match post_webhook(
                                    url,
                                    &format!(
                                        "Drift has occurred for {} in {}",
                                        deployment_id, environment
                                    ),
                                )
                                .await
                                {
                                    Ok(_) => {
                                        log::info!("Webhook {:?} sent successfully", webhook);
                                    }
                                    Err(e) => {
                                        log::info!(
                                            "Error sending webhook: {:?} with url: {:?}",
                                            e,
                                            webhook
                                        );
                                        // Don't fail the deployment if the webhook fails
                                    }
                                }
                            }
                            None => {
                                log::warn!("Webhook URL not provided");
                            }
                        }
                    }
                }
            }

            // Create InfraChangeRecord for the plan phase (use_planfile=true covers both standalone
            // plan commands and the plan phase of apply/destroy). For apply/destroy, an additional
            // MUTATE record is created after the operation in record_apply_destroy_changes.
            if use_planfile {
                let resource_changes = sanitize_resource_changes_from_plan(&content, refresh_only);

                let infra_change_record = InfraChangeRecord {
                    deployment_id: deployment_id.to_string(),
                    project_id: project_id.clone(),
                    region: region.to_string(),
                    job_id: job_id.to_string(),
                    module: module.module.clone(),
                    module_version: module.version.clone(),
                    epoch: get_epoch(),
                    timestamp: get_timestamp(),
                    plan_std_output: plan_std_output.to_string(),
                    plan_raw_json_key: output_json_key.clone(),
                    environment: environment.clone(),
                    change_type: "plan".to_string(),
                    resource_changes,
                    variables: status_handler.get_variables(),
                };
                match insert_infra_change_record(handler, infra_change_record).await {
                    Ok(_) => {
                        log::info!("Infra change record for plan inserted");
                    }
                    Err(e) => {
                        log::info!("Error inserting infra change record: {:?}", e);
                    }
                }
            }

            Ok(())
        }
        Err(e) => Err(report_tofu_failure(
            cmd,
            DeploymentStatus::FailedShowPlan,
            e,
            handler,
            status_handler,
        )
        .await),
    }
}

#[tracing::instrument(skip_all, fields(cmd = %payload.command, infraweave.job_id = %job_id, module = %module.module, version = %module.version))]
pub async fn record_apply_destroy_changes(
    payload: &ApiInfraPayload,
    job_id: &str,
    module: &env_defs::ModuleResp,
    apply_output: &str,
    handler: &GenericCloudHandler,
    status_handler: &DeploymentStatusHandler<'_>,
) -> Result<(), anyhow::Error> {
    // Extract resource changes from the plan JSON (what was approved before execution)
    let (resource_changes, raw_plan_json) = match tokio::fs::read_to_string("./tf_plan.json").await
    {
        Ok(plan_content) => match serde_json::from_str::<Value>(&plan_content) {
            Ok(content) => {
                let sanitized = sanitize_resource_changes_from_plan(&content, false);
                (sanitized, plan_content)
            }
            Err(_) => {
                log::warn!("Could not parse tf_plan.json, storing empty resource_changes");
                (Vec::new(), String::new())
            }
        },
        Err(_) => {
            log::warn!("Could not read tf_plan.json, storing empty resource_changes");
            (Vec::new(), String::new())
        }
    };

    let mutate_raw_json_key = format!(
        "{}{}/{}/{}_mutate_output.json",
        handler.get_storage_basepath(),
        payload.environment,
        payload.deployment_id,
        job_id,
    );

    match upload_file_to_change_records(handler, &mutate_raw_json_key, &raw_plan_json).await {
        Ok(_) => {
            log::info!("Successfully uploaded apply/destroy output file");
        }
        Err(e) => {
            log::error!("Failed to upload apply/destroy output file: {}", e);
        }
    }

    let infra_change_record = InfraChangeRecord {
        deployment_id: payload.deployment_id.clone(),
        project_id: payload.project_id.clone(),
        region: payload.region.clone(),
        job_id: job_id.to_string(),
        module: module.module.clone(),
        module_version: module.version.clone(),
        epoch: get_epoch(),
        timestamp: get_timestamp(),
        plan_std_output: apply_output.to_string(),
        plan_raw_json_key: mutate_raw_json_key,
        environment: payload.environment.clone(),
        change_type: payload.command.to_string(),
        resource_changes,
        variables: status_handler.get_variables(),
    };

    let _record_id = insert_infra_change_record(handler, infra_change_record)
        .await
        .context("Failed to insert infra change record after apply/destroy")?;

    Ok(())
}

#[tracing::instrument(skip_all, fields(cmd = %payload.command, module = %payload.module, version = %payload.module_version))]
pub async fn terraform_apply_destroy<'a>(
    payload: &'a ApiInfraPayload,
    handler: &GenericCloudHandler,
    status_handler: &mut DeploymentStatusHandler<'a>,
) -> Result<String, anyhow::Error> {
    let cmd = &payload.command;
    let deployment_id = &payload.deployment_id;
    let environment = &payload.environment;

    status_handler.set_command(cmd);

    // When applying a saved planfile, only -parallelism is valid.
    // Flags like -target, -destroy, -refresh-only are baked into the planfile.
    let additional_args = filter_apply_flags(&payload.flags);

    // Always use "apply" when applying a planfile, even for destroy.
    // The -destroy flag is already encoded in the saved plan.
    match run_terraform_command(
        "apply",
        false,
        true,
        false,
        false,
        true,
        false,
        deployment_id,
        environment,
        50,
        Some(&get_extra_environment_variables(payload)),
        &additional_args,
    )
    .await
    {
        Ok(command_result) => {
            log::info!("Tofu {} successful", cmd);

            if cmd == "destroy" {
                status_handler.set_deleted(true);
            }

            Ok(command_result.stdout)
        }
        Err(e) => {
            Err(report_tofu_failure(cmd, DeploymentStatus::Error, e, handler, status_handler).await)
        }
    }
}

fn sanitize_terraform_output(mut output: Value) -> Value {
    if let Some(map) = output.as_object_mut() {
        for (_, v) in map.iter_mut() {
            if let Some(val_map) = v.as_object_mut() {
                if let Some(sensitive) = val_map.get("sensitive") {
                    if sensitive.as_bool().unwrap_or(false) {
                        val_map.insert(
                            "value".to_string(),
                            Value::String("(output sanitized)".to_string()),
                        );
                    }
                }
            }
        }
    }
    output
}

#[tracing::instrument(skip_all, fields(cmd = %payload.command, module = %payload.module, version = %payload.module_version))]
pub async fn terraform_output(
    payload: &ApiInfraPayload,
    handler: &GenericCloudHandler,
    status_handler: &mut DeploymentStatusHandler<'_>,
) -> Result<(), anyhow::Error> {
    let deployment_id = &payload.deployment_id;
    let environment = &payload.environment;
    let cmd = "output";

    match run_terraform_command(
        cmd,
        false,
        false,
        true,
        false,
        false,
        false,
        deployment_id,
        environment,
        10000,
        None,
        &[],
    )
    .await
    {
        Ok(command_result) => {
            log::info!("Tofu {} successful", cmd);

            let output = match serde_json::from_str(command_result.stdout.as_str()) {
                Ok(json) => sanitize_terraform_output(json),
                Err(e) => {
                    return Err(anyhow!(
                        "Could not parse the tofu output json from stdout: {:?}\nString was:'{}'",
                        e,
                        command_result.stdout.as_str()
                    ));
                }
            };

            status_handler.set_status(DeploymentStatus::Successful);
            status_handler.set_output(output);
            status_handler.send_deployment(handler).await?;
        }
        Err(e) => {
            log::info!("Error: {:?}", e);

            let error_text = e.to_string();
            let status = DeploymentStatus::FailedOutput;
            status_handler.set_status(status);
            status_handler.set_event_duration();
            status_handler.set_last_event_epoch(); // Reset the event duration timer for the next event
            status_handler.set_error_text(error_text);
            status_handler.send_event(handler).await;
            status_handler.send_deployment(handler).await?;
            return Err(anyhow!("Error running tofu output: {}", e));
        }
    }

    Ok(())
}

#[tracing::instrument(skip_all)]
pub async fn terraform_state_list() -> Result<Option<Vec<String>>, anyhow::Error> {
    let mut exec = tofu_command();
    exec.arg("state")
        .arg("list")
        .arg("-no-color")
        .current_dir(Path::new("./"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    set_cli_config_file(&mut exec);

    log::info!("Running tofu state list...");

    match run_generic_command(&mut exec, 10000, false).await {
        Ok(command_result) => {
            log::info!("Tofu state list successful");

            let resources: Vec<String> = command_result
                .stdout
                .lines()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            if resources.is_empty() {
                Ok(Some(Vec::with_capacity(0)))
            } else {
                Ok(Some(resources))
            }
        }
        Err(e) => {
            log::info!("Error getting tofu state list: {:?}", e);
            // Don't fail the entire deployment if we can't get the state list
            // Just return None and log the error
            Ok(None)
        }
    }
}

#[tracing::instrument(skip_all)]
async fn download_all_providers(
    handler: &GenericCloudHandler,
    provider_versions: &[TfLockProvider],
    target: &str,
) -> Result<(), anyhow::Error> {
    let categories = ["provider_binary", "shasum", "signature"];

    let total_downloads = provider_versions.len() * categories.len();
    info!(
        "Starting download of {} provider files ({} providers)",
        total_downloads,
        provider_versions.len(),
    );

    let download_timeout = std::time::Duration::from_secs(120);

    let downloads = provider_versions
        .iter()
        .flat_map(|provider| {
            categories.iter().map(move |&category| async move {
                match tokio::time::timeout(
                    download_timeout,
                    download_provider(handler, provider, target, category),
                )
                .await
                {
                    Ok(result) => result,
                    Err(_) => Err(anyhow::anyhow!(
                        "Timed out after {}s downloading provider {} ({})",
                        download_timeout.as_secs(),
                        provider.source,
                        category
                    )),
                }
            })
        })
        .collect::<Vec<_>>();

    let concurrency_limit_env = std::env::var("CONCURRENCY_LIMIT")
        .unwrap_or_else(|_| "".to_string())
        .parse::<usize>()
        .unwrap_or(10);

    let effective_concurrency_limit = if env_utils::runtime_env::has_local_provider_endpoints() {
        log::info!(
            "Local endpoints configured, limiting all download operations to concurrency of 1"
        );
        1
    } else {
        concurrency_limit_env
    };

    let results: Vec<Result<(), anyhow::Error>> = stream::iter(downloads)
        .buffer_unordered(effective_concurrency_limit)
        .collect()
        .await;

    let mut errors = Vec::new();
    for res in &results {
        if let Err(e) = res {
            errors.push(format!("{}", e));
        }
    }
    if !errors.is_empty() {
        return Err(anyhow::anyhow!(
            "Failed to download {} provider file(s):\n{}",
            errors.len(),
            errors.join("\n")
        ));
    }

    info!(
        "All {} provider files downloaded successfully",
        total_downloads
    );
    Ok(())
}

#[tracing::instrument(skip_all, fields(provider = %tf_lock_provider.source, version = %tf_lock_provider.version))]
async fn download_provider(
    handler: &GenericCloudHandler,
    tf_lock_provider: &TfLockProvider,
    target: &str,
    category: &str,
) -> Result<()> {
    let mirror_dir = provider_mirror_dir();
    let (_url, s3_key) = get_provider_url_key(tf_lock_provider, target, category).await?;
    let destination = format!("{mirror_dir}/{s3_key}",);

    info!("Downloading {} ({})...", tf_lock_provider.source, category);

    let dest_path = PathBuf::from(&destination);
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)
            .await
            .with_context(|| format!("Failed to create directory {:?}", parent))?;
    }

    let url = handler
        .generate_presigned_url(&s3_key, "providers")
        .await
        .with_context(|| format!("Failed to generate presigned URL for {}", s3_key))?;

    env_utils::download_zip(&url, &dest_path)
        .await
        .with_context(|| format!("Failed to download ZIP from {}", url))?;

    log::info!("Downloaded provider to {}", destination);
    Ok(())
}

/// Provider mirror used by the CLI configuration: in the runner image, or per
/// process in the temp dir when running against local emulators, so parallel
/// local runs don't share one.
fn provider_mirror_dir() -> String {
    if env_utils::runtime_env::has_local_provider_endpoints() {
        env::temp_dir()
            .join(format!(".provider-mirror-{}", std::process::id()))
            .to_string_lossy()
            .to_string()
    } else {
        "/app/.provider-mirror".to_string()
    }
}

/// CLI configuration written by `set_up_provider_mirror`, placed like `provider_mirror_dir`.
fn cli_config_file() -> PathBuf {
    if env_utils::runtime_env::has_local_provider_endpoints() {
        env::temp_dir().join(format!(".terraformrc-{}", std::process::id()))
    } else {
        PathBuf::from("/app/.terraformrc")
    }
}

/// Removes the per-process mirror and CLI configuration after a local run;
/// the runner image is discarded after each job, so nothing is left there.
pub(crate) async fn cleanup_local_provider_mirror() {
    if env_utils::runtime_env::has_local_provider_endpoints() {
        let _ = fs::remove_dir_all(provider_mirror_dir()).await;
        let _ = fs::remove_file(cli_config_file()).await;
    }
}

/// The command that runs `tofu`. Against a local emulator, with providers to
/// speed up in `INFRAWEAVE_LOCAL_SPEEDUP` (`infraweave local up --speedup aws=10`), that
/// is `fasttime tofu`: the wrapper makes those providers' sleeps, polling and
/// retry backoff shorter, each by its own factor.
fn tofu_command() -> tokio::process::Command {
    let speedup = env::var("INFRAWEAVE_LOCAL_SPEEDUP").ok();
    let (program, args) = tofu_program(speedup.as_deref(), env_utils::runtime_env::has_local_s3());
    let mut exec = tokio::process::Command::new(program);
    exec.args(args);
    exec
}

/// `fasttime tofu` only when there is something to speed up and S3 is a local
/// endpoint. Not `has_local_provider_endpoints()`: that is also true for a
/// DynamoDB endpoint override, which can be real AWS, and the speed-up must
/// never take effect against real AWS (its timeouts shrink by the same factor).
/// fasttime checks the entries, and runs tofu directly when none is above 1.
fn tofu_program(speedup: Option<&str>, local_s3: bool) -> (&'static str, &'static [&'static str]) {
    match speedup.map(str::trim) {
        Some(s) if !s.is_empty() && local_s3 => ("fasttime", &["tofu"]),
        _ => ("tofu", &[]),
    }
}

/// Points terraform at the CLI configuration, if it was written. A missing file
/// makes terraform print a warning on stdout, which breaks `-json` output parsing.
fn set_cli_config_file(exec: &mut tokio::process::Command) {
    let config_file = cli_config_file();
    if config_file.exists() {
        exec.env("TF_CLI_CONFIG_FILE", config_file);
    }
}

/// The provider platform of this runner, e.g. `linux_arm64`: the mirror must
/// hold providers the tofu here can run. Publishing caches `linux_arm64`, the
/// release runner's; others fall back to the registry.
pub fn runner_provider_target() -> String {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        other => other,
    };
    format!("{}_{}", std::env::consts::OS, arch)
}

#[tracing::instrument(skip_all)]
pub async fn set_up_provider_mirror(
    handler: &GenericCloudHandler,
    provider_versions: &[TfLockProvider],
    target: &str,
) -> Result<(), anyhow::Error> {
    let mirror_dir = provider_mirror_dir();
    fs::create_dir_all(&mirror_dir).await?;

    let content = format!(
        r#"
provider_installation {{
    # use the local filesystem mirror by default
    filesystem_mirror {{
        path    = "{}"
        include = ["*/*"]
    }}
    # use fallback for anything missing
    direct {{
        include = ["*/*"]
    }}
}}
"#,
        mirror_dir
    );
    let provider_mirror_file = cli_config_file();
    fs::write(&provider_mirror_file, content)
        .await
        .with_context(|| format!("Failed to write to {}", provider_mirror_file.display()))?;
    log::info!(
        "Provider mirror file created at {}",
        provider_mirror_file.display()
    );

    download_all_providers(handler, provider_versions, target).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tofu_runs_through_fasttime_only_when_sped_up_against_local_s3() {
        let fasttime = ("fasttime", &["tofu"][..]);
        let tofu = ("tofu", &[][..]);
        let aws = Some("aws=10");
        assert_eq!(tofu_program(aws, true), fasttime);
        // Nothing to speed up.
        assert_eq!(tofu_program(None, true), tofu);
        assert_eq!(tofu_program(Some(" "), true), tofu);
        // Never against a non-local S3 endpoint.
        assert_eq!(tofu_program(aws, false), tofu);
    }

    #[test]
    fn provider_target_names_os_and_arch_as_providers_do() {
        let target = runner_provider_target();
        let (os, arch) = target.split_once('_').expect("os_arch");
        assert_eq!(os, std::env::consts::OS);
        assert!(!arch.is_empty());
        assert_ne!(arch, "aarch64");
        assert_ne!(arch, "x86_64");
    }

    #[test]
    fn test_sanitize_terraform_output() {
        let output = json!({
            "resource_name": {
                "sensitive": false,
                "type": "string",
                "value": "some-name-here"
            },
            "secret_password": {
                "sensitive": true,
                "type": "string",
                "value": "this_is_supersecret"
            }
        });

        let sanitized = sanitize_terraform_output(output);

        assert_eq!(sanitized["resource_name"]["value"], "some-name-here");
        assert_eq!(sanitized["secret_password"]["value"], "(output sanitized)");
    }
}

// ── Plan vs Apply flag partitioning ──────────────────────────────────────────
// When using a saved planfile, `terraform apply planfile` only accepts
// `-parallelism=N`.  All other flags (-target, -destroy, -refresh-only, etc.)
// are baked into the planfile during `terraform plan -out=planfile`.

/// Flags accepted by `terraform apply planfile`.
const APPLY_PREFIXES: &[&str] = &["-parallelism="];

fn is_apply_flag(flag: &str) -> bool {
    APPLY_PREFIXES.iter().any(|prefix| flag.starts_with(prefix))
}

/// Return only flags that are valid for `terraform plan`.
/// All allowlisted flags are valid during planning.
pub fn filter_plan_flags(flags: &[String]) -> Vec<String> {
    flags
        .iter()
        .filter(|f| {
            let allowed = is_allowed_flag(f);
            if !allowed {
                eprintln!("Dropping flag not valid for plan: {}", f);
            }
            allowed
        })
        .cloned()
        .collect()
}

/// Return only flags that are valid for `terraform apply planfile`.
/// When applying a saved planfile, only `-parallelism=N` is accepted.
/// Flags like `-target`, `-destroy`, `-refresh-only` are already encoded
/// in the planfile and must NOT be passed again.
pub fn filter_apply_flags(flags: &[String]) -> Vec<String> {
    flags
        .iter()
        .filter(|f| {
            let allowed = is_apply_flag(f);
            if !allowed && is_allowed_flag(f) {
                println!("Flag {} is encoded in planfile, not passing to apply", f);
            } else if !allowed {
                eprintln!("Dropping flag not valid for apply: {}", f);
            }
            allowed
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod flag_partition_tests {
    use super::*;

    #[test]
    fn test_filter_plan_flags_passes_all_allowed() {
        let flags = vec![
            "-destroy".to_string(),
            "-refresh-only".to_string(),
            "-refresh=false".to_string(),
            "-target=aws_s3_bucket.my_bucket".to_string(),
            "-replace=helm_release.istio".to_string(),
            "-parallelism=10".to_string(),
            "-lock=false".to_string(),
        ];
        let plan = filter_plan_flags(&flags);
        assert_eq!(plan.len(), 7, "plan should accept all allowlisted flags");
        assert_eq!(plan, flags);
    }

    #[test]
    fn test_filter_plan_flags_drops_unknown() {
        let flags = vec![
            "-target=module.foo".to_string(),
            "-var=secret=hack".to_string(),
        ];
        let plan = filter_plan_flags(&flags);
        assert_eq!(plan, vec!["-target=module.foo".to_string()]);
    }

    #[test]
    fn test_filter_apply_flags_only_parallelism() {
        let flags = vec![
            "-destroy".to_string(),
            "-refresh-only".to_string(),
            "-refresh=false".to_string(),
            "-target=aws_s3_bucket.my_bucket".to_string(),
            "-replace=helm_release.istio".to_string(),
            "-parallelism=10".to_string(),
            "-lock=false".to_string(),
        ];
        let apply = filter_apply_flags(&flags);
        assert_eq!(
            apply,
            vec!["-parallelism=10".to_string()],
            "apply with planfile should only pass -parallelism"
        );
    }

    #[test]
    fn test_filter_apply_flags_empty_when_no_parallelism() {
        let flags = vec![
            "-destroy".to_string(),
            "-target=module.foo".to_string(),
            "-lock=false".to_string(),
        ];
        let apply = filter_apply_flags(&flags);
        assert!(
            apply.is_empty(),
            "apply with planfile should have no flags when no parallelism is set"
        );
    }

    #[test]
    fn test_plan_apply_partition_is_consistent() {
        let all_flags = vec![
            "-destroy".to_string(),
            "-refresh-only".to_string(),
            "-refresh=false".to_string(),
            "-target=module.vpc".to_string(),
            "-replace=aws_eks_node_group.workers".to_string(),
            "-parallelism=4".to_string(),
            "-lock=false".to_string(),
        ];

        let plan = filter_plan_flags(&all_flags);
        let apply = filter_apply_flags(&all_flags);

        // All original flags should appear in plan
        assert_eq!(plan.len(), all_flags.len());

        // Only parallelism should appear in apply
        assert_eq!(apply.len(), 1);
        assert!(apply[0].starts_with("-parallelism="));

        // Plan-only flags = plan minus apply
        let plan_only: Vec<&String> = plan.iter().filter(|f| !apply.contains(f)).collect();
        assert_eq!(plan_only.len(), 6, "6 flags should be plan-only");
        for f in &plan_only {
            assert!(
                !f.starts_with("-parallelism="),
                "parallelism should not be plan-only"
            );
        }
    }

    #[test]
    fn test_destroy_command_plan_gets_destroy_flag() {
        let mut flags = vec!["-target=module.foo".to_string()];
        if !flags.contains(&"-destroy".to_string()) {
            flags.push("-destroy".to_string());
        }
        let plan = filter_plan_flags(&flags);
        assert!(plan.contains(&"-destroy".to_string()));
        assert!(plan.contains(&"-target=module.foo".to_string()));

        let apply = filter_apply_flags(&flags);
        assert!(!apply.contains(&"-destroy".to_string()));
    }

    #[test]
    fn test_refresh_only_plan_not_in_apply() {
        let flags = vec!["-refresh-only".to_string(), "-lock=false".to_string()];
        let plan = filter_plan_flags(&flags);
        assert!(plan.contains(&"-refresh-only".to_string()));
        assert!(plan.contains(&"-lock=false".to_string()));

        let apply = filter_apply_flags(&flags);
        assert!(
            apply.is_empty(),
            "refresh-only drift checks should pass nothing to apply"
        );
    }

    #[test]
    fn test_targeted_apply_flags_partitioned_correctly() {
        let flags = vec![
            "-target=aws_instance.web".to_string(),
            "-target=aws_s3_bucket.data".to_string(),
            "-parallelism=2".to_string(),
        ];

        let plan = filter_plan_flags(&flags);
        assert_eq!(plan.len(), 3, "plan gets all three flags");

        let apply = filter_apply_flags(&flags);
        assert_eq!(apply, vec!["-parallelism=2".to_string()]);
    }
}
