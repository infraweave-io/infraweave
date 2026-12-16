use anyhow::Result;
use comfy_table::{Cell, ColumnConstraint, Width};
use env_common::{errors::ModuleError, publish_provider};
use env_defs::CloudProvider;
use http_client::{http_get_all_latest_providers, is_http_mode_enabled};
use log::{error, info};

use super::exit_on_err;
use crate::{current_region_handler, table::new_cli_table};

async fn fetch_all_latest_providers() -> Result<Vec<env_defs::ProviderResp>> {
    if is_http_mode_enabled() {
        Ok(http_get_all_latest_providers().await?)
    } else {
        Ok(current_region_handler()
            .await
            .get_all_latest_provider()
            .await?)
    }
}

pub async fn handle_publish(
    path: &str,
    revision: Option<&str>,
    comment: Option<&str>,
    version: Option<&str>,
    no_fail_on_exist: bool,
) {
    match publish_provider(
        &current_region_handler().await,
        path,
        revision.map(str::to_string),
        Some(format!(
            "{}@{}: {}",
            whoami::username().unwrap_or_else(|_| "<unknown>".to_string()),
            whoami::hostname().unwrap_or_else(|_| "<unknown>".to_string()),
            comment.unwrap_or_else(|| "")
        )),
        version,
    )
    .await
    {
        Ok(_) => {
            println!("Provider published successfully");
        }
        Err(ModuleError::ModuleVersionExists(version, error)) => {
            if no_fail_on_exist {
                info!("Provider version {} already exists: {}, but continuing due to --no-fail-on-exist exits with success", version, error);
            } else {
                error!("Provider already exists, exiting with error: {}", error);
                std::process::exit(1);
            }
        }
        Err(e) => {
            error!("Failed to publish provider: {}", e);
            std::process::exit(1);
        }
    }
}

pub async fn handle_list(json: bool) {
    let providers = exit_on_err(fetch_all_latest_providers().await);

    if json {
        match serde_json::to_string_pretty(&providers) {
            Ok(json_str) => println!("{}", json_str),
            Err(e) => {
                error!("Failed to serialize providers to JSON: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    let mut table = new_cli_table();
    let columns = vec![
        (
            "Provider",
            ColumnConstraint::LowerBoundary(Width::Fixed(24)),
        ),
        ("Version", ColumnConstraint::LowerBoundary(Width::Fixed(20))),
        (
            "Config name",
            ColumnConstraint::LowerBoundary(Width::Fixed(20)),
        ),
        (
            "Config alias",
            ColumnConstraint::LowerBoundary(Width::Fixed(15)),
        ),
        ("Ref", ColumnConstraint::LowerBoundary(Width::Fixed(10))),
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
    for entry in &providers {
        let mut row = Vec::with_capacity(column_names.len());
        for name in &column_names {
            let cell = match *name {
                "Provider" => Cell::new(&entry.name),
                "Version" => Cell::new(&entry.version),
                "Config name" => Cell::new(&entry.manifest.spec.provider),
                "Config alias" => Cell::new(entry.manifest.spec.alias.as_deref().unwrap_or("")),
                "Ref" => Cell::new(&entry.reference),
                _ => Cell::new(""),
            };
            row.push(cell);
        }
        table.add_row(row);
    }
    println!("{}", table);
}
