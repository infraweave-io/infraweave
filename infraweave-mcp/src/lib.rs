//! InfraWeave MCP server.
//!
//! Stdio MCP server that exposes the curated `infraweave-tools` registry to
//! IDE clients (Claude Desktop, VS Code, Cline, ...).
//!
//! Architecture (refactored from the OpenAPI auto-generation it used to do):
//!
//! ```text
//! IDE -- stdio JSON-RPC --> infraweave-mcp -- HTTPS+JWT --> internal-api
//! ```

use anyhow::{anyhow, Context, Result};
use infraweave_tools::{registry, ApiClient, TokenProvider, Tool, ToolContext};
use rmcp::{
    handler::server::ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        InitializeRequestParams, InitializeResult, ListToolsResult, PaginatedRequestParams,
        ProtocolVersion, ServerCapabilities, ServerConfig, Tool as McpTool, ToolAnnotations,
    },
    service::{RequestContext, RoleServer},
    ErrorData as McpError, ServiceExt,
};
use serde_json::Value;
use std::sync::Arc;

/// Run the MCP server on stdio. Blocks until the client disconnects.
pub async fn run() -> Result<()> {
    eprintln!("=== InfraWeave MCP Server ===");

    let api = build_api_client().await?;

    let mut tool_ctx = ToolContext::new(api);
    if let Ok(p) = std::env::var("INFRAWEAVE_DEFAULT_PROJECT") {
        tool_ctx = tool_ctx.with_project(p);
    }
    if let Ok(r) = std::env::var("INFRAWEAVE_DEFAULT_REGION") {
        tool_ctx = tool_ctx.with_region(r);
    }
    if let Ok(e) = std::env::var("INFRAWEAVE_DEFAULT_ENVIRONMENT") {
        tool_ctx = tool_ctx.with_environment(e);
    }
    if let Ok(t) = std::env::var("INFRAWEAVE_DEFAULT_TRACK") {
        tool_ctx = tool_ctx.with_track(t);
    }

    let tools = registry();
    eprintln!("[MCP] {} tools registered", tools.len());

    let handler = InfraWeaveServer { tool_ctx, tools };

    let transport = (tokio::io::stdin(), tokio::io::stdout());
    eprintln!("=== Server Ready ===");

    let running = handler
        .serve(transport)
        .await
        .map_err(|e| anyhow!("MCP server failed to start: {e}"))?;
    running
        .waiting()
        .await
        .map_err(|e| anyhow!("MCP server exited with error: {e}"))?;
    Ok(())
}

/// Build the API client from the same auth the CLI uses.
///
/// Order:
///   1. `INFRAWEAVE_API_ENDPOINT` + `INFRAWEAVE_TOKEN` env vars (for ad-hoc / CI use).
///      Sent as-is; never renewed.
///   2. `~/.infraweave/tokens.json` (written by `infraweave login`). The token
///      is read per request through `http_client`, which refreshes it when it
///      expires, so a long-running server outlives the token's lifetime.
///
/// The token is sent as a bearer to internal-api; project-level authorization
/// there is the single source of truth, so MCP doesn't validate it.
async fn build_api_client() -> Result<ApiClient> {
    if let (Ok(endpoint), Ok(token)) = (
        std::env::var("INFRAWEAVE_API_ENDPOINT"),
        std::env::var("INFRAWEAVE_TOKEN"),
    ) {
        eprintln!("[MCP] api endpoint: {endpoint}");
        return ApiClient::new(endpoint, token).context("could not build API client");
    }

    let endpoint = match std::env::var("INFRAWEAVE_API_ENDPOINT") {
        Ok(e) => e,
        Err(_) => {
            http_client::tokens::load_tokens()
                .await
                .context(
                    "no auth configured: run `infraweave login --api-endpoint <url>`, or set \
                     INFRAWEAVE_API_ENDPOINT + INFRAWEAVE_TOKEN env vars",
                )?
                .api_endpoint
        }
    };
    eprintln!("[MCP] api endpoint: {endpoint}");

    ApiClient::with_token_provider(endpoint, Arc::new(StoredLogin::default()))
        .context("could not build API client")
}

/// The CLI's stored login, renewed on expiry by `http_client`.
#[derive(Default)]
struct StoredLogin {
    /// Parallel tool calls would otherwise each refresh an expired token.
    lock: tokio::sync::Mutex<()>,
}

#[async_trait::async_trait]
impl TokenProvider for StoredLogin {
    async fn bearer_token(&self) -> Result<String> {
        let _guard = self.lock.lock().await;
        http_client::get_bearer_token().await
    }
}

struct InfraWeaveServer {
    tool_ctx: ToolContext,
    tools: Vec<Box<dyn Tool>>,
}

impl ServerHandler for InfraWeaveServer {
    fn get_info(&self) -> ServerConfig {
        // Tools only - the list is fixed at startup, so no `listChanged`.
        let capabilities = ServerCapabilities::builder().enable_tools().build();

        InitializeResult::new(capabilities)
            .with_protocol_version(ProtocolVersion::default())
            .with_server_info(
                Implementation::new("infraweave-mcp", env!("CARGO_PKG_VERSION"))
                    .with_title("InfraWeave"),
            )
            .with_instructions(
                "Curated tools for inspecting InfraWeave modules, stacks, deployments, and \
                 debugging deployment failures. Pass `project`, `region`, `environment`, or \
                 `track` arguments where required.",
            )
    }

    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, McpError> {
        if context.peer.peer_info().is_none() {
            context.peer.set_peer_info(request);
        }
        Ok(self.get_info())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let tools = self
            .tools
            .iter()
            .map(|t| {
                let def = t.def();
                // ToolDef.input_schema is a JSON object (`{"type":"object", ...}`).
                // rmcp wants it as a JsonObject (serde_json::Map<String, Value>).
                let schema = def.input_schema.as_object().cloned().unwrap_or_default();
                McpTool::new(def.name, def.description, schema).with_annotations(
                    // All current tools are read-only inspections - flag that so
                    // clients can surface them without confirmation prompts.
                    ToolAnnotations::new().read_only(true),
                )
            })
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let Some(tool) = self
            .tools
            .iter()
            .find(|t| t.def().name == request.name.as_ref())
        else {
            return Err(McpError::invalid_params(
                format!("unknown tool `{}`", request.name),
                None,
            ));
        };

        let args = request
            .arguments
            .map(Value::Object)
            .unwrap_or(Value::Object(Default::default()));

        let result = match tool.execute(&self.tool_ctx, args).await {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(e) => CallToolResult::error(vec![ContentBlock::text(format!("{e:#}"))]),
        };
        Ok(result.into())
    }
}
