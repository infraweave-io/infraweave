//! The cloud lookups the SDK makes, routed like the CLI routes them.
//!
//! After `infraweave login`, `GenericCloudHandler` runs on the no-op
//! `NoCloudProvider`: every lookup returns nothing without making a request.
//! The CLI sends those calls to `http_client` when `is_http_mode_enabled()`;
//! these functions do the same for the SDK and use the handler otherwise.

use anyhow::{anyhow, Result};
use env_common::interface::GenericCloudHandler;
use env_common::logic::{is_deployment_in_progress, is_deployment_plan_in_progress, PROJECT_ID};
use env_defs::{CloudProvider, DeploymentResp, InfraChangeRecord, ModuleResp};
use http_client::{
    http_check_deployment_progress, http_describe_deployment, http_get_all_latest_modules,
    http_get_all_latest_stacks, http_get_auth_access, http_get_change_record,
    http_get_latest_module_version, http_get_latest_stack_version, http_get_module_version,
    http_get_stack_version, http_is_deployment_plan_in_progress, is_http_mode_enabled,
    is_not_found_error,
};
use std::sync::OnceLock;

/// Why no project was pinned in HTTP mode, for `project_id`'s error.
static NO_PROJECT: OnceLock<String> = OnceLock::new();

/// In HTTP mode the project to deploy into is not the caller's own account.
/// `ACCOUNT_ID` names it (the CLI's `--project`); without it, the login's
/// projects decide: exactly one is used, none or several pin nothing and
/// `project_id` fails with the reason. Call before
/// `initialize_project_id_and_region`, which otherwise stores a placeholder.
pub async fn pin_project() {
    if !is_http_mode_enabled() {
        return;
    }
    if let Some(account_id) = std::env::var("ACCOUNT_ID").ok().filter(|v| !v.is_empty()) {
        let _ = PROJECT_ID.set(account_id);
        return;
    }
    let projects: Vec<String> = match http_get_auth_access().await {
        Ok(access) => access.projects.into_keys().collect(),
        Err(e) => {
            let _ = NO_PROJECT.set(format!("could not read this login's projects: {:#}", e));
            return;
        }
    };
    match projects.as_slice() {
        [project] => {
            eprintln!(
                "infraweave: this login has one project, {}; using it",
                project
            );
            let _ = PROJECT_ID.set(project.clone());
        }
        [] => {
            let _ = NO_PROJECT.set("this login has no projects to deploy to".to_string());
        }
        _ => {
            let _ = NO_PROJECT.set(format!(
                "this login has several projects ({}), so none is picked; set ACCOUNT_ID to choose one",
                projects.join(", ")
            ));
        }
    }
}

pub(crate) fn project_id() -> Result<&'static str> {
    PROJECT_ID
        .get()
        .map(String::as_str)
        .filter(|p| !p.is_empty() && *p != "http-mode-no-project")
        .ok_or_else(|| {
            anyhow!(
                "No project to deploy into: {}",
                NO_PROJECT
                    .get()
                    .map(String::as_str)
                    .unwrap_or("set ACCOUNT_ID before importing infraweave")
            )
        })
}

fn not_found_as_none(result: Result<ModuleResp>) -> Result<Option<ModuleResp>> {
    match result {
        Ok(module) => Ok(Some(module)),
        Err(e) if is_not_found_error(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

pub async fn get_module_version(
    name: &str,
    track: &str,
    version: &str,
) -> Result<Option<ModuleResp>> {
    if is_http_mode_enabled() {
        return not_found_as_none(http_get_module_version(track, name, version).await);
    }
    GenericCloudHandler::default()
        .await
        .get_module_version(name, track, version)
        .await
}

pub async fn get_stack_version(
    name: &str,
    track: &str,
    version: &str,
) -> Result<Option<ModuleResp>> {
    if is_http_mode_enabled() {
        return not_found_as_none(http_get_stack_version(track, name, version).await);
    }
    GenericCloudHandler::default()
        .await
        .get_stack_version(name, track, version)
        .await
}

pub async fn get_latest_module_version(name: &str, track: &str) -> Result<Option<ModuleResp>> {
    if is_http_mode_enabled() {
        return http_get_latest_module_version(track, name).await;
    }
    GenericCloudHandler::default()
        .await
        .get_latest_module_version(name, track)
        .await
}

pub async fn get_latest_stack_version(name: &str, track: &str) -> Result<Option<ModuleResp>> {
    if is_http_mode_enabled() {
        return http_get_latest_stack_version(track, name).await;
    }
    GenericCloudHandler::default()
        .await
        .get_latest_stack_version(name, track)
        .await
}

pub async fn get_all_latest_modules() -> Result<Vec<ModuleResp>> {
    if is_http_mode_enabled() {
        return http_get_all_latest_modules("").await;
    }
    GenericCloudHandler::default()
        .await
        .get_all_latest_module("")
        .await
}

pub async fn get_all_latest_stacks() -> Result<Vec<ModuleResp>> {
    if is_http_mode_enabled() {
        return http_get_all_latest_stacks("").await;
    }
    GenericCloudHandler::default()
        .await
        .get_all_latest_stack("")
        .await
}

pub async fn get_deployment(
    region: &str,
    deployment_id: &str,
    environment: &str,
) -> Result<Option<DeploymentResp>> {
    if is_http_mode_enabled() {
        // A 404 comes back as null. The API also returns destroyed deployments,
        // which the handler path leaves out (include_deleted = false).
        let value =
            http_describe_deployment(project_id()?, region, environment, deployment_id).await?;
        if value.is_null() {
            return Ok(None);
        }
        let deployment: DeploymentResp = serde_json::from_value(value)?;
        return Ok((!deployment.deleted).then_some(deployment));
    }
    GenericCloudHandler::region(region)
        .await
        .get_deployment(deployment_id, environment, false)
        .await
}

pub async fn get_change_record(
    region: &str,
    environment: &str,
    deployment_id: &str,
    job_id: &str,
    record_type: &str,
) -> Result<InfraChangeRecord> {
    if is_http_mode_enabled() {
        let value = http_get_change_record(
            project_id()?,
            region,
            environment,
            deployment_id,
            job_id,
            record_type,
        )
        .await?;
        return Ok(serde_json::from_value(value)?);
    }
    GenericCloudHandler::region(region)
        .await
        .get_change_record(environment, deployment_id, job_id, record_type)
        .await
}

/// Whether the job is still running, and the deployment record if there is one.
pub async fn job_progress(
    command: &str,
    region: &str,
    deployment_id: &str,
    environment: &str,
    job_id: &str,
) -> Result<(bool, Option<DeploymentResp>)> {
    let is_plan = command == "plan";
    if is_http_mode_enabled() {
        let project_id = project_id()?;
        let (in_progress, _, deployment) = if is_plan {
            http_is_deployment_plan_in_progress(
                project_id,
                region,
                deployment_id,
                environment,
                job_id,
            )
            .await
        } else {
            http_check_deployment_progress(project_id, region, deployment_id, environment, job_id)
                .await
        };
        return Ok((in_progress, deployment));
    }
    let handler = GenericCloudHandler::region(region).await;
    if is_plan {
        let (in_progress, _, deployment) =
            is_deployment_plan_in_progress(&handler, deployment_id, environment, job_id).await;
        return Ok((in_progress, deployment));
    }
    let (in_progress, _, _, deployment) =
        is_deployment_in_progress(&handler, deployment_id, environment, false, true).await;
    Ok((in_progress, deployment))
}
