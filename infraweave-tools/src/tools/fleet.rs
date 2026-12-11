//! Cross-project lookups over the token-scoped fleet routes: every deployment the
//! caller's token grants, without naming a project first.

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use env_defs::{DeploymentStatus, ProjectData};
use futures::{stream, StreamExt};
use semver::Version;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;

use super::common::{get_all_pages, opt_bool, opt_str, version_below, MAX_LIST_PAGES};
use crate::{Tool, ToolContext, ToolDef};

const MAX_ROWS: usize = 150;
const MAX_CONCURRENT_STACK_REQUESTS: usize = 6;

/// One row of the fleet routes, which return a summary projection rather than a
/// whole `DeploymentResp`.
#[derive(Clone)]
struct Row {
    deployment_id: String,
    project_id: String,
    region: String,
    environment: String,
    module: String,
    module_version: String,
    module_track: String,
    module_type: String,
    status: String,
    failed: bool,
    deleted: bool,
    has_drifted: bool,
}

impl Row {
    fn from_value(v: &Value) -> Self {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let status = v.get("status").cloned().unwrap_or(Value::Null);
        Self {
            deployment_id: s("deployment_id"),
            project_id: s("project_id"),
            region: s("region"),
            environment: s("environment"),
            module: s("module"),
            module_version: s("module_version"),
            module_track: s("module_track"),
            module_type: s("module_type"),
            status: status.as_str().unwrap_or("unknown").to_string(),
            failed: serde_json::from_value::<DeploymentStatus>(status)
                .map(|st| st.is_failure())
                .unwrap_or(false),
            deleted: flag(v, "deleted"),
            has_drifted: flag(v, "has_drifted"),
        }
    }

    fn is_stack(&self) -> bool {
        self.module_type == "stack"
    }

    fn location(&self) -> String {
        format!(
            "`{}` (project_id: `{}`, region: `{}`, environment_id: `{}`)",
            self.deployment_id, self.project_id, self.region, self.environment
        )
    }

    fn flags(&self) -> String {
        let mut f = String::new();
        if self.deleted {
            f.push_str(" - deleted");
        }
        if self.has_drifted {
            f.push_str(" - drift detected");
        }
        f
    }
}

/// A boolean the database may hold as a number (`deleted`, `has_drifted`).
fn flag(v: &Value, key: &str) -> bool {
    v.get(key)
        .map(|d| d.as_bool().unwrap_or(d.as_i64() == Some(1)))
        .unwrap_or(false)
}

/// Where a fleet tool looks.
struct Scope {
    regions: Vec<String>,
    /// Whether every page of `/api/v1/projects` was read, so `regions` is every
    /// region configured for a visible project.
    projects_complete: bool,
}

/// The regions to scan: the one asked for, checked against the configured ones, or
/// every region configured for any project the caller can see.
async fn scope(ctx: &ToolContext, args: &Value) -> Result<Scope> {
    // Paginated and filtered by token after each read, so a page can even be empty.
    let (rows, projects_complete) = get_all_pages(ctx, "/api/v1/projects").await?;
    let projects: Vec<ProjectData> = serde_json::from_value(Value::Array(rows))?;
    let known: BTreeSet<String> = projects
        .into_iter()
        .flat_map(|p| p.regions.into_iter())
        .collect();
    let regions = match opt_str(args, "region") {
        Some(r) if known.contains(r) => vec![r.to_string()],
        // Unread project pages may configure it, so it cannot be ruled out.
        Some(r) if !projects_complete => vec![r.to_string()],
        Some(r) => {
            return Err(anyhow!(
                "invalid region `{r}`. Use one of the configured cloud provider region ids: {}",
                known.into_iter().collect::<Vec<_>>().join(", ")
            ))
        }
        None if known.is_empty() => {
            return Err(anyhow!("no regions are configured for any visible project"))
        }
        None => known.into_iter().collect(),
    };
    Ok(Scope {
        regions,
        projects_complete,
    })
}

/// Every deployment in `region` the token grants, or only those of `module`.
async fn fetch_region(
    ctx: &ToolContext,
    region: &str,
    module: Option<&str>,
    include_deleted: bool,
) -> Result<(Vec<Row>, bool)> {
    let mut path = match module {
        Some(m) => format!(
            "/api/v1/deployments/module/{region}/{}",
            urlencoding::encode(m)
        ),
        None => format!("/api/v1/fleet/deployments/{region}"),
    };
    if include_deleted {
        path.push_str("?include_deleted=true");
    }
    let (rows, complete) = get_all_pages(ctx, &path).await?;
    Ok((rows.iter().map(Row::from_value).collect(), complete))
}

fn coverage_note(scope: &Scope, incomplete: &[String]) -> String {
    let mut out = format!(
        "_Searched region(s): {}. Only projects your token grants are included._\n",
        scope.regions.join(", ")
    );
    if !scope.projects_complete {
        let _ = writeln!(
            out,
            "_Stopped after {MAX_LIST_PAGES} pages of projects; regions configured only for \
             the unread projects were not searched._"
        );
    }
    if !incomplete.is_empty() {
        let _ = writeln!(
            out,
            "_Stopped after {MAX_LIST_PAGES} pages in {}; results there are incomplete._",
            incomplete.join(", ")
        );
    }
    out
}

pub struct FindDeployments;

#[async_trait]
impl Tool for FindDeployments {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "find_deployments",
            description: "Find deployments across every project and region the caller can see, \
                without knowing the project first. Filter by module or stack name, exact \
                deployment_id (e.g. from an INFRAWEAVE_DEPLOYMENT_ID resource tag), project, \
                region, or failure state. Use this for fleet-wide questions like 'where is module \
                X deployed' or 'which project is deployment Y in'; use `list_deployments` when \
                the project and region are already known.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "module": { "type": "string", "description": "Optional: only deployments of this module or stack (exact name). A stack deployment is listed under the stack's name, not its component modules; use `find_module_usage` for those." },
                    "deployment_id": { "type": "string", "description": "Optional: only this exact deployment_id." },
                    "project_id": { "type": "string", "description": "Optional: only this exact project_id." },
                    "region": { "type": "string", "description": "Optional: only this exact region id. Omit to search every configured region." },
                    "failures_only": { "type": "boolean", "description": "Optional: only deployments in a failure state." },
                    "include_deleted": { "type": "boolean", "description": "Optional: include deleted deployments." }
                }
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<String> {
        let scope = scope(ctx, &args).await?;
        let module = opt_str(&args, "module");
        let deployment_id = opt_str(&args, "deployment_id");
        let project_id = opt_str(&args, "project_id");
        let failures_only = opt_bool(&args, "failures_only");
        let include_deleted = opt_bool(&args, "include_deleted");

        let mut matched: Vec<Row> = Vec::new();
        let mut incomplete: Vec<String> = Vec::new();
        for region in &scope.regions {
            let (rows, complete) = fetch_region(ctx, region, module, include_deleted).await?;
            if !complete {
                incomplete.push(region.clone());
            }
            matched.extend(rows.into_iter().filter(|r| {
                deployment_id.is_none_or(|id| r.deployment_id == id)
                    && project_id.is_none_or(|p| r.project_id == p)
                    && (!failures_only || r.failed)
            }));
        }
        matched.sort_by(|a, b| {
            (&a.project_id, &a.region, &a.environment, &a.deployment_id).cmp(&(
                &b.project_id,
                &b.region,
                &b.environment,
                &b.deployment_id,
            ))
        });

        let mut out = if matched.is_empty() {
            "No deployments matched.\n\n".to_string()
        } else {
            format!("Found {} deployment(s):\n\n", matched.len())
        };
        for r in matched.iter().take(MAX_ROWS) {
            let _ = writeln!(
                out,
                "- {} - {} `{}` v{} (track: {}) - **{}**{}",
                r.location(),
                if r.is_stack() { "stack" } else { "module" },
                r.module,
                r.module_version,
                r.module_track,
                r.status,
                r.flags()
            );
        }
        if matched.len() > MAX_ROWS {
            let _ = writeln!(
                out,
                "\n_Showing the first {MAX_ROWS} of {}; narrow by module, project or region._",
                matched.len()
            );
        }
        out.push('\n');
        out.push_str(&coverage_note(&scope, &incomplete));
        Ok(out)
    }
}

pub struct FindModuleUsage;

/// A deployment that uses the module, directly or as a component of a stack.
struct Use {
    row: Row,
    /// The module version in use: the deployment's own, or the one the stack pins.
    version: String,
    /// `(stack, stack version)` when the module comes from a stack.
    via: Option<(String, String)>,
}

type StackKey = (String, String, String);

#[async_trait]
impl Tool for FindModuleUsage {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "find_module_usage",
            description: "Find every deployment that uses a module, across all projects and \
                regions the caller can see: deployments of the module itself, and deployments \
                of stacks whose deployed version pins it, with the module version each one \
                ends up running. Optionally only versions below a bound. Use this for 'who \
                still uses module X', 'which deployments run X older than 7.0.0', or to find \
                the teams that must upgrade.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "module": { "type": "string", "description": "Exact module name." },
                    "below_version": { "type": "string", "description": "Optional semver bound: only uses of versions strictly below it (pre-releases count as below their release). Uses whose version is not semver are always kept." },
                    "region": { "type": "string", "description": "Optional: only this exact region id. Omit to search every configured region." },
                    "include_deleted": { "type": "boolean", "description": "Optional: include deleted deployments." }
                },
                "required": ["module"]
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<String> {
        let module = opt_str(&args, "module").context("`module` is required")?;
        let below = opt_str(&args, "below_version");
        if let Some(b) = below {
            Version::parse(b)
                .map_err(|e| anyhow!("`below_version` `{b}` is not a semver version: {e}"))?;
        }
        let include_deleted = opt_bool(&args, "include_deleted");
        let scope = scope(ctx, &args).await?;

        // One fleet read per region serves both the direct deployments and the stack
        // deployments that might contain the module.
        let mut direct: Vec<Row> = Vec::new();
        let mut stack_rows: Vec<Row> = Vec::new();
        let mut incomplete: Vec<String> = Vec::new();
        for region in &scope.regions {
            let (rows, complete) = fetch_region(ctx, region, None, include_deleted).await?;
            if !complete {
                incomplete.push(region.clone());
            }
            for r in rows {
                if r.module == module {
                    direct.push(r);
                } else if r.is_stack() {
                    stack_rows.push(r);
                }
            }
        }

        let keys: BTreeSet<StackKey> = stack_rows
            .iter()
            .map(|r| {
                (
                    r.module_track.clone(),
                    r.module.clone(),
                    r.module_version.clone(),
                )
            })
            .collect();
        let compositions: HashMap<StackKey, Option<Vec<(String, String)>>> = stream::iter(keys)
            .map(|key| async move {
                let pins = stack_pins(ctx, &key).await;
                (key, pins)
            })
            .buffer_unordered(MAX_CONCURRENT_STACK_REQUESTS)
            .collect()
            .await;

        let mut uses: Vec<Use> = direct
            .into_iter()
            .map(|row| Use {
                version: row.module_version.clone(),
                row,
                via: None,
            })
            .collect();
        let mut unreadable: BTreeSet<String> = BTreeSet::new();
        for row in stack_rows {
            let key = (
                row.module_track.clone(),
                row.module.clone(),
                row.module_version.clone(),
            );
            match compositions.get(&key) {
                Some(Some(pins)) => {
                    for (component, version) in pins {
                        if component == module {
                            uses.push(Use {
                                row: row.clone(),
                                version: version.clone(),
                                via: Some((row.module.clone(), row.module_version.clone())),
                            });
                        }
                    }
                }
                _ => {
                    unreadable.insert(format!("`{}` v{} (track: {})", key.1, key.2, key.0));
                }
            }
        }
        if let Some(b) = below {
            uses.retain(|u| version_below(&u.version, b));
        }
        uses.sort_by(|a, b| {
            (
                &a.row.project_id,
                &a.row.region,
                &a.row.environment,
                &a.row.deployment_id,
            )
                .cmp(&(
                    &b.row.project_id,
                    &b.row.region,
                    &b.row.environment,
                    &b.row.deployment_id,
                ))
        });

        let bound = below.map(|b| format!(" below {b}")).unwrap_or_default();
        let mut out = format!("## Uses of module `{module}`{bound}\n\n");
        if uses.is_empty() {
            out.push_str("No deployments use it.\n\n");
        } else {
            let mut by_version: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
            for u in &uses {
                let e = by_version.entry(u.version.as_str()).or_default();
                if u.via.is_some() {
                    e.1 += 1;
                } else {
                    e.0 += 1;
                }
            }
            let _ = writeln!(out, "{} deployment(s) by module version:", uses.len());
            for (v, (d, s)) in &by_version {
                let _ = writeln!(out, "- v{v}: {d} direct, {s} via a stack");
            }
            out.push_str("\n### Deployments\n");
            for u in uses.iter().take(MAX_ROWS) {
                let via = match &u.via {
                    Some((stack, sv)) => format!("via stack `{stack}` v{sv}"),
                    None => "direct".to_string(),
                };
                let _ = writeln!(
                    out,
                    "- {} - `{module}` v{} ({via}) - **{}**{}",
                    u.row.location(),
                    u.version,
                    u.row.status,
                    u.row.flags()
                );
            }
            if uses.len() > MAX_ROWS {
                let _ = writeln!(
                    out,
                    "\n_Showing the first {MAX_ROWS} of {}; narrow by region or version._",
                    uses.len()
                );
            }
            out.push('\n');
        }
        if !unreadable.is_empty() {
            let _ = writeln!(
                out,
                "_Could not read the composition of {} deployed stack version(s), so their \
                 deployments are not counted: {}._\n",
                unreadable.len(),
                unreadable.into_iter().collect::<Vec<_>>().join(", ")
            );
        }
        out.push_str(&coverage_note(&scope, &incomplete));
        Ok(out)
    }
}

/// The `(module, version)` pairs a published stack version pins, or `None` when the
/// stack version cannot be read.
async fn stack_pins(
    ctx: &ToolContext,
    (track, name, version): &StackKey,
) -> Option<Vec<(String, String)>> {
    if track.is_empty() || name.is_empty() || version.is_empty() {
        return None;
    }
    let path = format!(
        "/api/v1/stack/{}/{}/{}",
        urlencoding::encode(track),
        urlencoding::encode(name),
        urlencoding::encode(version)
    );
    let stack = ctx.api.get_optional(&path).await.ok()??;
    let modules = stack.get("stack_data")?.get("modules")?.as_array()?;
    // One entry per claim, so a stack claiming a module twice at the same version
    // repeats the pair; counted once, as it is one use by the deployment.
    let pins: BTreeSet<(String, String)> = modules
        .iter()
        .filter_map(|m| {
            Some((
                m.get("module")?.as_str()?.to_string(),
                m.get("version")?.as_str()?.to_string(),
            ))
        })
        .collect();
    Some(pins.into_iter().collect())
}
