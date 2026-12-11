// Azure Functions Custom Handler - Simple HTTP server for Azure Functions
use env_common::interface::initialize_project_id_and_region;
use env_common::telemetry;
use internal_api::{http_router, runtime, CloudRuntime};
use std::net::SocketAddr;
use tokio::net::TcpListener;
use tower_http::trace::TraceLayer;

use axum::extract::Request;
use axum::middleware::{self, Next};
use axum::response::Response;

async fn normalize_azure_headers(mut req: Request, next: Next) -> Response {
    let headers = req.headers_mut();

    // 1. SECURITY: Remove any client-supplied internal auth headers to prevent spoofing.
    headers.remove("x-auth-user");
    headers.remove("x-infraweave-verified-claims");

    // 2. Extract Azure App Service Authentication Header
    // 'X-MS-CLIENT-PRINCIPAL-NAME' typically contains the user's email/login
    let azure_user = headers
        .get("X-MS-CLIENT-PRINCIPAL-NAME")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    if let Some(user) = azure_user {
        log::info!("Authenticated Azure user: {}", user);
        // 3. Inject as our standard internal header
        if let Ok(val) = axum::http::HeaderValue::from_str(&user) {
            headers.insert("x-auth-user", val);
        }
    }

    next.run(req).await
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    // Choose the crypto provider before anything sets up TLS, as every binary
    // does, rather than rely on rustls picking one from its enabled features.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    runtime::select_cloud(CloudRuntime::Azure);

    if let Err(e) = telemetry::init_tracing("internal-api-azure").await {
        eprintln!("Failed to initialize OpenTelemetry: {}", e);
        env_logger::init();
    }
    initialize_project_id_and_region().await;

    // Azure Functions forwards requests to the custom handler on this port
    let port = std::env::var("FUNCTIONS_CUSTOMHANDLER_PORT")
        .or_else(|_| std::env::var("PORT"))
        .unwrap_or_else(|_| "8080".to_string())
        .parse::<u16>()
        .expect("Invalid port number");

    let app = http_router::create_router()
        .layer(middleware::from_fn(normalize_azure_headers)) // Add normalization middleware
        .layer(TraceLayer::new_for_http());

    // Bind to 0.0.0.0 for Azure Functions (not 127.0.0.1)
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = TcpListener::bind(&addr).await?;

    log::info!(
        "Starting Azure Functions custom handler on 0.0.0.0:{}",
        port
    );
    println!("Azure Functions custom handler running on port {}", port);

    // Graceful shutdown exists so the tracer provider gets flushed below. The
    // root span of each request closes last and is still queued at exit; without
    // this the process is torn down with it undelivered, and Application Signals
    // derives a service's existence from those entry-point spans.
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;

    // Off the async worker: shutdown blocks until the batch processor drains,
    // and that processor runs on this runtime.
    let _ = tokio::task::spawn_blocking(telemetry::shutdown_tracing).await;

    served
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
