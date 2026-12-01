use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use env_defs::DeploymentResp;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fmt::Write;

use super::common::{
    environment, opt_str, project, region, utc_timestamp, validate_project_region,
};
use crate::{Tool, ToolContext, ToolDef};

const MAX_HISTORY: usize = 15;
const PAGE_SIZE: usize = 100;
const MAX_PAGES: usize = 5;
const MAX_EDGES: usize = 40;
const MAX_ERROR_CHARS: usize = 200;

/// What `GET /deployments/history` can return. It is not a per-deployment
/// timeline: `deleted` is deployments that no longer exist, and `plans` is
/// plan-only runs that never became a deployment.
const HISTORY_KINDS: [(&str, &str); 2] =
    [("deleted", "Deleted deployments"), ("plans", "Plan runs")];

pub struct GetDeploymentHistory;

#[async_trait]
impl Tool for GetDeploymentHistory {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "get_deployment_history",
            description: "Show deployments that no longer appear in `list_deployments`: \
                deployments that were deleted, and plan-only runs, each with its module \
                version, status, who initiated it and when, newest first. Use this for \
                'what was deleted' or 'what plans were run'. It is not a timeline of a \
                live deployment: for 'what changed' or 'when did this last work' use \
                `list_change_records`.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "description": "Optional: `deleted` or `plans`. Omit to get both."
                    },
                    "deployment_id": {
                        "type": "string",
                        "description": "Optional: only history for this exact deployment_id."
                    },
                    "environment_id": {
                        "type": "string",
                        "description": "Optional: only history in this exact InfraWeave environment_id. Not defaulted from the session: omit it to search every environment."
                    },
                    "project_id": {
                        "type": "string",
                        "description": "Exact InfraWeave project_id from list_projects. Do not use the project display name or account alias."
                    },
                    "region": {
                        "type": "string",
                        "description": "Exact configured cloud provider region id for the project. For AWS, use values like us-west-2 or eu-central-1; never broad aliases like us, eu, west, or production."
                    }
                }
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<String> {
        let kinds: Vec<(&str, &str)> = match opt_str(&args, "kind") {
            None => HISTORY_KINDS.to_vec(),
            Some(raw) => {
                let wanted = raw.to_lowercase();
                let found = HISTORY_KINDS.iter().find(|(k, _)| *k == wanted);
                vec![*found.ok_or_else(|| {
                    anyhow!(
                        "invalid `kind` `{raw}`. Use `deleted` or `plans`, or omit it for both."
                    )
                })?]
            }
        };
        let project = project(&args, ctx)?;
        let region = region(&args, ctx)?;
        validate_project_region(ctx, &project, &region).await?;
        let deployment_filter = opt_str(&args, "deployment_id");
        let environment_filter = opt_str(&args, "environment_id");

        let mut sections: Vec<HistorySection> = Vec::new();
        for (kind, title) in kinds {
            sections.push(
                scan_history(
                    ctx,
                    &project,
                    &region,
                    kind,
                    title,
                    environment_filter,
                    deployment_filter,
                )
                .await?,
            );
        }

        if sections.iter().all(|s| s.records.is_empty() && s.complete) {
            return Ok(format!(
                "No deployment history in `{project}` / `{region}`{}.",
                deployment_filter
                    .map(|f| format!(" for `{f}`"))
                    .unwrap_or_default()
            ));
        }

        let mut out = format!("## Deployment history in `{project}` / `{region}`\n\n");
        for section in &sections {
            let _ = writeln!(out, "### {}\n", section.title);
            if !section.complete {
                let _ = writeln!(
                    out,
                    "_Scanned {} records over {MAX_PAGES} pages and stopped; more exist, so \
                     this is not necessarily the most recent or the complete set._\n",
                    section.scanned
                );
            }
            if section.records.is_empty() {
                let subject = deployment_filter
                    .map(|f| format!(" for `{f}`"))
                    .unwrap_or_default();
                let _ = writeln!(
                    out,
                    "{}\n",
                    if section.complete {
                        "None.".to_string()
                    } else {
                        format!(
                            "None{subject} found in the records scanned (not necessarily none overall)."
                        )
                    }
                );
                continue;
            }
            if section.total > section.records.len() {
                let _ = writeln!(
                    out,
                    "_Showing the {} most recent of {} {}._\n",
                    section.records.len(),
                    section.total,
                    if deployment_filter.is_some() {
                        "matching"
                    } else {
                        "scanned"
                    }
                );
            }
            for d in &section.records {
                let _ = writeln!(
                    out,
                    "- `{}` - `{}` v{} - **{}** (environment_id: `{}`, by {}, {}){}",
                    d.deployment_id,
                    d.module,
                    d.module_version,
                    d.status,
                    d.environment,
                    d.initiated_by,
                    utc_timestamp(d.epoch),
                    if d.error_text.is_empty() {
                        String::new()
                    } else {
                        let snippet: String = d.error_text.chars().take(120).collect();
                        format!(" - {snippet}")
                    }
                );
            }
            out.push('\n');
        }
        Ok(out)
    }
}

struct HistorySection {
    title: &'static str,
    /// Newest first, capped at `MAX_HISTORY`.
    records: Vec<DeploymentResp>,
    /// Records that matched the filters, before the cap.
    total: usize,
    /// Records read from the API, before filtering.
    scanned: usize,
    /// Whether the scan reached the last page.
    complete: bool,
}

/// Read up to `MAX_PAGES` pages of one history kind.
///
/// The history queries read an index ordered by key, not time, and the server
/// applies its page limit before its own filter, so one page is neither the
/// newest records nor the whole set, and can be empty while more exist.
async fn scan_history(
    ctx: &ToolContext,
    project: &str,
    region: &str,
    kind: &str,
    title: &'static str,
    environment_filter: Option<&str>,
    deployment_filter: Option<&str>,
) -> Result<HistorySection> {
    let mut records: Vec<DeploymentResp> = Vec::new();
    let mut scanned = 0;
    let mut token: Option<String> = None;
    let mut complete = false;
    for _ in 0..MAX_PAGES {
        let mut path =
            format!("/api/v1/deployments/history/{project}/{region}?type={kind}&limit={PAGE_SIZE}");
        if let Some(env) = environment_filter {
            let _ = write!(path, "&environment={}", urlencoding::encode(env));
        }
        if let Some(t) = token.as_deref() {
            let _ = write!(path, "&next_token={}", urlencoding::encode(t));
        }
        let (body, next) = ctx.api.get_json_page(&path).await?;
        let page: Vec<DeploymentResp> =
            serde_json::from_value(body).context("could not parse deployment history")?;
        scanned += page.len();
        records.extend(
            page.into_iter()
                .filter(|d| deployment_filter.is_none_or(|id| d.deployment_id == id)),
        );
        match next {
            Some(t) if token.as_deref() != Some(t.as_str()) => token = Some(t),
            _ => {
                complete = true;
                break;
            }
        }
    }
    records.sort_by(|a, b| b.epoch.cmp(&a.epoch));
    let total = records.len();
    records.truncate(MAX_HISTORY);
    Ok(HistorySection {
        title,
        records,
        total,
        scanned,
        complete,
    })
}

pub struct GetDeploymentGraph;

#[async_trait]
impl Tool for GetDeploymentGraph {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "get_deployment_graph",
            description: "Show what a deployment depends on: the upstream deployments it \
                was deployed after, and the Terraform resource dependency graph of its \
                latest job. Use this to explain why one resource or deployment is affected \
                by another. It does not show which other deployments depend on this one.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "deployment_id": { "type": "string", "description": "Exact deployment_id." },
                    "environment_id": {
                        "type": "string",
                        "description": "Exact InfraWeave environment_id from a previous deployment result. Do not use a display name or conversational alias."
                    },
                    "project_id": {
                        "type": "string",
                        "description": "Exact InfraWeave project_id from list_projects. Do not use the project display name or account alias."
                    },
                    "region": {
                        "type": "string",
                        "description": "Exact configured cloud provider region id for the project. For AWS, use values like us-west-2 or eu-central-1; never broad aliases like us, eu, west, or production."
                    }
                },
                "required": ["deployment_id"]
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<String> {
        let deployment_id =
            opt_str(&args, "deployment_id").context("`deployment_id` is required")?;
        let environment = environment(&args, ctx)?;
        let project = project(&args, ctx)?;
        let region = region(&args, ctx)?;
        validate_project_region(ctx, &project, &region).await?;

        let dep_path =
            format!("/api/v1/deployment/{project}/{region}/{environment}/{deployment_id}");
        let Some(dep_value) = ctx.api.get_optional(&dep_path).await? else {
            return Ok(format!(
                "No deployment `{deployment_id}` found in `{project}` / `{region}` / `{environment}`."
            ));
        };
        let dep: DeploymentResp =
            serde_json::from_value(dep_value).context("could not parse deployment")?;

        let mut out =
            format!("## Dependencies of `{deployment_id}`\n\n### Depends on (deployments)\n\n");
        if dep.dependencies.is_empty() {
            out.push_str("None recorded.\n");
        }
        for upstream in &dep.dependencies {
            let _ = writeln!(
                out,
                "- `{}` (project_id: `{}`, region: `{}`, environment_id: `{}`)",
                upstream.deployment_id, upstream.project_id, upstream.region, upstream.environment
            );
        }

        out.push_str("\n### Resource dependencies\n\n");
        if dep.job_id.is_empty() {
            out.push_str(
                "_No job is recorded for this deployment yet, so there is no resource graph._\n",
            );
        } else {
            let graph_path = format!(
                "/api/v1/deployment_graph/{project}/{region}/{environment}/{deployment_id}?job_id={}&type=STATE",
                urlencoding::encode(&dep.job_id)
            );
            match ctx.api.get_json(&graph_path).await {
                Ok(graph) => render_resource_edges(&mut out, &graph),
                Err(e) => {
                    let reason: String = e.to_string().chars().take(MAX_ERROR_CHARS).collect();
                    let _ = writeln!(out, "_Resource graph unavailable: {reason}_");
                }
            }
        }

        out.push_str(
            "\n_Downstream dependents (deployments that depend on this one) are not available \
             from the API, so blast radius to other deployments cannot be assessed here._\n",
        );
        Ok(out)
    }
}

/// Render resource-to-resource edges only. The route returns every node with
/// its state `values`, which can hold secrets, so nothing but ids is read.
/// `source` is the dependency and `target` the dependent.
fn render_resource_edges(out: &mut String, graph: &Value) {
    let kinds: HashMap<&str, &str> = graph
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|n| {
            let id = n.get("id")?.as_str()?;
            let kind = n.get("data")?.get("type")?.as_str()?;
            Some((id, kind))
        })
        .collect();
    let is_resource = |id: &str| matches!(kinds.get(id), Some(&"resource") | Some(&"data"));

    let resources = kinds.values().filter(|k| **k == "resource").count();
    let edges: Vec<(&str, &str)> = graph
        .get("edges")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| Some((e.get("source")?.as_str()?, e.get("target")?.as_str()?)))
        .filter(|(source, target)| is_resource(source) && is_resource(target))
        .collect();

    if edges.is_empty() {
        let _ = writeln!(
            out,
            "{resources} resource(s), no dependencies between them."
        );
        return;
    }
    let _ = writeln!(
        out,
        "{resources} resource(s), {} dependency edge(s).\n",
        edges.len()
    );
    if edges.len() > MAX_EDGES {
        let _ = writeln!(
            out,
            "_Showing the first {MAX_EDGES} of {} edges._\n",
            edges.len()
        );
    }
    for (source, target) in edges.iter().take(MAX_EDGES) {
        let _ = writeln!(out, "- `{target}` depends on `{source}`");
    }
}
