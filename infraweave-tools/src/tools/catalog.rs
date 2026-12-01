use anyhow::{Context, Result};
use async_trait::async_trait;
use env_defs::{PolicyResp, ProviderResp};
use serde_json::{json, Value};
use std::fmt::Write;

use super::common::opt_str;
use crate::{Tool, ToolContext, ToolDef};

const MAX_LISTED: usize = 50;
const MAX_RULE_DATA_CHARS: usize = 4000;

fn description_or_placeholder(description: &str) -> &str {
    if description.is_empty() {
        "(no description)"
    } else {
        description
    }
}

/// `{environment}`, `{policy_name}` and `{version}` are single path segments in
/// the policy routes, and environment ids are namespaced (`aws/prod`), so each
/// must be percent-encoded or the router splits it.
fn segment(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}

/// Policies are scoped by a *policy environment*, which is not a deployment
/// environment: `publish_policy` stores every policy under `default`, and the
/// runner evaluates policies from `stable`. A deployment environment such as
/// `cli/prod` matches nothing, and reads to the model as "no policies".
const POLICY_ENVIRONMENTS: [&str; 2] = ["default", "stable"];

const POLICY_ENVIRONMENT_DESCRIPTION: &str = "Optional policy scope - not a deployment \
    environment. Policies are published under `default` and evaluated from `stable`. \
    Omit to search both.";

fn policy_environments(args: &Value) -> Vec<String> {
    match opt_str(args, "policy_environment") {
        Some(env) => vec![env.to_string()],
        None => POLICY_ENVIRONMENTS.iter().map(|e| e.to_string()).collect(),
    }
}

fn quoted(environments: &[String]) -> String {
    environments
        .iter()
        .map(|e| format!("`{e}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub struct ListPolicies;

#[async_trait]
impl Tool for ListPolicies {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "list_policies",
            description: "List the policies available to InfraWeave, grouped by policy \
                environment. Use this when a deployment was blocked by policy, or when the \
                user asks what rules apply before they deploy. The id shown for each \
                policy is what `describe_policy` takes as `policy_name`.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "policy_environment": {
                        "type": "string",
                        "description": POLICY_ENVIRONMENT_DESCRIPTION
                    }
                }
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<String> {
        let environments = policy_environments(&args);
        let mut sections: Vec<(String, Vec<PolicyResp>)> = Vec::new();
        for env in &environments {
            let policies: Vec<PolicyResp> = serde_json::from_value(
                ctx.api
                    .get_json(&format!("/api/v1/policies/{}", segment(env)))
                    .await?,
            )
            .context("could not parse policies")?;
            sections.push((env.clone(), policies));
        }

        let total: usize = sections.iter().map(|(_, p)| p.len()).sum();
        if total == 0 {
            return Ok(format!(
                "No policies found in policy environment(s) {}.",
                quoted(&environments)
            ));
        }

        let mut out = format!("Found {total} policy/policies:\n\n");
        if total > MAX_LISTED {
            let _ = writeln!(out, "_Showing the first {MAX_LISTED} of {total}._\n");
        }
        let mut remaining = MAX_LISTED;
        for (env, policies) in &sections {
            if policies.is_empty() || remaining == 0 {
                continue;
            }
            let _ = writeln!(out, "### Policy environment `{env}`\n");
            for p in policies.iter().take(remaining) {
                let name = if p.policy_name == p.policy {
                    String::new()
                } else {
                    format!(" (name: {})", p.policy_name)
                };
                let _ = writeln!(
                    out,
                    "- `{}` v{}{name} - {}",
                    p.policy,
                    p.version,
                    description_or_placeholder(&p.description)
                );
            }
            remaining = remaining.saturating_sub(policies.len());
            out.push('\n');
        }
        let _ = writeln!(
            out,
            "Use `describe_policy` with a policy id and version for the full rule."
        );
        Ok(out)
    }
}

pub struct DescribePolicy;

#[async_trait]
impl Tool for DescribePolicy {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "describe_policy",
            description: "Read one policy in full, including its rule data and reference \
                documentation. Use this to explain exactly why a policy blocked a \
                deployment and what would satisfy it.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "policy_name": {
                        "type": "string",
                        "description": "Exact policy id, as shown by list_policies."
                    },
                    "version": { "type": "string", "description": "Exact policy version." },
                    "policy_environment": {
                        "type": "string",
                        "description": POLICY_ENVIRONMENT_DESCRIPTION
                    }
                },
                "required": ["policy_name", "version"]
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<String> {
        let policy_name = opt_str(&args, "policy_name").context("`policy_name` is required")?;
        let version = opt_str(&args, "version").context("`version` is required")?;
        let environments = policy_environments(&args);

        let mut found: Option<(String, Value)> = None;
        for env in &environments {
            let path = format!(
                "/api/v1/policy/{}/{}/{}",
                segment(env),
                segment(policy_name),
                segment(version)
            );
            if let Some(value) = ctx.api.get_optional(&path).await? {
                found = Some((env.clone(), value));
                break;
            }
        }
        let Some((env, value)) = found else {
            return Ok(format!(
                "No policy `{policy_name}` v{version} in policy environment(s) {}.",
                quoted(&environments)
            ));
        };
        let policy: PolicyResp = serde_json::from_value(value).context("could not parse policy")?;

        let mut out = format!("## Policy `{}` v{}\n\n", policy.policy, policy.version);
        if !policy.description.is_empty() {
            let _ = writeln!(out, "{}\n", policy.description);
        }
        if policy.policy_name != policy.policy {
            let _ = writeln!(out, "- **Name:** {}", policy.policy_name);
        }
        let _ = writeln!(out, "- **Policy environment:** `{env}`");
        if !policy.reference.is_empty() {
            let _ = writeln!(out, "- **Reference:** {}", policy.reference);
        }
        if !policy.data.is_null() {
            let rendered = serde_json::to_string_pretty(&policy.data)
                .unwrap_or_else(|_| policy.data.to_string());
            let shown: String = rendered.chars().take(MAX_RULE_DATA_CHARS).collect();
            let _ = writeln!(out, "\n### Rule data\n```json\n{shown}\n```");
            if rendered.chars().count() > MAX_RULE_DATA_CHARS {
                let _ = writeln!(out, "_Rule data truncated._");
            }
        }
        Ok(out)
    }
}

pub struct ListProviders;

#[async_trait]
impl Tool for ListProviders {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "list_providers",
            description: "List the Terraform providers published to InfraWeave with their \
                versions. Use this when a failure looks provider-related, or when the user \
                asks which provider version is in play.",
            input_schema: json!({ "type": "object", "properties": {} }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, _args: Value) -> Result<String> {
        let mut providers: Vec<ProviderResp> =
            serde_json::from_value(ctx.api.get_json("/api/v1/providers").await?)
                .context("could not parse providers")?;

        if providers.is_empty() {
            return Ok("No providers published.".into());
        }

        let total = providers.len();
        providers.truncate(MAX_LISTED);

        let mut out = format!("Found {total} provider(s):\n\n");
        if total > MAX_LISTED {
            let _ = writeln!(out, "_Showing the first {MAX_LISTED} of {total}._\n");
        }
        for p in &providers {
            let _ = writeln!(
                out,
                "- **{}** v{} - {}",
                p.name,
                p.version,
                description_or_placeholder(&p.description)
            );
        }
        Ok(out)
    }
}
