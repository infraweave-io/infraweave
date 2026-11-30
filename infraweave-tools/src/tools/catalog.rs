use anyhow::{Context, Result};
use async_trait::async_trait;
use env_defs::{PolicyResp, ProviderResp};
use serde_json::{json, Value};
use std::fmt::Write;

use super::common::{environment, opt_str};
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

pub struct ListPolicies;

#[async_trait]
impl Tool for ListPolicies {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "list_policies",
            description: "List the policies enforced in an environment. Use this when a \
                deployment was blocked by policy, or when the user asks what rules apply \
                before they deploy.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "environment_id": {
                        "type": "string",
                        "description": "Exact InfraWeave environment_id. Do not use a display name or conversational alias."
                    }
                }
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<String> {
        let environment = environment(&args, ctx)?;
        let mut policies: Vec<PolicyResp> = serde_json::from_value(
            ctx.api
                .get_json(&format!("/api/v1/policies/{}", segment(&environment)))
                .await?,
        )
        .context("could not parse policies")?;

        if policies.is_empty() {
            return Ok(format!("No policies enforced in `{environment}`."));
        }

        let total = policies.len();
        policies.truncate(MAX_LISTED);

        let mut out = format!("Found {total} policy/policies in `{environment}`:\n\n");
        if total > MAX_LISTED {
            let _ = writeln!(out, "_Showing the first {MAX_LISTED} of {total}._\n");
        }
        for p in &policies {
            let _ = writeln!(
                out,
                "- **{}** v{} - {}",
                p.policy_name,
                p.version,
                description_or_placeholder(&p.description)
            );
        }
        let _ = writeln!(
            out,
            "\nUse `describe_policy` with a policy_name and version for the full rule."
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
                    "policy_name": { "type": "string", "description": "Exact policy name." },
                    "version": { "type": "string", "description": "Exact policy version." },
                    "environment_id": {
                        "type": "string",
                        "description": "Exact InfraWeave environment_id. Do not use a display name or conversational alias."
                    }
                },
                "required": ["policy_name", "version"]
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<String> {
        let policy_name = opt_str(&args, "policy_name").context("`policy_name` is required")?;
        let version = opt_str(&args, "version").context("`version` is required")?;
        let environment = environment(&args, ctx)?;

        let path = format!(
            "/api/v1/policy/{}/{}/{}",
            segment(&environment),
            segment(policy_name),
            segment(version)
        );
        let Some(value) = ctx.api.get_optional(&path).await? else {
            return Ok(format!(
                "No policy `{policy_name}` v{version} in `{environment}`."
            ));
        };
        let policy: PolicyResp = serde_json::from_value(value).context("could not parse policy")?;

        let mut out = format!("## Policy `{}` v{}\n\n", policy.policy_name, policy.version);
        if !policy.description.is_empty() {
            let _ = writeln!(out, "{}\n", policy.description);
        }
        let _ = writeln!(out, "- **Environment:** `{}`", policy.environment);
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
