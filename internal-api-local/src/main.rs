use env_common::interface::initialize_project_id_and_region;
use env_common::telemetry;
use internal_api::http_router;
use internal_api_local::{local_setup, provider_cache, registry_proxy, LOCAL_BYPASS};
use std::net::SocketAddr;
use tokio::net::TcpListener;
use tower_http::trace::TraceLayer;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    // Choose the crypto provider before anything sets up TLS, as every binary
    // does, rather than rely on rustls picking one from its enabled features.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    // Same tracing setup as the deployed binaries, so the TraceLayer spans below
    // are actually recorded and can be exported locally (e.g.
    // TELEMETRY_EXPORTER=otlp-http against a collector or Jaeger). Without an
    // exporter configured this is just logging, as before.
    if let Err(e) = telemetry::init_tracing("internal-api-local").await {
        eprintln!("Failed to initialize OpenTelemetry: {}", e);
        env_logger::init();
    }

    let _infra = if local_setup::local_infra_enabled() {
        match local_setup::start_local_infrastructure().await {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("Error starting local infrastructure: {:?}", e);
                return Err(std::io::Error::new(std::io::ErrorKind::Other, e));
            }
        }
    } else {
        println!(
            "LOCAL_INFRA not set; skipping embedded containers and using the \
             cloud resources from the environment. Auth verification stays bypassed."
        );
        None
    };

    initialize_project_id_and_region().await;

    let port = std::env::var("PORT")
        .unwrap_or_else(|_| "8080".to_string())
        .parse::<u16>()
        .expect("Invalid port number");

    // `local up --registry-proxy`: a module or stack version that only the
    // real registry has is copied in before a run, as the runner reads it
    // locally (a no-op unless enabled).
    internal_api::set_before_run_hook(before_run);

    let app = http_router::create_router_with_auth(LOCAL_BYPASS)
        // `local up --registry-proxy`: registry reads the local store can't
        // answer go to the real API (a no-op unless enabled).
        .layer(axum::middleware::from_fn(registry_proxy::middleware))
        .layer(TraceLayer::new_for_http());

    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = TcpListener::bind(&addr).await?;

    log::info!("Starting local HTTP server on http://0.0.0.0:{}", port);
    println!("Server running at http://0.0.0.0:{}", port);
    println!("\nExample requests:");
    println!("  curl http://127.0.0.1:{}/api/v1/modules", port);
    println!("  curl http://127.0.0.1:{}/api/v1/projects", port);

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

    println!("\nShutting down gracefully... (stopping containers)");
}

fn before_run(
    payload: &env_defs::ApiInfraPayload,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + '_>> {
    Box::pin(async move {
        registry_proxy::ensure_deployable(payload).await?;
        provider_cache::ensure_providers(payload).await
    })
}
