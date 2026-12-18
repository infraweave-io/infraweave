use axum::body::Body;
use axum::http::Request;
use base64::{engine::general_purpose, Engine as _};
use env_common::interface::initialize_project_id_and_region;
use env_common::telemetry;
use internal_api::aws_handlers as handlers;
use internal_api::{http_router, runtime, CloudRuntime};
use lambda_runtime::{service_fn, Error, LambdaEvent};
use log::{debug, info, warn};
use serde_json::Value;
use subtle::ConstantTimeEq;
use tower_http::trace::TraceLayer;
use tracing::{instrument, Instrument, Span};

/// Added by the frontend CloudFront proxy to every request it forwards.
const ORIGIN_VERIFY_HEADER: &str = "x-origin-verify";

/// Whether the request came through the frontend CloudFront proxy (and its WAF).
/// Only checked when API_ORIGIN_VERIFY_SECRET is set.
fn is_origin_verified(payload: &Value) -> bool {
    match std::env::var("API_ORIGIN_VERIFY_SECRET") {
        Ok(secret) if !secret.is_empty() => origin_header_matches(payload, &secret),
        _ => true,
    }
}

fn origin_header_matches(payload: &Value, secret: &str) -> bool {
    payload
        .get("headers")
        .and_then(|h| h.as_object())
        .and_then(|h| {
            h.iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(ORIGIN_VERIFY_HEADER))
        })
        .and_then(|(_, value)| value.as_str())
        .is_some_and(|value| value.as_bytes().ct_eq(secret.as_bytes()).into())
}

// The service-entry span is `lambda_invocation` in main, which carries
// otel.kind and the adopted Lambda trace context; this is its child.
#[instrument(
    skip(event),
    fields(request_id, trace_id, user_id, http_method, http_path, event_type)
)]
async fn unified_handler(event: LambdaEvent<Value>) -> Result<Value, Error> {
    let (payload, context) = event.into_parts();

    // Record request ID for easy debugging in CloudWatch Logs Insights
    let span = Span::current();
    span.record("request_id", &context.request_id.as_str());

    // Record the X-Ray trace ID so log lines can be correlated with the
    // `x-trace-id` header returned to the CLI.
    if let Ok(amzn_trace) = std::env::var("_X_AMZN_TRACE_ID") {
        if let Some(root) = env_utils::otel_tracing::xray_root_trace_id(&amzn_trace) {
            span.record("trace_id", root);
        }
    }

    // Check if this is a direct invocation (has "event" field) or API Gateway request
    if let Some(event_type) = payload.get("event").and_then(|v| v.as_str()) {
        span.record("event_type", &event_type);
        // Direct Lambda invocation
        info!("Detected direct Lambda invocation: {}", event_type);

        let result = match event_type {
            "insert_db" => handlers::insert_db(&payload).await,
            "transact_write" => handlers::transact_write(&payload).await,
            "read_db" => handlers::read_db(&payload).await,
            "upload_file_base64" => handlers::upload_file_base64(&payload).await,
            "upload_file_url" => handlers::upload_file_url(&payload).await,
            "generate_presigned_url" => handlers::generate_presigned_url(&payload).await,
            "start_runner" => handlers::start_runner(&payload).await,
            "get_job_status" => handlers::get_job_status(&payload).await,
            "read_logs" => handlers::read_logs(&payload).await,
            "publish_notification" => handlers::publish_notification(&payload).await,
            "get_environment_variables" => handlers::get_environment_variables(&payload).await,
            _ => {
                warn!("Unknown event: {}", event_type);
                Err(anyhow::anyhow!("Unknown event: {}", event_type))
            }
        };

        return result.map_err(|e| Error::from(e.to_string()));
    }

    // This is an API Gateway HTTP request
    info!("Detected API Gateway HTTP request");

    // Extract HTTP request details from API Gateway event
    let http_method = payload
        .get("httpMethod")
        .or_else(|| {
            payload
                .get("requestContext")
                .and_then(|rc| rc.get("http"))
                .and_then(|h| h.get("method"))
        })
        .and_then(|v| v.as_str())
        .unwrap_or("GET");

    let path = payload
        .get("path")
        .or_else(|| payload.get("rawPath"))
        .and_then(|v| v.as_str())
        .unwrap_or("/");
    let is_token_route = path == "/api/v1/auth/token";
    // Auth routes return bearer/refresh tokens; never write their bodies to logs.
    let redact_response_body = path.starts_with("/api/v1/auth/");

    // Build full URI with query string parameters
    let uri = if let Some(query_params) = payload
        .get("queryStringParameters")
        .and_then(|v| v.as_object())
    {
        let query_string: Vec<String> = query_params
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|val| format!("{}={}", k, val)))
            .collect();
        if !query_string.is_empty() {
            format!("{}?{}", path, query_string.join("&"))
        } else {
            path.to_string()
        }
    } else {
        path.to_string()
    };

    info!("HTTP {} {}", http_method, uri);

    // Record HTTP context in span for debugging
    let span = Span::current();
    span.record("http_method", &http_method);
    span.record("http_path", &uri.as_str());

    if !is_origin_verified(&payload) {
        warn!(
            "Rejecting {} {}: missing or invalid {} header",
            http_method, path, ORIGIN_VERIFY_HEADER
        );
        return Ok(serde_json::json!({
            "statusCode": 403,
            "headers": { "content-type": "application/json" },
            "body": r#"{"error":"Forbidden"}"#,
            "isBase64Encoded": false
        }));
    }

    // Build Axum request
    let mut request_builder = Request::builder().method(http_method).uri(&uri);

    // Add headers if present
    if let Some(headers) = payload.get("headers").and_then(|h| h.as_object()) {
        for (key, value) in headers {
            // SECURITY: Do not allow client to inject internal auth headers.
            // The origin secret has been checked; keep it out of handlers and logs.
            if key.eq_ignore_ascii_case("x-auth-user")
                || key.eq_ignore_ascii_case("x-infraweave-verified-claims")
                || key.eq_ignore_ascii_case("x-allowed-projects")
                || key.eq_ignore_ascii_case(ORIGIN_VERIFY_HEADER)
            {
                continue;
            }
            if let Some(val_str) = value.as_str() {
                request_builder = request_builder.header(key.as_str(), val_str);
            }
        }
    }

    // Try to extract user identity from API Gateway context
    if let Some(request_context) = payload.get("requestContext") {
        // Debug: Log the full request context for IAM troubleshooting
        debug!(
            "Request context: {}",
            serde_json::to_string_pretty(request_context).unwrap_or_else(|_| "{}".to_string())
        );

        // First try JWT claims (for IdP-authenticated requests)
        let (maybe_user, maybe_allowed_projects, maybe_claims) = request_context
            .get("authorizer")
            .map(|auth| {
                // Handle both direct claims and nested jwt.claims
                let claims = if let Some(c) = auth.get("claims") {
                    Some(c)
                } else if let Some(jwt) = auth.get("jwt") {
                    jwt.get("claims")
                } else {
                    None
                };

                let user = claims.and_then(|c| {
                    // Try configured username claims in order (configurable via AUTH_USERNAME_CLAIMS)
                    let username_keys = internal_api::auth_handler::username_claim_keys();
                    for key in &username_keys {
                        if let Some(val) = c.get(key.as_str()).and_then(|v| v.as_str()) {
                            return Some(val);
                        }
                    }
                    None
                });

                let allowed_projects = claims.and_then(|c| {
                    // Extract allowed_projects claim (configurable via AUTH_ALLOWED_PROJECTS_CLAIM)
                    let claim_key = internal_api::auth_handler::allowed_projects_claim_key();
                    c.get(&claim_key).and_then(|v| v.as_str())
                });

                (user, allowed_projects, claims.cloned())
            })
            .unwrap_or((None, None, None));

        if let Some(user) = maybe_user {
            info!("Authenticated user (JWT): {}", user);
            request_builder = request_builder.header("x-auth-user", user);

            // Record user ID in span for debugging
            span.record("user_id", &user);

            // Add allowed_projects header if present in JWT claims
            if let Some(allowed_projects) = maybe_allowed_projects {
                info!(
                    "Adding allowed_projects from JWT claims: {}",
                    allowed_projects
                );
                request_builder = request_builder.header("x-allowed-projects", allowed_projects);
            }

            if let Some(claims) = maybe_claims {
                let claims_json = serde_json::to_vec(&claims)
                    .map_err(|e| Error::from(format!("Failed to serialize JWT claims: {}", e)))?;
                request_builder = request_builder.header(
                    "x-infraweave-verified-claims",
                    general_purpose::URL_SAFE_NO_PAD.encode(claims_json),
                );
            }
        } else if is_token_route {
            // Try IAM authentication (for IAM-signed requests to token bridge)
            // IAM auth info is in requestContext.authorizer.iam
            if let Some(authorizer) = request_context.get("authorizer") {
                if let Some(iam) = authorizer.get("iam") {
                    info!(
                        "IAM object: {}",
                        serde_json::to_string_pretty(iam).unwrap_or_else(|_| "{}".to_string())
                    );

                    let iam_user = iam
                        .get("userArn")
                        .or_else(|| iam.get("userId"))
                        .and_then(|v| v.as_str());

                    if let Some(user) = iam_user {
                        info!("Authenticated user (IAM): {}", user);
                        request_builder = request_builder.header("x-auth-user", user);
                        span.record("user_id", &user);
                    } else {
                        warn!("No user identity found in IAM authorizer");
                        warn!(
                            "Available IAM keys: {:?}",
                            iam.as_object().map(|o| o.keys().collect::<Vec<_>>())
                        );
                    }
                } else {
                    warn!("No IAM object found in authorizer");
                }
            } else {
                warn!("No authorizer found in request context");
            }
        } else {
            debug!(
                "Skipping IAM auth fallback for non-token route {}; IAM auth is only accepted for /api/v1/auth/token",
                path
            );
        }
    }

    // Add body if present
    let body = if let Some(body_str) = payload.get("body").and_then(|b| b.as_str()) {
        Body::from(body_str.to_string())
    } else {
        Body::empty()
    };

    let axum_request = request_builder.body(body).map_err(|e| {
        warn!("Failed to build request: {}", e);
        Error::from(format!("Failed to build request: {}", e))
    })?;

    // Process with Axum router
    let router = http_router::create_router().layer(TraceLayer::new_for_http());

    use tower::ServiceExt;
    let axum_response = match router.oneshot(axum_request).await {
        Ok(response) => response,
        Err(e) => {
            warn!("Router error: {:?}", e);
            return Err(Error::from(format!("Router error: {:?}", e)));
        }
    };

    info!("Got response with status: {}", axum_response.status());

    // Convert Axum response to API Gateway format
    let (parts, axum_body) = axum_response.into_parts();
    let body_bytes = axum::body::to_bytes(axum_body, usize::MAX)
        .await
        .map_err(|e| {
            warn!("Failed to read response body: {}", e);
            Error::from(format!("Failed to read response body: {}", e))
        })?;

    // Check Content-Type to determine if we should base64 encode
    let content_type = parts
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let content_encoding = parts
        .headers
        .get("content-encoding")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let is_binary = (content_type.starts_with("application/")
        && !content_type.starts_with("application/json"))
        || content_type.starts_with("binary/")
        || !content_encoding.is_empty();

    let (response_body, is_base64_encoded) = if is_binary {
        let b64 = general_purpose::STANDARD.encode(&body_bytes);
        info!(
            "Binary/Compressed response (Content-Type: {}, Encoding: {}). Raw size: {} bytes. Base64 size: {}",
            content_type,
            content_encoding,
            body_bytes.len(),
            b64.len()
        );
        (b64, true)
    } else {
        let text = String::from_utf8_lossy(&body_bytes).to_string();
        info!(
            "Text response (Content-Type: {}). Length: {}. Body: {}",
            content_type,
            text.len(),
            if redact_response_body {
                "<redacted>"
            } else {
                text.as_str()
            }
        );
        (text, false)
    };

    // Build API Gateway response format
    let mut headers_map = serde_json::Map::new();
    for (key, value) in parts.headers.iter() {
        if let Ok(val_str) = value.to_str() {
            headers_map.insert(key.to_string(), Value::String(val_str.to_string()));
        }
    }

    // Add trace ID to response headers for authenticated requests only
    // Check if request was authenticated by looking at the request context
    let is_authenticated = payload
        .get("requestContext")
        .and_then(|rc| rc.get("authorizer"))
        .is_some();

    info!("Auth check: is_authenticated={}", is_authenticated);

    if is_authenticated {
        if let Ok(trace_id) = std::env::var("_X_AMZN_TRACE_ID") {
            if let Some(id) = env_utils::otel_tracing::xray_root_trace_id(&trace_id) {
                headers_map.insert("X-Trace-Id".to_string(), Value::String(id.to_string()));
            }
        }
    } else {
        info!("Skipping X-Trace-Id header - request not authenticated");
    }

    let api_gateway_response = serde_json::json!({
        "statusCode": parts.status.as_u16(),
        "headers": headers_map,
        "body": response_body,
        "isBase64Encoded": is_base64_encoded
    });

    info!("Returning API Gateway response");
    Ok(api_gateway_response)
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    // Choose the crypto provider before anything sets up TLS, as every binary
    // does, rather than rely on rustls picking one from its enabled features.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    runtime::select_cloud(CloudRuntime::Aws);

    // The Lambda executable is named `bootstrap`, which says nothing about the caller.
    env_utils::set_http_user_agent_package("internal-api");

    // Initialize OTEL tracing first
    if let Err(e) = telemetry::init_tracing("internal-api").await {
        eprintln!("Failed to initialize OpenTelemetry: {}", e);
        // Fall back to env_logger if OTEL init fails
        env_logger::init();
    }

    initialize_project_id_and_region().await;
    handlers::ensure_access_roles_configured().map_err(|e| Error::from(e.to_string()))?;

    info!(
        "Starting unified internal-api Lambda handler (supports both direct invocation and HTTP)"
    );

    let result = lambda_runtime::run(service_fn(|event| async move {
        // Join the trace Lambda already started for this invocation, instead of
        // beginning a separate one. Lambda's built-in active tracing records the
        // invocation under its own trace id; without adopting it here, one
        // request produces two unrelated traces that cannot be lined up.
        //
        // This has to wrap the handler rather than live on its #[instrument]:
        // a span's parent is fixed when the span is created, so it must be set
        // before the instrumented span exists.
        let root = tracing::info_span!("lambda_invocation", otel.kind = "server");
        if let Ok(header) = std::env::var("_X_AMZN_TRACE_ID") {
            env_utils::otel_tracing::set_span_parent_from_xray_header(&root, &header);
        }

        let response = unified_handler(event).instrument(root).await;
        // Flush this invocation's spans to the in-image collector before the
        // Lambda execution environment freezes, otherwise they never reach
        // X-Ray and there's no `api` segment for downstream traces to join.
        //
        // Must run off the async worker: force_flush blocks the calling thread
        // until the batch processor drains, and that processor runs on this
        // same runtime. Calling it inline deadlocks outright on a
        // current-thread runtime and starves a worker on a multi-threaded one.
        let _ = tokio::task::spawn_blocking(telemetry::force_flush_tracing).await;
        response
    }))
    .await;

    // Shutdown tracing gracefully. Blocking, so off the async worker for the
    // same reason as the per-invocation flush above.
    let _ = tokio::task::spawn_blocking(telemetry::shutdown_tracing).await;

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn origin_header_must_match_secret() {
        let with = |value: &str| json!({ "headers": { "x-origin-verify": value } });
        assert!(origin_header_matches(&with("s3cret"), "s3cret"));
        assert!(!origin_header_matches(&with("s3cre"), "s3cret"));
        assert!(!origin_header_matches(&with(""), "s3cret"));
        assert!(!origin_header_matches(&json!({ "headers": {} }), "s3cret"));
        assert!(!origin_header_matches(&json!({}), "s3cret"));
    }

    #[test]
    fn origin_header_name_is_case_insensitive() {
        let payload = json!({ "headers": { "X-Origin-Verify": "s3cret" } });
        assert!(origin_header_matches(&payload, "s3cret"));
    }
}
