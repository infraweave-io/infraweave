use anyhow::Result;
use comfy_table::{Cell, ColumnConstraint, Width};
use http_client::{
    http_describe_deployment, http_get_deployments, http_get_logs, http_get_module_version,
    is_http_mode_enabled,
};
use log::error;

use super::{exit_on_err, exit_on_none, fetch_all_projects};
use crate::{current_region_handler, table::new_cli_table};
use env_defs::{CloudProvider, CloudProviderCommon, DeploymentResp, ModuleResp};

async fn fetch_deployment(
    deployment_id: &str,
    environment: &str,
) -> Result<Option<DeploymentResp>> {
    if is_http_mode_enabled() {
        let handler = current_region_handler().await;
        let value = http_describe_deployment(
            handler.get_project_id(),
            handler.get_region(),
            environment,
            deployment_id,
        )
        .await?;
        if value.is_null() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_value(value)?))
    } else {
        let (dep, _) = current_region_handler()
            .await
            .get_deployment_and_dependents(deployment_id, environment, false)
            .await?;
        Ok(dep)
    }
}

async fn fetch_module_version(module: &str, track: &str, version: &str) -> Result<ModuleResp> {
    if is_http_mode_enabled() {
        Ok(http_get_module_version(track, module, version).await?)
    } else {
        current_region_handler()
            .await
            .get_module_version(module, track, version)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Module {module} {track} {version} not found"))
    }
}

async fn fetch_logs(job_id: &str) -> Result<String> {
    if is_http_mode_enabled() {
        let handler = current_region_handler().await;
        Ok(http_get_logs(handler.get_project_id(), handler.get_region(), job_id).await?)
    } else {
        let logs = current_region_handler().await.read_logs(job_id).await?;
        Ok(logs
            .iter()
            .map(|l| l.message.as_str())
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

async fn fetch_deployments(project: &str, region: &str) -> Result<Vec<DeploymentResp>> {
    if is_http_mode_enabled() {
        http_get_deployments(project, region)
            .await?
            .into_iter()
            .map(|v| serde_json::from_value(v).map_err(Into::into))
            .collect()
    } else {
        Ok(
            env_common::interface::GenericCloudHandler::workload(project, region)
                .await
                .get_all_deployments("", false)
                .await?,
        )
    }
}

async fn fetch_deployments_across_projects(
    filter_project: Option<&str>,
    filter_region: Option<&str>,
) -> Result<Vec<DeploymentResp>> {
    let projects = fetch_all_projects().await?;
    let mut all = Vec::new();
    for pd in projects {
        if let Some(p) = filter_project {
            if p != pd.project_id {
                continue;
            }
        }
        let regions: Vec<String> = match filter_region {
            Some(r) if pd.regions.contains(&r.to_string()) => vec![r.to_string()],
            Some(_) => vec![],
            None => pd.regions,
        };
        for r in regions {
            match fetch_deployments(&pd.project_id, &r).await {
                Ok(deps) => all.extend(deps),
                Err(e) => error!(
                    "Failed to fetch deployments for {}/{}: {}",
                    pd.project_id, r, e
                ),
            }
        }
    }
    Ok(all)
}

pub async fn handle_describe(deployment_id: &str, environment: &str, json: bool) {
    let d = exit_on_none(
        exit_on_err(fetch_deployment(deployment_id, environment).await),
        &format!("Deployment not found: {}", deployment_id),
    );
    if !json {
        println!("Deployment:");
    }
    println!("{}", serde_json::to_string_pretty(&d).unwrap());
}

pub async fn handle_list(project: Option<&str>, region: Option<&str>, json: bool) {
    let all_deployments = if let (Some(p), Some(r)) = (project, region) {
        exit_on_err(fetch_deployments(p, r).await)
    } else {
        exit_on_err(fetch_deployments_across_projects(project, region).await)
    };

    if json {
        match serde_json::to_string_pretty(&all_deployments) {
            Ok(json_str) => println!("{}", json_str),
            Err(e) => {
                error!("Failed to serialize deployments to JSON: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    let mut table = new_cli_table();
    let columns = vec![
        ("Status", ColumnConstraint::LowerBoundary(Width::Fixed(12))),
        ("Project", ColumnConstraint::LowerBoundary(Width::Fixed(30))),
        ("Region", ColumnConstraint::LowerBoundary(Width::Fixed(15))),
        (
            "Deployment ID",
            ColumnConstraint::LowerBoundary(Width::Fixed(40)),
        ),
        ("Module", ColumnConstraint::LowerBoundary(Width::Fixed(20))),
        ("Version", ColumnConstraint::LowerBoundary(Width::Fixed(20))),
        (
            "Environment",
            ColumnConstraint::LowerBoundary(Width::Fixed(40)),
        ),
    ];
    let mut header = Vec::with_capacity(columns.len());
    let mut constraints = Vec::with_capacity(columns.len());
    let mut column_names = Vec::with_capacity(columns.len());
    for (name, constraint) in columns {
        header.push(Cell::new(name));
        constraints.push(constraint);
        column_names.push(name);
    }
    table.set_header(header);
    table.set_constraints(constraints);
    for entry in &all_deployments {
        let version = format!(
            "{}{}",
            &entry.module_version.chars().take(21).collect::<String>(),
            if entry.module_version.len() > 21 {
                "..."
            } else {
                ""
            },
        );
        let mut row = Vec::with_capacity(column_names.len());
        for name in &column_names {
            let cell = match *name {
                "Status" => Cell::new(&entry.status),
                "Project" => Cell::new(&entry.project_id),
                "Region" => Cell::new(&entry.region),
                "Deployment ID" => Cell::new(&entry.deployment_id),
                "Module" => Cell::new(&entry.module),
                "Version" => Cell::new(&version),
                "Environment" => Cell::new(&entry.environment),
                _ => Cell::new(""),
            };
            row.push(cell);
        }
        table.add_row(row);
    }
    println!("{}", table);
}

pub async fn handle_get_claim(deployment_id: &str, environment: &str, json: bool) {
    let deployment = exit_on_none(
        exit_on_err(fetch_deployment(deployment_id, environment).await),
        &format!("Deployment not found: {}", deployment_id),
    );

    let module = exit_on_err(
        fetch_module_version(
            &deployment.module,
            &deployment.module_track,
            &deployment.module_version,
        )
        .await,
    );

    let claim_string = env_utils::generate_deployment_claim(&deployment, &module);

    if json {
        let val: serde_json::Value = match serde_yaml::from_str(&claim_string) {
            Ok(val) => val,
            Err(e) => {
                error!("Failed to parse YAML claim: {e}");
                std::process::exit(1);
            }
        };
        match serde_json::to_string_pretty(&val) {
            Ok(json_str) => println!("{json_str}"),
            Err(e) => {
                error!("Failed to serialize claim to JSON: {e}");
                std::process::exit(1);
            }
        };
    } else {
        println!("{}", claim_string);
    }
}

pub async fn handle_get_logs(job_id: &str, output_path: Option<&str>) {
    let log_content = exit_on_err(fetch_logs(job_id).await);

    if let Some(path) = output_path {
        exit_on_err(
            tokio::fs::write(path, &log_content)
                .await
                .map_err(|e| anyhow::anyhow!("Failed to write to {}: {}", path, e)),
        );
        println!("Logs successfully written to: {}", path);
    } else {
        println!("{}", log_content);
    }
}
