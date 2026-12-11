# infraweave-tools

Agent tool registry for InfraWeave.

Each tool is intent-shaped (`debug_deployment`, `diff_module_versions`, ...) instead of a thin wrapper over a REST endpoint, and returns markdown-formatted summaries optimised for LLM consumption rather than raw API JSON.

The same registry is consumed by:

- [`infraweave-chat`](../infraweave-chat) - Bedrock / Anthropic / OpenAI tool use in the website chat backend.
- [`infraweave-mcp`](../infraweave-mcp) - stdio MCP server for IDE clients.

## Tools

| Name | Purpose |
|---|---|
| `list_modules` | Latest version of every published module, optionally filtered by track or name substring. Deprecated modules only with `include_deprecated`. Follows every page. |
| `describe_module` | Inputs, outputs, required providers for a specific module version. `include_deprecated` lets a deprecated version count as latest. |
| `diff_module_versions` | Added / removed / changed manifest fields between two versions. |
| `list_stacks` | Latest version of every published stack. Deprecated stacks only with `include_deprecated`. Follows every page. |
| `describe_stack` | Component modules + inputs/outputs of a stack. |
| `diff_stack_versions` | Added / removed / changed manifest fields between two stack versions. |
| `list_deployments` | Deployments in a project/region; optionally filter by module or failure state. Follows every page. |
| `debug_deployment` | Status + recent events + error text in one shot. |
| `list_projects` | Projects visible to the caller. |
| `get_deployment_logs` | Tail of the raw runner log for a job (follows the logs route to the end of the stream; last 120 lines). |
| `get_job_status` | Whether a job is running, and how it finished (status, exit code, stopped reason). |
| `list_change_records` | Plans and applies for a deployment, newest first, with the module version each ran against and whether each apply completed. A plan that belongs to an apply is not listed separately. |
| `describe_change_record` | One change in full: Terraform's plan/apply output (start and end), whether an apply completed, resource changes (addresses, actions, changed attribute paths) and variable names. |
| `get_deployment_history` | Deleted deployments and plan-only runs (`type=deleted` / `type=plans`), scanning up to five pages and saying when it stopped early. Not a timeline of a live deployment: use `list_change_records` for that. |
| `get_deployment_graph` | Upstream deployments plus the Terraform resource dependency graph of the latest job. Cannot show downstream dependents: the API does not expose them. |
| `list_policies` | Policies by policy environment (`default`, `stable`; not a deployment environment), each with the id `describe_policy` takes. |
| `describe_policy` | One policy: description, reference and rule data. |
| `list_providers` | Published Terraform providers and their versions. |
| `find_deployments` | Deployments across every project and region the token grants (the token-scoped fleet routes), filtered by module, deployment_id, project, region or failure state. |
| `find_module_usage` | Every deployment that uses a module, directly or pinned by a deployed stack version, with the module version in use; optionally only versions below a semver bound. |
| `read_module_file` | Source of one module or stack version: list its files, read one, or search every file for a string. |

Order matters: the registry is the head of the cached prompt prefix, so append new tools and never reorder (`registry_order_is_stable` guards this). Tool output is markdown, never raw JSON.

What reaches the model: structured `before`/`after` attribute values, variable values and graph state values are never forwarded (names, addresses and attribute paths only). Terraform's own plan/apply output and runner logs are passed through as Terraform prints them, so they contain every attribute value Terraform does not mark sensitive; Terraform masks sensitive values itself.

Add a new tool by creating it under [`src/tools/`](src/tools), implementing `Tool`, and registering it in [`src/tools/mod.rs`](src/tools/mod.rs).

## Library usage

```rust
use infraweave_tools::{registry, ApiClient, ToolContext};
use serde_json::json;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Endpoint + bearer token are passed in explicitly - no file-based config.
    // The `infraweave-chat` backend forwards the user's JWT here so that
    // existing project-level authorization in `internal-api` still applies.
    let api = ApiClient::new("http://127.0.0.1:9090", "local")?;
    let ctx = ToolContext::new(api).with_track("dev");

    let tools = registry();
    let tool = tools.iter().find(|t| t.def().name == "list_modules").unwrap();
    let output = tool.execute(&ctx, json!({})).await?;
    println!("{output}");
    Ok(())
}
```

## Running against a local API

Start the in-tree scaffold (DynamoDB Local + MinIO + LocalStack via Docker, JWT auth disabled) - see [`internal-api/README.md`](../internal-api/README.md):

```bash
PORT=9090 cargo run -p internal-api --features local --bin internal-api-scaffold
```

Then point `ApiClient::new` at `http://127.0.0.1:9090` with any token (the scaffold sets `INFRAWEAVE_SKIP_AUTH=true`).
