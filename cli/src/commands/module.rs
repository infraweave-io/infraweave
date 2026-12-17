use anyhow::Result;
use clap::Args;
use comfy_table::presets::UTF8_FULL;
use comfy_table::{Cell, CellAlignment, ColumnConstraint, ContentArrangement, Row, Table, Width};
use env_common::{
    errors::ModuleError,
    logic::{build_module, deprecate_module, promote_module, publish_module, write_module_to_path},
    ALLOWED_TRACKS,
};
use env_defs::{CloudProvider, ModuleExample, ModuleManifest};
use env_utils::to_camel_case;
use http_client::{
    http_deprecate_module, http_get_all_latest_modules, http_get_all_versions_for_module,
    http_get_module_version, is_http_mode_enabled, is_not_found_error,
};
use log::{error, info};
use semver::Prerelease;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::{exit_on_err, exit_on_none};
use crate::{
    current_region_handler,
    table::{format_table_with_title, new_cli_table},
};

async fn fetch_all_latest_modules(track: &str) -> Result<Vec<env_defs::ModuleResp>> {
    if is_http_mode_enabled() {
        Ok(http_get_all_latest_modules(track).await?)
    } else {
        Ok(current_region_handler()
            .await
            .get_all_latest_module(track)
            .await?)
    }
}

async fn fetch_module_version(
    track: &str,
    module: &str,
    version: &str,
) -> Result<Option<env_defs::ModuleResp>> {
    if is_http_mode_enabled() {
        match http_get_module_version(track, module, version).await {
            Ok(m) => Ok(Some(m)),
            Err(e) if is_not_found_error(&e) => Ok(None),
            Err(e) => Err(e),
        }
    } else {
        Ok(current_region_handler()
            .await
            .get_module_version(module, track, version)
            .await?)
    }
}

async fn fetch_all_module_versions(
    track: &str,
    module: &str,
    include_deprecated: bool,
) -> Result<Vec<env_defs::ModuleResp>> {
    if is_http_mode_enabled() {
        Ok(http_get_all_versions_for_module(track, module, include_deprecated).await?)
    } else {
        Ok(current_region_handler()
            .await
            .get_all_module_versions(module, track)
            .await?)
    }
}

async fn do_deprecate_module(
    module: &str,
    track: &str,
    version: &str,
    message: Option<&str>,
) -> Result<()> {
    if is_http_mode_enabled() {
        http_deprecate_module(track, module, version, message.map(|s| s.to_string()))
            .await
            .map(|_| ())
            .map_err(|e| anyhow::anyhow!("Failed to deprecate module: {}", e))
    } else {
        let handler = current_region_handler().await;
        let all_regions = handler.get_all_regions().await?;
        deprecate_module(&handler, module, track, version, message, &all_regions).await
    }
}

pub async fn handle_publish(
    path: &str,
    track: &str,
    revision: Option<&str>,
    comment: Option<&str>,
    version: Option<&str>,
    no_fail_on_exist: bool,
    generate_sbom: bool,
) {
    let handler = &current_region_handler().await;
    match build_module(handler, path, generate_sbom).await {
        Ok((module, zip)) => {
            println!("Built module");
            let mut module = module;
            module.revision = revision.map(str::to_string);
            module.comment = Some(format!(
                "{}@{}: {}",
                whoami::username().unwrap_or_else(|_| "<unknown>".to_string()),
                whoami::hostname().unwrap_or_else(|_| "<unknown>".to_string()),
                comment.unwrap_or_else(|| "")
            ));
            match publish_module(handler, version, track, module, zip).await {
                Ok(_) => println!("Published module"),
                Err(ModuleError::ModuleVersionExists(version, error)) => {
                    if no_fail_on_exist {
                        println!(
                            "Module version {} already exists: {}, but continuing due to --no-fail-on-exist exits with success",
                            version, error
                        );
                    } else {
                        error!("Module already exists, exiting with error: {}", error);
                        std::process::exit(1);
                    }
                }
                Err(e) => {
                    error!("Failed to publish stack: {}", e);
                    std::process::exit(1);
                }
            }
        }
        Err(e) => {
            error!("Failed to build module: {}", e);
            std::process::exit(1);
        }
    }
}

pub async fn handle_check(path: &str, generate_sbom: bool) {
    const REQUIRED_CONTENT: &str = "Y";
    match build_module(&current_region_handler().await, path, generate_sbom).await {
        Ok((module_resp, _)) => {
            println!(
                "Module \"{}\" @ {} builds",
                module_resp.manifest.metadata.name, path
            );

            let mut rows: Vec<Vec<Cell>> = Vec::new();
            let mut seen_provider_variables = HashSet::new();
            module_resp
                .tf_providers
                .iter()
                .flat_map(|p| p.tf_variables.iter())
                .filter(|v| seen_provider_variables.insert(v.name.clone()))
                .for_each(|v| {
                    rows.push(vec![
                        Cell::new(&v.name),
                        if v.required() {
                            Cell::new(REQUIRED_CONTENT)
                                .fg(comfy_table::Color::Red)
                                .add_attribute(comfy_table::Attribute::Bold)
                        } else {
                            Cell::new("N")
                        },
                        match &v.default {
                            Some(val) => match serde_json::to_string_pretty(&val) {
                                Ok(json_str) => Cell::new(json_str),
                                Err(_) => Cell::new(val.to_string()),
                            },
                            None => Cell::new("N/A"),
                        },
                        match serde_yaml::to_string(
                            &serde_json::json!({"variables": { to_camel_case(&v.name): "<value>"}}),
                        ) {
                            Ok(yaml_string) => Cell::new(format!(
                                "YAML:\n{}\nPython:\n{}=<value>",
                                yaml_string.replace("\"<value>\"", "<value>"),
                                &v.name
                            )),
                            Err(err) => Cell::new(format!("{err}")),
                        },
                    ]);
                });
            module_resp.tf_variables.iter().for_each(|v| {
                rows.push(vec![
                    Cell::new(&v.name),
                    if v.required() {
                        Cell::new(REQUIRED_CONTENT)
                            .fg(comfy_table::Color::Red)
                            .add_attribute(comfy_table::Attribute::Bold)
                    } else {
                        Cell::new("N")
                    },
                    match &v.default {
                        Some(val) => match serde_json::to_string_pretty(&val) {
                            Ok(json_str) => Cell::new(json_str),
                            Err(_) => Cell::new(val.to_string()),
                        },
                        None => Cell::new("N/A"),
                    },
                    match serde_yaml::to_string(
                        &serde_json::json!({"variables": { to_camel_case(&v.name): "<value>" }}),
                    ) {
                        Ok(yaml_string) => Cell::new(format!(
                            "YAML:\n{}\nPython:\n{}=<value>",
                            yaml_string.replace("\"<value>\"", "<value>"),
                            &v.name,
                        )),
                        Err(err) => Cell::new(format!("{err}")),
                    },
                ]);
            });

            let mut required_variables_table = Table::new();
            required_variables_table
                .load_preset(UTF8_FULL)
                .set_header(vec!["Variable", "Required", "Default", "Assign"]);
            required_variables_table.set_content_arrangement(ContentArrangement::Dynamic);
            if let Some(column) = required_variables_table.column_mut(1) {
                column.set_cell_alignment(CellAlignment::Center);
            }
            if let Some(column) = required_variables_table.column_mut(2) {
                column.set_constraint(ColumnConstraint::UpperBoundary(Width::Fixed(90)));
            }
            let mut variables_table = required_variables_table.clone();

            for row in rows {
                if row[1].content() == REQUIRED_CONTENT {
                    required_variables_table.add_row(Row::from(row.clone()));
                }
                variables_table.add_row(Row::from(row.clone()));
            }

            println!(
                "{}",
                format_table_with_title(&required_variables_table, "Required Variables")
            );
            println!(
                "{}",
                format_table_with_title(&variables_table, "All variables")
            );

            let mut output_table = Table::new();
            output_table
                .load_preset(UTF8_FULL)
                .set_header(vec!["Output"]);

            module_resp.tf_outputs.iter().for_each(|o| {
                output_table.add_row(vec![o.name.clone()]);
            });

            println!("{}", format_table_with_title(&output_table, "Outputs"));
        }
        Err(e) => {
            error!("Failed to build module: {}", e);
            std::process::exit(1);
        }
    }
}

pub async fn handle_list(track: Option<&str>, json: bool) {
    let show_track = track.is_none();
    let tracks: Vec<&str> = match track {
        Some(track) => vec![track],
        None => ALLOWED_TRACKS.iter().copied().collect(),
    };
    let mut all_modules = Vec::new();

    for current_track in &tracks {
        let modules = match fetch_all_latest_modules(current_track).await {
            Ok(modules) => modules,
            Err(e) => {
                error!("Failed to list modules for track {}: {}", current_track, e);
                std::process::exit(1);
            }
        };
        if modules.is_empty() {
            continue;
        }
        all_modules.extend(modules);
    }

    if json {
        match serde_json::to_string_pretty(&all_modules) {
            Ok(json_str) => println!("{}", json_str),
            Err(e) => {
                error!("Failed to serialize modules to JSON: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    let mut printed_any = false;
    for current_track in &tracks {
        let modules: Vec<_> = all_modules
            .iter()
            .filter(|m| m.track == *current_track)
            .collect();
        if modules.is_empty() {
            continue;
        }
        if printed_any {
            println!();
        }
        printed_any = true;
        let mut table = new_cli_table();
        let mut columns = vec![
            ("Module", ColumnConstraint::LowerBoundary(Width::Fixed(24))),
            (
                "ModuleName",
                ColumnConstraint::LowerBoundary(Width::Fixed(24)),
            ),
            ("Version", ColumnConstraint::LowerBoundary(Width::Fixed(20))),
            ("Status", ColumnConstraint::LowerBoundary(Width::Fixed(8))),
            ("Ref", ColumnConstraint::LowerBoundary(Width::Fixed(10))),
        ];
        if show_track {
            columns.insert(
                3,
                ("Track", ColumnConstraint::LowerBoundary(Width::Fixed(8))),
            );
        }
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

        for entry in &modules {
            let status = if entry.deprecated { "DEPR" } else { "ACTIVE" };
            let mut row = Vec::with_capacity(column_names.len());
            for name in &column_names {
                let cell = match *name {
                    "Module" => Cell::new(&entry.module),
                    "ModuleName" => Cell::new(&entry.module_name),
                    "Version" => Cell::new(&entry.version),
                    "Track" => Cell::new(&entry.track),
                    "Status" => Cell::new(status),
                    "Ref" => Cell::new(&entry.reference),
                    _ => Cell::new(""),
                };
                row.push(cell);
            }
            table.add_row(row);
        }
        println!("{}", table);
    }
}

pub async fn handle_get(module: &str, version: &str, track: &str) {
    let module = exit_on_none(
        exit_on_err(fetch_module_version(track, module, version).await),
        "Module not found",
    );
    println!(
        "{}",
        serde_json::to_string_pretty(&module).unwrap_or_else(|_| "Failed to serialize".to_string())
    );
    if module.deprecated {
        eprintln!("\n⚠️  WARNING: This module version is DEPRECATED");
        if let Some(msg) = &module.deprecated_message {
            eprintln!("   Reason: {}", msg);
        }
    }
}

fn format_versions_json(versions: &[env_defs::ModuleResp]) -> String {
    match serde_json::to_string_pretty(versions) {
        Ok(json_str) => json_str,
        Err(e) => {
            error!("Failed to serialize module versions to JSON: {}", e);
            std::process::exit(1);
        }
    }
}

pub async fn handle_versions(module: &str, track: &str, include_deprecated: bool, json: bool) {
    let mut versions =
        exit_on_err(fetch_all_module_versions(track, module, include_deprecated).await);
    if versions.is_empty() {
        if json {
            println!("[]");
        } else {
            println!("No versions found for module {} on track {}", module, track);
        }
        return;
    }

    versions.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));

    if json {
        println!("{}", format_versions_json(&versions));
        return;
    }

    let mut table = new_cli_table();
    table.set_header(vec![
        Cell::new("Version"),
        Cell::new("Status"),
        Cell::new("Created"),
        Cell::new("Message"),
    ]);
    table.set_constraints(vec![
        ColumnConstraint::LowerBoundary(Width::Fixed(20)),
        ColumnConstraint::LowerBoundary(Width::Fixed(8)),
        ColumnConstraint::LowerBoundary(Width::Fixed(30)),
        ColumnConstraint::LowerBoundary(Width::Fixed(30)),
    ]);
    for entry in &versions {
        let status = if entry.deprecated { "DEPR" } else { "ACTIVE" };
        let message = entry.deprecated_message.as_deref().unwrap_or("");
        table.add_row(vec![
            Cell::new(&entry.version),
            Cell::new(status),
            Cell::new(&entry.timestamp),
            Cell::new(message),
        ]);
    }
    println!("{}", table);
}

pub async fn handle_deprecate(module: &str, track: &str, version: &str, message: Option<&str>) {
    exit_on_err(do_deprecate_module(module, track, version, message).await);
    info!(
        "Module {} version {} in track {} has been deprecated",
        module, version, track
    );
}

pub async fn handle_generate(examples: Option<Vec<String>>, path: Option<String>) {
    let initial_path = match path {
        Some(p) => PathBuf::from(p),
        None => std::env::current_dir().expect("Failed to get current directory"),
    };

    let examples_to_generate = if let Some(examples) = examples {
        examples
    } else {
        Vec::new()
    };

    let (base_path, src_path) = get_base_and_src_path(&initial_path);
    let module_yaml_path = src_path.join("module.yaml");
    let manifest = tokio::fs::read_to_string(&module_yaml_path)
        .await
        .expect("Failed to read module manifest file");
    let mut module_yaml =
        serde_yaml::from_str::<ModuleManifest>(&manifest).expect("Failed to parse module manifest");
    module_yaml.spec.version = Some("0.0.0".to_string());

    if module_yaml.spec.examples.clone().is_none()
        || module_yaml
            .spec
            .examples
            .clone()
            .as_ref()
            .map_or(true, |e| e.is_empty())
    {
        panic!(
            "No examples found in module.yaml. Please add at least one example to the 'examples' field and rerun the command.\n\
     Example:\n\
     spec:\n  \
       examples:\n    \
         - name: basic\n      \
            variables:\n        \
              example_variable: example_value\n      \
           description: Basic usage example"
        );
    }

    // Create the example directory under base_path/examples
    let examples_path = base_path.join("examples");
    tokio::fs::create_dir_all(&examples_path)
        .await
        .expect("Failed to create examples directory");

    write_module_to_path(
        &examples_path,
        &src_path,
        &current_region_handler().await,
        module_yaml.clone(),
        &"../../src".to_string(),
    )
    .await
    .expect("Failed to write module");

    let examples_to_create = if examples_to_generate.is_empty() {
        module_yaml.spec.examples.clone().unwrap_or_default()
    } else {
        module_yaml
            .spec
            .examples
            .clone()
            .unwrap_or_default()
            .into_iter()
            .filter(|example| examples_to_generate.contains(&example.name))
            .collect::<Vec<_>>()
    };

    create_example_folders(&examples_path, examples_to_create).await;

    // Remove all .tf files from root examples directory after all examples are processed
    for path in list_tf_files(&examples_path).await {
        tokio::fs::remove_file(path)
            .await
            .expect("Failed to remove .tf file from root examples");
    }
    info!("Successfully generated example at {:?}", examples_path);
}

async fn create_example_folders(examples_path: &Path, examples_to_create: Vec<ModuleExample>) {
    for example in examples_to_create {
        let example_path = examples_path.join(&example.name);
        tokio::fs::create_dir_all(&example_path)
            .await
            .expect("Failed to create example subdirectory");

        // Copy all .tf files from examples_path to specific example_path
        for path in list_tf_files(examples_path).await {
            let file_name = path.file_name().expect("Failed to get file name");
            let dest_path = example_path.join(file_name);
            tokio::fs::copy(&path, &dest_path)
                .await
                .expect("Failed to copy .tf file");
        }

        let example_variables = serde_yaml::to_string(&example.variables)
            .expect("Failed to serialize example variables");
        let tfvars = yaml_to_hcl_via_json(&*example_variables)
            .expect("Failed to convert variables to HCL format");
        tokio::fs::write(example_path.join("terraform.tfvars"), tfvars)
            .await
            .expect("Failed to write example variables");
    }
}

async fn list_tf_files(dir: &Path) -> Vec<PathBuf> {
    let mut entries = tokio::fs::read_dir(dir)
        .await
        .expect("Failed to read examples directory");
    let mut tf_files = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .expect("Failed to read directory entry")
    {
        let path = entry.path();
        // Follow symlinks, like `Path::is_file`
        let is_file = tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_file());
        if is_file && path.extension().and_then(|s| s.to_str()) == Some("tf") {
            tf_files.push(path);
        }
    }
    tf_files
}

fn yaml_to_hcl_via_json(yaml_str: &str) -> Result<String, Box<dyn std::error::Error>> {
    // YAML to JSON Value (serde_json::Value is compatible with hcl-rs)
    let yaml_value: serde_yaml::Value = serde_yaml::from_str(yaml_str)?;
    let json_value: serde_json::Value = serde_yaml::from_value(yaml_value)?;

    // JSON to HCL
    let hcl_string = hcl::to_string(&json_value)?;

    Ok(hcl_string)
}

fn get_base_and_src_path(path: &Path) -> (PathBuf, PathBuf) {
    // If the path contains 'src', move up to its parent for base_path
    if path.components().any(|c| c.as_os_str() == "src") {
        let components: Vec<_> = path.components().collect();
        if let Some(src_index) = components.iter().position(|c| c.as_os_str() == "src") {
            let base_path: PathBuf = components[..src_index].iter().collect();
            let src_path: PathBuf = components[src_index..].iter().collect();
            // Build absolute src_path from base_path
            (base_path.clone(), base_path.join(src_path))
        } else {
            // This should never happen since we already checked for 'src'
            unreachable!("src component should exist");
        }
    } else {
        (path.to_path_buf(), get_src_path(&*path.to_path_buf()))
    }
}

fn get_src_path(path: &Path) -> PathBuf {
    // Assume we're at the root, look for src directory
    let src_path = path.join("src");
    if !src_path.exists() {
        panic!("Could not find src folder, are you in a module repo?");
    }
    src_path
}

#[derive(Args)]
pub struct ModulePromoteArgs {
    /// Name of module to promote, e.g s3bucket,
    module: String,
    /// From track, e.g. dev, beta, stable
    #[arg(long)]
    from_track: String,
    /// Version in from track to promote
    #[arg(long)]
    from_version: String,
    /// To track, e.g. dev, beta, stable
    #[arg(long)]
    to_track: String,
    /// Version in the to track, can be left empty to keep version
    #[arg(long)]
    to_version: Option<String>,
    /// Metadata field for storing details about the publish (might be runid from github, or a reason)
    #[arg(short, long)]
    comment: Option<String>,
}

pub async fn handle_promote(args: ModulePromoteArgs) {
    if is_http_mode_enabled() {
        error!("Module promote is not supported in HTTP mode");
        std::process::exit(1);
    }
    let to_version = args
        .to_version
        .unwrap_or_else(|| version_for_track(&args.from_version, &args.to_track));
    let handler = &current_region_handler().await;
    let comment = Some(format!(
        "{}@{}: {}",
        whoami::username().unwrap_or_else(|_| "<unknown>".to_string()),
        whoami::hostname().unwrap_or_else(|_| "<unknown>".to_string()),
        args.comment.unwrap_or_default()
    ));
    match promote_module(
        handler,
        &args.module,
        &args.from_version,
        &args.from_track,
        &to_version,
        &args.to_track,
        comment.as_deref(),
    )
    .await
    {
        Ok(_) => {
            println!(
                "Module: {} {}@{} has been promoted to {}@{}",
                &args.module, &args.from_version, &args.from_track, &to_version, &args.to_track
            );
        }
        Err(e) => {
            error!("Promotion failed, {}", e);
            std::process::exit(1);
        }
    }
}

fn version_for_track(version: &str, track: &str) -> String {
    let mut to_version = semver::Version::parse(version).unwrap();
    if track != "stable" {
        to_version.pre = Prerelease::new(track).unwrap();
    } else {
        to_version.pre = Prerelease::EMPTY;
    }
    to_version.to_string()
}

#[cfg(test)]
mod test_version_for_track {

    use super::version_for_track;

    #[test]
    fn from_dev_to_alpha() {
        assert_eq!(
            version_for_track("1.0.0-dev+abc", "alpha"),
            "1.0.0-alpha+abc"
        );
    }

    #[test]
    fn from_dev_to_stable() {
        assert_eq!(version_for_track("1.0.0-dev+abc", "stable"), "1.0.0+abc");
    }
}

#[cfg(test)]
mod test_format_versions_json {
    use super::format_versions_json;

    #[test]
    fn empty_versions_returns_empty_json_array() {
        let versions = vec![];
        assert_eq!(format_versions_json(&versions), "[]");
    }

    #[test]
    fn non_empty_versions_returns_valid_json_array() {
        let versions = vec![env_defs::ModuleResp {
            version: "1.0.0".to_string(),
            timestamp: "2024-01-01T00:00:00Z".to_string(),
            module_name: "test-module".to_string(),
            ..Default::default()
        }];
        let result = format_versions_json(&versions);
        let parsed: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert!(parsed.is_array());
        assert_eq!(parsed.as_array().unwrap().len(), 1);
        assert_eq!(parsed[0]["version"], "1.0.0");
    }
}
