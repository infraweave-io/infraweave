use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::Result;
use clap::Args;
use comfy_table::presets::UTF8_FULL;
use comfy_table::{Cell, CellAlignment, ColumnConstraint, ContentArrangement, Row, Table, Width};
use env_common::{
    errors::ModuleError,
    logic::{build_stack, deprecate_stack, get_stack_preview, publish_stack},
    promote_stack, ALLOWED_TRACKS,
};
use env_defs::{CloudProvider, TfOutput, TfVariable};
use env_utils::{read_stack_directory, to_camel_case};
use http_client::{
    http_deprecate_stack, http_get_all_latest_stacks, http_get_all_versions_for_stack,
    http_get_stack_version, is_http_mode_enabled, is_not_found_error,
};
use log::{error, info};
use semver::Prerelease;

use super::{exit_on_err, exit_on_none};
use crate::{
    current_region_handler,
    table::{format_table_with_title, new_cli_table},
};

async fn fetch_all_latest_stacks(track: &str) -> Result<Vec<env_defs::ModuleResp>> {
    if is_http_mode_enabled() {
        Ok(http_get_all_latest_stacks(track).await?)
    } else {
        Ok(current_region_handler()
            .await
            .get_all_latest_stack(track)
            .await?)
    }
}

async fn fetch_stack_version(
    track: &str,
    stack: &str,
    version: &str,
) -> Result<Option<env_defs::ModuleResp>> {
    if is_http_mode_enabled() {
        match http_get_stack_version(track, stack, version).await {
            Ok(s) => Ok(Some(s)),
            Err(e) if is_not_found_error(&e) => Ok(None),
            Err(e) => Err(e),
        }
    } else {
        Ok(current_region_handler()
            .await
            .get_stack_version(stack, track, version)
            .await?)
    }
}

async fn fetch_all_stack_versions(
    track: &str,
    stack: &str,
    include_deprecated: bool,
) -> Result<Vec<env_defs::ModuleResp>> {
    if is_http_mode_enabled() {
        Ok(http_get_all_versions_for_stack(track, stack, include_deprecated).await?)
    } else {
        Ok(current_region_handler()
            .await
            .get_all_stack_versions(stack, track)
            .await?)
    }
}

async fn do_deprecate_stack(
    stack: &str,
    track: &str,
    version: &str,
    message: Option<&str>,
) -> Result<()> {
    if is_http_mode_enabled() {
        http_deprecate_stack(track, stack, version, message.map(|s| s.to_string()))
            .await
            .map(|_| ())
            .map_err(|e| anyhow::anyhow!("Failed to deprecate stack: {}", e))
    } else {
        let handler = current_region_handler().await;
        let all_regions = handler.get_all_regions().await?;
        deprecate_stack(&handler, stack, track, version, message, &all_regions).await
    }
}

pub async fn handle_preview(path: &str) {
    let stack_module =
        exit_on_err(get_stack_preview(&current_region_handler().await, &path.to_string()).await);
    info!("Stack generated successfully");
    println!("{}", stack_module);
}

pub async fn handle_check(path: &str, generate_sbom: bool, output_path: Option<String>) {
    const REQUIRED_CONTENT: &str = "Y";
    match build_stack(
        &current_region_handler().await,
        path,
        generate_sbom,
        output_path,
    )
    .await
    {
        Ok((stack_module, _)) => {
            println!(
                "Stack \"{}\" @ {} builds",
                stack_module.manifest.metadata.name, path
            );

            let mut claim_kind: BTreeMap<String, String> = read_stack_directory(Path::new(path))
                .unwrap_or_default()
                .iter()
                .map(|d| (d.metadata.name.clone(), d.kind.clone()))
                .collect();
            claim_kind.insert("stack".into(), "Stack".into());
            let claim_kind = claim_kind;

            let missing_kind = "MISSING".to_string();
            let mut rows: Vec<Vec<Cell>> = Vec::new();

            let mut seen_provider_variables = HashSet::new();
            stack_module
                .tf_providers
                .iter()
                .flat_map(|p| p.tf_variables.iter())
                .filter(|v| seen_provider_variables.insert(v.name.clone()))
                .for_each(|v| {
                    rows.push(vec![
                        Cell::new(format!(
                            "Variable: {}\nClaim: {}\nKind: {}",
                            &v.name, "", "PROVIDER",
                        )),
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
                        Cell::new("N/A"),
                    ]);
                });
            let mut variables_per_module = BTreeMap::<String, Vec<(&str, &TfVariable)>>::new();
            stack_module.tf_variables.iter().for_each(|v| {
                if let Some((claim, field)) = v.name.split_once("__") {
                    variables_per_module
                        .entry(claim.to_string())
                        .or_insert_with(Vec::new)
                        .push((field, v));
                } else {
                    eprintln!("Variable should be 'claim__field', missing separator");
                    std::process::exit(1);
                };
            });
            for (claim, variables) in variables_per_module {
                for (field, v) in variables {
                    let kind = claim_kind.get(&claim).unwrap_or(&missing_kind);
                    rows.push(vec![
                        Cell::new(
                            format!(
                                "Variable: {}\nClaim: {}\nKind: {}",
                                &v.name,
                                if claim == "stack" { "" } else { &claim},
                                &kind,
                            )
                        ),
                        if v.required() {
                            Cell::new(REQUIRED_CONTENT).fg(comfy_table::Color::Red).add_attribute(comfy_table::Attribute::Bold)
                        } else {
                            Cell::new("N")
                        },
                        match &v.default {
                            Some(val) =>  match serde_json::to_string_pretty(&val) {
                                Ok(json_str) => Cell::new(json_str),
                                Err(_) => Cell::new(val.to_string())
                            },
                            None => Cell::new("N/A")
                        },
                        match serde_yaml::to_string(&serde_json::json!({"variables": { to_camel_case(&claim): { to_camel_case(field): "<value>" }}})) {
                            Ok(yaml_string) =>
                                Cell::new(format!(
                                    "YAML:\n{}\nPython:\n{}=<value>",
                                    yaml_string.replace("\"<value>\"", "<value>"),
                                    &v.name,
                                )
                            ),
                            Err(err) => Cell::new(format!("{err}")),
                        },
                        Cell::new(format!(
                            "{} {}::{}::{} {}",
                            "{{",
                            &kind,
                            if kind == "Stack" { "variables" } else { &claim },
                            to_camel_case(field),
                            "}}"
                        )),
                    ]);
                }
            }

            let mut required_variables_table = Table::new();
            required_variables_table
                .load_preset(UTF8_FULL)
                .set_header(vec![
                    "Identity", "Required", "Default", "Assign", "YAML Ref",
                ]);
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

            let mut output_per_module = BTreeMap::<String, Vec<(&str, &TfOutput)>>::new();
            stack_module.tf_outputs.iter().for_each(|o| {
                if let Some((claim, field)) = o.name.split_once("__") {
                    output_per_module
                        .entry(claim.to_string())
                        .or_insert_with(Vec::new)
                        .push((field, o));
                } else {
                    eprintln!("Output should be 'claim__field', missing separator");
                    std::process::exit(1);
                }
            });

            let mut output_table = Table::new();
            output_table
                .load_preset(UTF8_FULL)
                .set_header(vec!["Output", "Claim", "Kind", "YAML Ref"]);

            for (claim, outputs) in output_per_module {
                for (field, output) in outputs {
                    let kind = claim_kind.get(&claim).unwrap_or(&missing_kind);
                    output_table.add_row(vec![
                        output.name.clone(),
                        claim.clone(),
                        kind.clone(),
                        format!(
                            "{} {}::{}::{} {}",
                            "{{",
                            kind,
                            claim,
                            to_camel_case(field),
                            "}}"
                        ),
                    ]);
                }
            }

            println!("{}", format_table_with_title(&output_table, "Outputs"));
        }
        Err(e) => {
            error!("Failed to build stack: {}", e);
            std::process::exit(1);
        }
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
    output_path: Option<String>,
) {
    let handler = &current_region_handler().await;
    match build_stack(handler, path, generate_sbom, output_path).await {
        Ok((stack_module, stack_zip)) => {
            println!("Built stack");
            let mut stack_module = stack_module;
            stack_module.revision = revision.map(str::to_string);
            stack_module.comment = Some(format!(
                "{}@{}: {}",
                whoami::username().unwrap_or_else(|_| "<unknown>".to_string()),
                whoami::hostname().unwrap_or_else(|_| "<unknown>".to_string()),
                comment.unwrap_or_else(|| "")
            ));
            match publish_stack(handler, version, track, stack_module, stack_zip).await {
                Ok(_) => {
                    println!("Published stack")
                }
                Err(ModuleError::ModuleVersionExists(version, error)) => {
                    if no_fail_on_exist {
                        println!(
                            "Stack version {} already exists: {}, but continuing due to --no-fail-on-exist exits with success",
                            version, error
                        );
                    } else {
                        error!("Stack already exists, exiting with error: {}", error);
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
            error!("Failed to build stack: {}", e);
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
    let mut all_stacks = Vec::new();

    for current_track in &tracks {
        let stacks = match fetch_all_latest_stacks(current_track).await {
            Ok(stacks) => stacks,
            Err(e) => {
                error!("Failed to list stacks for track {}: {}", current_track, e);
                std::process::exit(1);
            }
        };
        if stacks.is_empty() {
            continue;
        }
        all_stacks.extend(stacks);
    }

    if json {
        match serde_json::to_string_pretty(&all_stacks) {
            Ok(json_str) => println!("{}", json_str),
            Err(e) => {
                error!("Failed to serialize stacks to JSON: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    let mut printed_any = false;
    for current_track in &tracks {
        let stacks: Vec<_> = all_stacks
            .iter()
            .filter(|s| s.track == *current_track)
            .collect();
        if stacks.is_empty() {
            continue;
        }
        if printed_any {
            println!();
        }
        printed_any = true;
        let mut table = new_cli_table();
        let mut columns = vec![
            ("Stack", ColumnConstraint::LowerBoundary(Width::Fixed(24))),
            (
                "StackName",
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
        for entry in &stacks {
            let status = if entry.deprecated { "DEPR" } else { "ACTIVE" };
            let mut row = Vec::with_capacity(column_names.len());
            for name in &column_names {
                let cell = match *name {
                    "Stack" => Cell::new(&entry.module),
                    "StackName" => Cell::new(&entry.module_name),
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

pub async fn handle_get(stack: &str, version: &str, track: &str) {
    let stack = exit_on_none(
        exit_on_err(fetch_stack_version(track, stack, version).await),
        "Stack not found",
    );
    println!("{}", serde_json::to_string_pretty(&stack).unwrap());
    if stack.deprecated {
        eprintln!("\n⚠️  WARNING: This stack version is DEPRECATED");
        if let Some(msg) = &stack.deprecated_message {
            eprintln!("   Reason: {}", msg);
        }
    }
}

fn format_versions_json(versions: &[env_defs::ModuleResp]) -> String {
    match serde_json::to_string_pretty(versions) {
        Ok(json_str) => json_str,
        Err(e) => {
            error!("Failed to serialize stack versions to JSON: {}", e);
            std::process::exit(1);
        }
    }
}

pub async fn handle_versions(stack: &str, track: &str, include_deprecated: bool, json: bool) {
    let mut versions =
        exit_on_err(fetch_all_stack_versions(track, stack, include_deprecated).await);
    if versions.is_empty() {
        if json {
            println!("[]");
        } else {
            println!("No versions found for stack {} on track {}", stack, track);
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

pub async fn handle_deprecate(stack: &str, track: &str, version: &str, message: Option<&str>) {
    exit_on_err(do_deprecate_stack(stack, track, version, message).await);
    info!(
        "Stack {} version {} in track {} has been deprecated",
        stack, version, track
    );
}

#[derive(Args)]
pub struct StackPromoteArgs {
    /// Name of stack to promote, e.g simpleeksstack,
    stack: String,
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

pub async fn handle_promote(args: StackPromoteArgs) {
    if is_http_mode_enabled() {
        error!("Stack promote is not supported in HTTP mode");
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
    match promote_stack(
        handler,
        &args.stack,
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
                "Stack: {} {}@{} has been promoted to {}@{}",
                &args.stack, &args.from_version, &args.from_track, &to_version, &args.to_track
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
            module_name: "test-stack".to_string(),
            ..Default::default()
        }];
        let result = format_versions_json(&versions);
        let parsed: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert!(parsed.is_array());
        assert_eq!(parsed.as_array().unwrap().len(), 1);
        assert_eq!(parsed[0]["version"], "1.0.0");
    }
}
