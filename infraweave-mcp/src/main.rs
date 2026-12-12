//! MCP server entry point.
//!
//! CRITICAL: MCP protocol uses stdio for JSON-RPC communication.
//! - stdout: ONLY for MCP JSON-RPC messages
//! - stderr: ALL logging, debug output
//!
//! Always use `eprintln!()` for logs, never `println!()`.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Choose the crypto provider before anything sets up TLS, as every binary
    // does, rather than rely on rustls picking one from its enabled features.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    infraweave_mcp::run().await
}
