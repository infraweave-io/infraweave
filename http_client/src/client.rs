use anyhow::{anyhow, Context, Result};
use env_defs::{ApiInfraPayloadWithVariables, DeploymentResp, ModuleResp, ProviderResp};
use log::info;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::api_error::ApiError;
use crate::ci_auth::{self, CiEnv};
use crate::tokens::{extract_jwt_expiration, load_tokens, store_tokens, AuthMethod, StoredTokens};

/// Sentinel token value used for unauthenticated local mode.
pub const LOCAL_TOKEN: &str = "local";

/// Maximum size of the request log before it is truncated, in bytes.
const REQUEST_LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// Append a request entry to ~/.infraweave/request-log. On non-2xx responses
/// also echo the trace id to stderr so failures are immediately visible
/// without grepping the file.
async fn log_trace_id(response: &reqwest::Response, method: &str, url: &str) {
    let trace_id = response
        .headers()
        .get("x-trace-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-");
    let status = response.status();

    if !status.is_success() {
        eprintln!("\x1b[90mTrace id: {}\x1b[0m", trace_id);
    }

    let line = format!(
        "{} {} {} {} {}\n",
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        method,
        status.as_u16(),
        trace_id,
        url
    );
    // Awaited, not detached: a short CLI run could otherwise exit before the
    // line is written.
    let _ = tokio::task::spawn_blocking(move || append_request_log(&line)).await;
}

/// Turn a non-2xx response into an [`ApiError`]; pass 2xx responses through.
/// This is the one place API failures become user-facing messages.
async fn error_for_status(response: reqwest::Response) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.text().await.unwrap_or_default();
    Err(ApiError::new(status.as_u16(), body).into())
}

fn append_request_log(line: &str) -> Result<()> {
    use std::io::Write;
    let path = env_utils::config_path::get_config_dir()?.join("request-log");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    // Cheap rotation: if the file has grown past the cap, drop it and start
    // a fresh one. We don't keep history — the goal is recent traceability,
    // not an audit log.
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > REQUEST_LOG_MAX_BYTES {
            let _ = std::fs::remove_file(&path);
        }
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    f.write_all(line.as_bytes())?;
    Ok(())
}

/// Env var holding the shared secret sent as `x-infraweave-ci`, which lets CI
/// runners outside the WAF IP allowlist (e.g. GitHub-hosted) reach the API.
pub const CI_HEADER_ENV: &str = "INFRAWEAVE_CI_HEADER";
const CI_HEADER_NAME: &str = "x-infraweave-ci";

/// Default headers for InfraWeave API requests: `x-infraweave-ci` when `value`
/// is a non-empty, valid header value.
fn api_default_headers(value: Option<&str>) -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(value) = value.filter(|v| !v.is_empty()) {
        match reqwest::header::HeaderValue::from_str(value) {
            Ok(mut value) => {
                value.set_sensitive(true);
                headers.insert(CI_HEADER_NAME, value);
            }
            Err(_) => log::warn!(
                "{} is not a valid header value; not sending it",
                CI_HEADER_ENV
            ),
        }
    }
    headers
}

/// Returns a shared reqwest::Client with sensible timeouts.
/// The client is created once and reused for all requests,
/// avoiding the cost of a new TLS connection pool per request.
/// Only for InfraWeave API requests: it sends `x-infraweave-ci` when set.
pub(crate) fn shared_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(env_utils::http_user_agent())
            .default_headers(api_default_headers(
                std::env::var(CI_HEADER_ENV).ok().as_deref(),
            ))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .expect("Failed to build HTTP client")
    })
}

#[derive(Debug, Deserialize)]
struct StoredConfig {
    api_endpoint: Option<String>,
}

/// Get the API endpoint from environment variable or config file
fn get_api_endpoint() -> Result<String> {
    // First try environment variable
    if let Ok(endpoint) = std::env::var("INFRAWEAVE_API_ENDPOINT") {
        return Ok(endpoint);
    }

    // Fall back to config file
    let path = env_utils::config_path::get_token_path()?;

    if !path.exists() {
        return Err(anyhow!(
            "No API endpoint configured. Set INFRAWEAVE_API_ENDPOINT environment variable or run 'infraweave login' first."
        ));
    }

    let json = std::fs::read_to_string(&path).context("Failed to read config file")?;
    let config: StoredConfig = serde_json::from_str(&json).context("Failed to parse config")?;

    config
        .api_endpoint
        .ok_or_else(|| anyhow!("No API endpoint in config. Run 'infraweave login' to configure."))
}

#[derive(Debug, Deserialize)]
struct RefreshResponse {
    access_token: Option<String>,
    id_token: Option<String>,
    refresh_token: Option<String>,
    #[serde(default)]
    success: bool,
    message: Option<String>,
}

/// Refresh the interactive login's tokens, persist and return them: at the
/// IdP when the login signed in there directly, else through the API's
/// /api/v1/auth/token bridge.
async fn try_refresh_tokens() -> Result<StoredTokens> {
    let tokens = load_tokens().await?;
    let refresh_token = tokens.refresh_token.clone().ok_or_else(|| {
        anyhow!("No refresh token available. Please run 'infraweave login' to re-authenticate.")
    })?;

    if let Some(oidc_client) = tokens.oidc_client.clone() {
        eprintln!("Access token expired; attempting refresh at the identity provider");
        let resp = crate::oidc::token_request(
            &oidc_client,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh_token),
            ],
        )
        .await
        .map_err(|e| {
            anyhow!(
                "Token refresh failed: {:#}. Please run 'infraweave login' to re-authenticate.",
                e
            )
        })?;
        let access_token = resp
            .access_token
            .ok_or_else(|| anyhow!("No access token in refresh response"))?;
        let id_token = resp
            .id_token
            .ok_or_else(|| anyhow!("No ID token in refresh response"))?;
        let new_tokens = StoredTokens {
            expires_at: extract_jwt_expiration(&access_token).ok(),
            access_token,
            id_token,
            refresh_token: resp.refresh_token.or(Some(refresh_token)),
            ..tokens
        };
        store_tokens(&new_tokens)?;
        eprintln!("Token refreshed successfully");
        return Ok(new_tokens);
    }

    eprintln!("Access token expired; attempting refresh via /api/v1/auth/token");

    let token_url = format!(
        "{}/api/v1/auth/token",
        tokens.api_endpoint.trim_end_matches('/')
    );
    let body = json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
    });

    let region = match tokens.region.clone() {
        Some(r) => r,
        None => {
            let (_, r) = crate::http_auth::get_auth_context()
                .await
                .context("Failed to get auth context for token refresh")?;
            r
        }
    };

    // /api/v1/auth/token requires AWS_IAM (SigV4) auth, same as `infraweave login`.
    let (status, response_text) = crate::http_auth::call_authenticated_http_raw(
        "POST",
        &token_url,
        Some(body),
        Some(&region),
    )
    .await
    .context("Failed to call token refresh endpoint")?;

    if !(200..300).contains(&status) {
        return Err(anyhow!(
            "Token refresh failed (status {}): {}. Please run 'infraweave login' to re-authenticate.",
            status,
            response_text
        ));
    }

    let resp: RefreshResponse =
        serde_json::from_str(&response_text).context("Failed to parse refresh response")?;

    if !resp.success {
        return Err(anyhow!(
            "Token refresh failed: {}. Please run 'infraweave login' to re-authenticate.",
            resp.message.unwrap_or_default()
        ));
    }

    let access_token = resp
        .access_token
        .ok_or_else(|| anyhow!("No access token in refresh response"))?;
    let id_token = resp
        .id_token
        .ok_or_else(|| anyhow!("No ID token in refresh response"))?;
    let expires_at = extract_jwt_expiration(&access_token).ok();

    let new_tokens = StoredTokens {
        access_token,
        id_token,
        refresh_token: resp.refresh_token.or(Some(refresh_token)),
        expires_at,
        api_endpoint: tokens.api_endpoint,
        region: Some(region),
        method: Some(AuthMethod::Interactive),
        ci_source: None,
        oidc_client: None,
    };

    store_tokens(&new_tokens)?;
    eprintln!("Token refreshed successfully");
    Ok(new_tokens)
}

/// Re-run the recorded CI token source and exchange again, then persist.
async fn reexchange_ci_tokens(tokens: &StoredTokens) -> Result<StoredTokens> {
    let ci_source = tokens.ci_source.as_ref().ok_or_else(|| {
        anyhow!("No CI token source recorded. Please run 'infraweave login --ci' again.")
    })?;
    eprintln!(
        "CI access token expired; exchanging a new OIDC token from {}",
        ci_source.describe()
    );
    let new_tokens =
        ci_auth::ci_login(&tokens.api_endpoint, ci_source, &CiEnv::from_process()).await?;
    store_tokens(&new_tokens)?;
    Ok(new_tokens)
}

/// In-memory CI token for jobs that never ran `infraweave login --ci`
/// (see [`auto_ci_bearer_token`]).
static AUTO_CI_TOKENS: Mutex<Option<StoredTokens>> = Mutex::new(None);

/// Without a tokens file, a CI job that sets `INFRAWEAVE_API_ENDPOINT` and has
/// an OIDC token available (`INFRAWEAVE_OIDC_TOKEN` or GitHub Actions OIDC)
/// is logged in automatically. The token is kept in memory only, so nothing
/// is left behind on shared runners.
async fn auto_ci_bearer_token() -> Result<Option<String>> {
    let Ok(api_endpoint) = std::env::var("INFRAWEAVE_API_ENDPOINT") else {
        return Ok(None);
    };
    let env = CiEnv::from_process();
    let Some(ci_source) = ci_auth::auto_ci_source(&env) else {
        return Ok(None);
    };

    let now = chrono::Utc::now().timestamp();
    if let Some(cached) = AUTO_CI_TOKENS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        if cached.api_endpoint == api_endpoint && !ci_auth::ci_token_needs_renewal(cached, now) {
            return Ok(Some(cached.access_token.clone()));
        }
    }

    log::info!(
        "No tokens file; logging in automatically via CI token exchange ({})",
        ci_source.describe()
    );
    let tokens = ci_auth::ci_login(&api_endpoint, &ci_source, &env)
        .await
        .map_err(|e| anyhow!("Automatic CI login failed: {:#}", e))?;
    let bearer = tokens.access_token.clone();
    *AUTO_CI_TOKENS.lock().unwrap_or_else(|e| e.into_inner()) = Some(tokens);
    Ok(Some(bearer))
}

/// The bearer token for API calls and the token to read identity claims
/// (email, name) from, renewing them if they have expired: interactive logins
/// use the refresh token, CI logins re-exchange a fresh OIDC token.
///
/// The two differ only for interactive logins whose access token carries
/// `iw/` scopes: the access token is the bearer, but display and
/// "initiated by" identity still come from the ID token.
async fn current_tokens() -> Result<(String, String)> {
    let path = env_utils::config_path::get_token_path()?;
    if !path.exists() {
        if let Some(token) = auto_ci_bearer_token().await? {
            return Ok((token.clone(), token));
        }
    }
    let tokens = load_tokens().await?;

    if tokens.id_token == LOCAL_TOKEN {
        return Ok((tokens.id_token.clone(), tokens.id_token));
    }

    match tokens.auth_method() {
        AuthMethod::Ci => {
            let tokens = if ci_auth::ci_token_needs_renewal(&tokens, chrono::Utc::now().timestamp())
            {
                reexchange_ci_tokens(&tokens).await.map_err(|e| {
                    anyhow!(
                        "CI access token has expired and re-exchange failed: {:#}",
                        e
                    )
                })?
            } else {
                tokens
            };
            Ok((tokens.access_token.clone(), tokens.access_token))
        }
        AuthMethod::Interactive => {
            let tokens = if check_token_expiry(tokens.bearer_token()).is_ok() {
                tokens
            } else {
                // Expired: refresh, then use the freshly issued tokens.
                try_refresh_tokens().await.map_err(|e| {
                    anyhow!(
                        "Authentication token has expired and refresh failed: {:#}",
                        e
                    )
                })?
            };
            Ok((tokens.bearer_token().to_string(), tokens.id_token))
        }
    }
}

/// Get the bearer token for API calls, renewing it if it has expired.
/// See [`StoredTokens::bearer_token`] for which token is sent.
pub async fn get_bearer_token() -> Result<String> {
    Ok(current_tokens().await?.0)
}

/// Extract user identity (email or sub) from the stored ID token.
pub async fn get_token_identity() -> Result<String> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

    let (_, token) = current_tokens().await?;
    if token == LOCAL_TOKEN {
        return Ok(LOCAL_TOKEN.into());
    }

    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(anyhow!("Invalid JWT format"));
    }

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(parts[1])
        .context("Failed to decode JWT payload")?;
    let payload: Value = serde_json::from_str(&String::from_utf8(payload_bytes)?)?;

    // Try common identity claims in order of preference
    for claim in &["email", "preferred_username", "sub"] {
        if let Some(val) = payload.get(*claim).and_then(|v| v.as_str()) {
            if !val.is_empty() {
                return Ok(val.to_string());
            }
        }
    }

    Err(anyhow!("No identity claim found in token"))
}

/// Check if a JWT token is expired
fn check_token_expiry(token: &str) -> Result<()> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

    // JWT format: header.payload.signature
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(anyhow!("Invalid JWT format"));
    }

    // Decode the payload (second part) - JWTs use URL-safe base64 without padding
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(parts[1])
        .context("Failed to decode JWT payload")?;
    let payload_str = String::from_utf8(payload_bytes).context("JWT payload is not valid UTF-8")?;
    let payload: Value =
        serde_json::from_str(&payload_str).context("Failed to parse JWT payload JSON")?;

    // Check expiration time
    if let Some(exp) = payload.get("exp").and_then(|v| v.as_i64()) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        if now >= exp {
            return Err(anyhow!("token expired {} seconds ago", now - exp));
        }
    }

    Ok(())
}

/// Make an authenticated HTTP GET request using JWT token
pub(crate) async fn http_get(path: &str) -> Result<Value> {
    http_get_with_next_token(path, &[])
        .await
        .map(|(body, _)| body)
}

/// Response header carrying the cursor for the next page of a list endpoint.
const NEXT_TOKEN_HEADER: &str = "x-next-token";

/// Upper bound on pages followed for one list, so a server that keeps handing back
/// fresh tokens cannot keep the client looping forever.
const MAX_LIST_PAGES: usize = 1000;

/// GET a list endpoint and follow its `x-next-token` header until the list is complete.
///
/// List endpoints return one database page per request; the rest of the list is only
/// reachable by sending the token back as `?next_token=`. A page can be empty and
/// still carry a token, so the loop continues until the token is absent.
async fn http_get_all_pages(path: &str) -> Result<Vec<Value>> {
    collect_pages(|token| async move {
        let query: Vec<(&str, &str)> = token
            .as_deref()
            .map(|t| vec![("next_token", t)])
            .unwrap_or_default();
        http_get_with_next_token(path, &query).await
    })
    .await
    .with_context(|| format!("Failed to list {}", path))
}

/// Concatenate the array pages `fetch` returns, passing each page's token to the
/// next call. Stops when a page has no token, or repeats the token it was asked
/// with, which would otherwise loop on the same page.
async fn collect_pages<F, Fut>(mut fetch: F) -> Result<Vec<Value>>
where
    F: FnMut(Option<String>) -> Fut,
    Fut: std::future::Future<Output = Result<(Value, Option<String>)>>,
{
    let mut items = Vec::new();
    let mut token: Option<String> = None;

    for _ in 0..MAX_LIST_PAGES {
        let (body, next) = fetch(token.clone()).await?;
        match body {
            Value::Array(page) => items.extend(page),
            other => return Err(anyhow!("Expected array response, got: {}", other)),
        }

        match next {
            Some(next) if !next.is_empty() && Some(&next) != token.as_ref() => token = Some(next),
            _ => return Ok(items),
        }
    }

    Err(anyhow!(
        "List did not finish within {} pages",
        MAX_LIST_PAGES
    ))
}

/// Make an authenticated HTTP GET request with query parameters, returning the JSON
/// body and the `x-next-token` response header if the server sent one.
async fn http_get_with_next_token(
    path: &str,
    query: &[(&str, &str)],
) -> Result<(Value, Option<String>)> {
    let endpoint = get_api_endpoint()?;
    let token = get_bearer_token().await?;
    let url = format!("{}{}", endpoint.trim_end_matches('/'), path);

    let client = shared_client();

    let request = client
        .get(&url)
        .query(query)
        .header("Authorization", format!("Bearer {}", token))
        .header("Content-Type", "application/json")
        .header("Accept-Encoding", "gzip, deflate, br, zstd");

    let response = request
        .send()
        .await
        .context(format!("Failed to make request to {}", url))?;

    log_trace_id(&response, "GET", &url).await;

    let response = error_for_status(response).await?;

    let next_token = response
        .headers()
        .get(NEXT_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let body = response
        .json()
        .await
        .context("Failed to parse JSON response")?;

    Ok((body, next_token))
}

/// Make an authenticated HTTP GET request returning the raw response body bytes.
/// Used for binary endpoints (e.g. module/stack zip downloads) that stream the
/// file directly rather than wrapping it in JSON.
async fn http_get_bytes(path: &str) -> Result<Vec<u8>> {
    let endpoint = get_api_endpoint()?;
    let token = get_bearer_token().await?;
    let url = format!("{}{}", endpoint.trim_end_matches('/'), path);

    let client = shared_client();

    let response = client
        .get(&url)
        .header("Authorization", format!("Bearer {}", token))
        .header("Accept-Encoding", "gzip, deflate, br, zstd")
        .send()
        .await
        .context(format!("Failed to make request to {}", url))?;

    log_trace_id(&response, "GET", &url).await;

    let response = error_for_status(response).await?;

    response
        .bytes()
        .await
        .map(|b| b.to_vec())
        .context("Failed to read response body bytes")
}

/// A response from [`http_forward`], passed on as received.
pub struct ForwardedResponse {
    pub status: u16,
    pub content_type: Option<String>,
    pub next_token: Option<String>,
    pub body: Vec<u8>,
}

/// An authenticated request to the logged-in API whose response comes back as
/// is, error statuses included, for proxying it (`infraweave local up
/// --registry-proxy`). `path_and_query` starts with `/api/`.
pub async fn http_forward(
    method: &str,
    path_and_query: &str,
    json_body: Option<Vec<u8>>,
) -> Result<ForwardedResponse> {
    let endpoint = get_api_endpoint()?;
    let token = get_bearer_token().await?;
    let url = format!("{}{}", endpoint.trim_end_matches('/'), path_and_query);
    let method = reqwest::Method::from_bytes(method.as_bytes())
        .with_context(|| format!("Invalid HTTP method {}", method))?;

    let mut request = shared_client()
        .request(method.clone(), &url)
        .header("Authorization", format!("Bearer {}", token))
        .header("Accept-Encoding", "gzip, deflate, br, zstd");
    if let Some(body) = json_body {
        request = request
            .header("Content-Type", "application/json")
            .body(body);
    }
    let response = request
        .send()
        .await
        .with_context(|| format!("Failed to make request to {}", url))?;
    log_trace_id(&response, method.as_str(), &url).await;

    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let (status, content_type, next_token) = (
        response.status().as_u16(),
        header("content-type"),
        header(NEXT_TOKEN_HEADER),
    );
    let body = response
        .bytes()
        .await
        .context("Failed to read response body")?
        .to_vec();
    Ok(ForwardedResponse {
        status,
        content_type,
        next_token,
        body,
    })
}

pub fn is_not_found_error(err: &anyhow::Error) -> bool {
    let msg = err.to_string();
    msg.contains("status 404") || msg.contains("404 Not Found")
}

/// Make an authenticated HTTP POST request using JWT token
pub async fn http_post(path: &str, body: &Value) -> Result<Value> {
    let endpoint = get_api_endpoint()?;
    let token = get_bearer_token().await?;
    let url = format!("{}{}", endpoint.trim_end_matches('/'), path);

    log::debug!("HTTP POST {}", url);

    let client = shared_client();

    let response = client
        .post(&url)
        .header("Authorization", format!("Bearer {}", token))
        .header("Content-Type", "application/json")
        .header("Accept-Encoding", "gzip, deflate, br, zstd")
        .json(body)
        .send()
        .await
        .context(format!("Failed to make request to {}", url))?;

    log_trace_id(&response, "POST", &url).await;

    let response = error_for_status(response).await?;

    response
        .json()
        .await
        .context("Failed to parse JSON response")
}

/// Get all latest modules via HTTP API
pub async fn http_get_all_latest_modules(track: &str) -> Result<Vec<ModuleResp>> {
    // Note: The HTTP API doesn't filter by track, it returns all latest modules
    // Track filtering happens client-side (an empty track means all tracks)
    let path = "/api/v1/modules";
    let modules = http_get_all_pages(path)
        .await?
        .into_iter()
        .map(|item| serde_json::from_value(item).context("Failed to parse module"))
        .collect::<Result<Vec<ModuleResp>>>()?;
    Ok(filter_by_track(modules, track))
}

/// Get all latest stacks via HTTP API
pub async fn http_get_all_latest_stacks(track: &str) -> Result<Vec<ModuleResp>> {
    // Note: The HTTP API doesn't filter by track, it returns all latest stacks
    // Track filtering happens client-side (an empty track means all tracks)
    let path = "/api/v1/stacks";
    let stacks = http_get_all_pages(path)
        .await?
        .into_iter()
        .map(|item| serde_json::from_value(item).context("Failed to parse stack"))
        .collect::<Result<Vec<ModuleResp>>>()?;
    Ok(filter_by_track(stacks, track))
}

fn filter_by_track(modules: Vec<ModuleResp>, track: &str) -> Vec<ModuleResp> {
    if track.is_empty() {
        return modules;
    }
    modules.into_iter().filter(|m| m.track == track).collect()
}

/// Get all latest providers via HTTP API
pub async fn http_get_all_latest_providers() -> Result<Vec<ProviderResp>> {
    let path = "/api/v1/providers";
    http_get_all_pages(path)
        .await?
        .into_iter()
        .map(|item| serde_json::from_value(item).context("Failed to parse provider"))
        .collect()
}

/// Get a specific module version via HTTP API
pub async fn http_get_module_version(
    track: &str,
    module_name: &str,
    module_version: &str,
) -> Result<ModuleResp> {
    let path = format!(
        "/api/v1/module/{}/{}/{}",
        track, module_name, module_version
    );
    let response = http_get(&path).await?;
    serde_json::from_value(response).context("Failed to parse module version")
}

/// Get all versions for a module via HTTP API
pub async fn http_get_all_versions_for_module(
    track: &str,
    module: &str,
    include_deprecated: bool,
) -> Result<Vec<ModuleResp>> {
    let path = format!(
        "/api/v1/modules/versions/{}/{}?include_deprecated={}",
        track, module, include_deprecated
    );
    http_get_all_pages(&path)
        .await?
        .into_iter()
        .map(|item| serde_json::from_value(item).context("Failed to parse module version"))
        .collect()
}

/// Get a specific stack version via HTTP API
pub async fn http_get_stack_version(
    track: &str,
    stack_name: &str,
    stack_version: &str,
) -> Result<ModuleResp> {
    let path = format!("/api/v1/stack/{}/{}/{}", track, stack_name, stack_version);
    let response = http_get(&path).await?;
    serde_json::from_value(response).context("Failed to parse stack version")
}

/// Get all versions for a stack via HTTP API
pub async fn http_get_all_versions_for_stack(
    track: &str,
    stack: &str,
    include_deprecated: bool,
) -> Result<Vec<ModuleResp>> {
    let path = format!(
        "/api/v1/stacks/versions/{}/{}?include_deprecated={}",
        track, stack, include_deprecated
    );
    http_get_all_pages(&path)
        .await?
        .into_iter()
        .map(|item| serde_json::from_value(item).context("Failed to parse stack version"))
        .collect()
}

/// Get all projects via HTTP API
pub async fn http_get_all_projects() -> Result<Vec<Value>> {
    let path = "/api/v1/projects";
    http_get_all_pages(path).await
}

/// Get policies for an environment via HTTP API
pub async fn http_get_policies(environment: &str) -> Result<Vec<Value>> {
    let path = format!("/api/v1/policies/{}", environment);
    http_get_all_pages(&path).await
}

/// Get a specific policy version via HTTP API
pub async fn http_get_policy_version(
    environment: &str,
    policy_name: &str,
    policy_version: &str,
) -> Result<Value> {
    let path = format!(
        "/api/v1/policy/{}/{}/{}",
        environment, policy_name, policy_version
    );
    http_get(&path).await
}

/// Get deployments for a project/region via HTTP API
pub async fn http_get_deployments(project: &str, region: &str) -> Result<Vec<Value>> {
    let path = format!("/api/v1/deployments/{}/{}", project, region);
    http_get_all_pages(&path).await
}

/// Get a specific deployment via HTTP API
pub async fn http_describe_deployment(
    project: &str,
    region: &str,
    environment: &str,
    deployment_id: &str,
) -> Result<Value> {
    let path = format!(
        "/api/v1/deployment/{}/{}/{}/{}",
        project, region, environment, deployment_id
    );
    log::info!("http_describe_deployment: path='{}'", path);
    match http_get(&path).await {
        Ok(v) => Ok(v),
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("status 404")
                || (msg.contains("status 500") && msg.contains("Deployment not found"))
            {
                return Ok(Value::Null);
            }
            Err(e)
        }
    }
}

pub async fn http_get_plan_deployment(
    project: &str,
    region: &str,
    environment: &str,
    deployment_id: &str,
    job_id: &str,
) -> Result<Value> {
    let path = format!(
        "/api/v1/plan/{}/{}/{}/{}/{}",
        project, region, environment, deployment_id, job_id
    );
    http_get(&path).await
}

pub async fn http_get_events(
    project: &str,
    region: &str,
    environment: &str,
    deployment_id: &str,
) -> Result<Vec<Value>> {
    let path = format!(
        "/api/v1/events/{}/{}/{}/{}",
        project, region, environment, deployment_id
    );
    http_get_all_pages(&path).await
}

/// Get logs for a job via HTTP API
pub async fn http_get_logs(project: &str, region: &str, job_id: &str) -> Result<String> {
    let path = format!("/api/v1/logs/{}/{}/{}", project, region, job_id);
    let response = http_get(&path).await?;

    // The logs endpoint might return the logs as a string or in a specific format
    if let Some(logs) = response.as_str() {
        Ok(logs.to_string())
    } else if let Some(logs) = response.get("logs").and_then(|v| v.as_str()) {
        Ok(logs.to_string())
    } else {
        // If it's an object, try to serialize it back to a string
        Ok(serde_json::to_string_pretty(&response)?)
    }
}

/// One line of runner output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogLine {
    /// Milliseconds since the epoch; 0 when the backend does not report it.
    pub timestamp: i64,
    pub message: String,
}

/// A page of runner output and the cursor to read on from.
#[derive(Debug, Clone, PartialEq)]
pub struct LogPage {
    pub lines: Vec<LogLine>,
    /// Pass back to read the lines written after this page. `None` when the backend
    /// cannot resume (Azure returns the tail of the log on every call).
    pub next_token: Option<String>,
}

/// Read one page of a job's logs via HTTP API, starting after `next_token`.
///
/// On AWS the token is CloudWatch's forward token. At the end of the stream the
/// same token comes back, so a caller polling a running job keeps passing the
/// latest token and gets new lines as the runner writes them.
pub async fn http_get_log_events(
    project: &str,
    region: &str,
    job_id: &str,
    next_token: Option<&str>,
) -> Result<LogPage> {
    let path = format!("/api/v1/logs/{}/{}/{}", project, region, job_id);
    let query: Vec<(&str, &str)> = next_token
        .map(|t| vec![("next_token", t)])
        .unwrap_or_default();
    let (body, _) = http_get_with_next_token(&path, &query).await?;
    parse_log_page(&body)
}

/// Read the logs response of either backend: AWS returns `events` plus
/// `nextForwardToken`, Azure returns the whole tail as one `logs` string.
fn parse_log_page(body: &Value) -> Result<LogPage> {
    if let Some(events) = body.get("events").and_then(|v| v.as_array()) {
        let lines = events
            .iter()
            .map(|event| LogLine {
                timestamp: event.get("timestamp").and_then(|v| v.as_i64()).unwrap_or(0),
                message: event
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
            })
            .collect();
        let next_token = body
            .get("nextForwardToken")
            .and_then(|v| v.as_str())
            .filter(|t| !t.is_empty())
            .map(str::to_string);
        return Ok(LogPage { lines, next_token });
    }

    if let Some(logs) = body.get("logs").and_then(|v| v.as_str()) {
        let lines = logs
            .lines()
            .map(|line| LogLine {
                timestamp: 0,
                message: line.to_string(),
            })
            .collect();
        return Ok(LogPage {
            lines,
            next_token: None,
        });
    }

    Err(anyhow!("Unexpected logs response: {}", body))
}

/// Get change record via HTTP API
pub async fn http_get_change_record(
    project: &str,
    region: &str,
    environment: &str,
    deployment_id: &str,
    job_id: &str,
    change_type: &str,
) -> Result<Value> {
    log::info!(
        "http_get_change_record: project={}, region={}, env={}, dep_id={}, job_id={}, type={}",
        project,
        region,
        environment,
        deployment_id,
        job_id,
        change_type
    );
    let path = format!(
        "/api/v1/change_record/{}/{}/{}/{}/{}/{}",
        project, region, environment, deployment_id, job_id, change_type
    );
    http_get(&path).await
}

pub async fn http_get_job_status(project: &str, region: &str, job_id: &str) -> Result<Value> {
    let path = format!("/api/v1/job_status/{}/{}/{}", project, region, job_id);
    http_get(&path).await
}

/// Check if HTTP mode is enabled.
///
/// An explicit INFRAWEAVE_API_ENDPOINT always opts into HTTP mode. Stored
/// login config is ignored when local provider endpoints are configured, so
/// local scaffolds do not accidentally use a developer's login state.
pub fn is_http_mode_enabled() -> bool {
    if std::env::var("INFRAWEAVE_API_ENDPOINT").is_ok() {
        return true;
    }

    if env_utils::runtime_env::has_local_provider_endpoints() {
        return false;
    }

    get_api_endpoint().is_ok()
}

/// Publish a module via HTTP API
pub async fn http_publish_module(
    zip_base64: &str,
    module_json: &Value,
    track: &str,
    version: &str,
    job_id: &str,
) -> Result<Value> {
    let path = "/api/v1/module/publish";
    let body = serde_json::json!({
        "zip_base64": zip_base64,
        "module": module_json,
        "track": track,
        "version": version,
        "job_id": job_id
    });
    http_post(path, &body).await
}

/// Deprecate a module version via HTTP API (using PUT)
pub async fn http_deprecate_module(
    track: &str,
    module: &str,
    version: &str,
    message: Option<String>,
) -> Result<Value> {
    let endpoint = get_api_endpoint()?;
    let token = get_bearer_token().await?;
    let url = format!(
        "{}/api/v1/module/{}/{}/{}/deprecate",
        endpoint.trim_end_matches('/'),
        track,
        module,
        version
    );

    let client = shared_client();
    let mut body = serde_json::json!({});
    if let Some(msg) = message {
        body["message"] = serde_json::Value::String(msg);
    }

    let response = client
        .put(&url)
        .header("Authorization", format!("Bearer {}", token))
        .header("Content-Type", "application/json")
        .json(&body)
        .send()
        .await
        .context(format!("Failed to make request to {}", url))?;

    log_trace_id(&response, "PUT", &url).await;

    let response = error_for_status(response).await?;

    response
        .json()
        .await
        .context("Failed to parse JSON response")
}

/// Promote a module version to another track via HTTP API
pub async fn http_promote_module(
    module: &str,
    from_track: &str,
    from_version: &str,
    to_track: &str,
    to_version: &str,
    comment: Option<&str>,
) -> Result<Value> {
    http_promote(
        "/api/v1/module/promote",
        module,
        from_track,
        from_version,
        to_track,
        to_version,
        comment,
    )
    .await
}

/// Promote a stack version to another track via HTTP API
pub async fn http_promote_stack(
    stack: &str,
    from_track: &str,
    from_version: &str,
    to_track: &str,
    to_version: &str,
    comment: Option<&str>,
) -> Result<Value> {
    http_promote(
        "/api/v1/stack/promote",
        stack,
        from_track,
        from_version,
        to_track,
        to_version,
        comment,
    )
    .await
}

async fn http_promote(
    path: &str,
    name: &str,
    from_track: &str,
    from_version: &str,
    to_track: &str,
    to_version: &str,
    comment: Option<&str>,
) -> Result<Value> {
    let body = serde_json::json!({
        "name": name,
        "from_track": from_track,
        "from_version": from_version,
        "to_track": to_track,
        "to_version": to_version,
        "comment": comment
    });
    http_post(path, &body).await
}

/// Publish a provider via HTTP API
pub async fn http_publish_provider(zip_base64: &str, provider_json: &Value) -> Result<Value> {
    let path = "/api/v1/provider/publish";
    let body = serde_json::json!({
        "zip_base64": zip_base64,
        "provider": provider_json
    });
    http_post(path, &body).await
}

/// Publish a policy via HTTP API
pub async fn http_publish_policy(zip_base64: &str, policy_json: &Value) -> Result<Value> {
    let path = "/api/v1/policy/publish";
    let body = serde_json::json!({
        "zip_base64": zip_base64,
        "policy": policy_json
    });
    http_post(path, &body).await
}

/// Publish a stack via HTTP API
pub async fn http_publish_stack(zip_base64: &str, module_json: &Value) -> Result<Value> {
    let payload = serde_json::json!({
        "zip_base64": zip_base64,
        "module": module_json,
    });
    http_post("/api/v1/stack/publish", &payload).await
}

/// Deprecate a stack version via HTTP API (using PUT)
pub async fn http_deprecate_stack(
    track: &str,
    stack: &str,
    version: &str,
    message: Option<String>,
) -> Result<Value> {
    let endpoint = get_api_endpoint()?;
    let token = get_bearer_token().await?;
    let url = format!(
        "{}/api/v1/stack/{}/{}/{}/deprecate",
        endpoint.trim_end_matches('/'),
        track,
        stack,
        version
    );

    let client = shared_client();
    let mut body = serde_json::json!({});
    if let Some(msg) = message {
        body["message"] = serde_json::Value::String(msg);
    }

    let response = client
        .put(&url)
        .header("Authorization", format!("Bearer {}", token))
        .header("Content-Type", "application/json")
        .json(&body)
        .send()
        .await
        .context(format!("Failed to make request to {}", url))?;

    log_trace_id(&response, "PUT", &url).await;

    let response = error_for_status(response).await?;

    response
        .json()
        .await
        .context("Failed to parse JSON response")
}

/// Get the latest version of a module via HTTP API (returns None if not found)
pub async fn http_get_latest_module_version(
    track: &str,
    module: &str,
) -> Result<Option<ModuleResp>> {
    // Fetch all versions for this module/track and return the highest
    match http_get_all_versions_for_module(track, module, false).await {
        Ok(mut versions) if !versions.is_empty() => {
            versions.sort_by(|a, b| {
                let va = env_utils::semver_parse(&a.version).ok();
                let vb = env_utils::semver_parse(&b.version).ok();
                va.cmp(&vb)
            });
            Ok(versions.into_iter().next_back())
        }
        Ok(_) => Ok(None),
        Err(e) => {
            if is_not_found_error(&e) {
                Ok(None)
            } else {
                Err(e)
            }
        }
    }
}

/// Get the latest version of a stack via HTTP API (returns None if not found)
pub async fn http_get_latest_stack_version(track: &str, stack: &str) -> Result<Option<ModuleResp>> {
    match http_get_all_versions_for_stack(track, stack, false).await {
        Ok(mut versions) if !versions.is_empty() => {
            versions.sort_by(|a, b| {
                let va = env_utils::semver_parse(&a.version).ok();
                let vb = env_utils::semver_parse(&b.version).ok();
                va.cmp(&vb)
            });
            Ok(versions.into_iter().next_back())
        }
        Ok(_) => Ok(None),
        Err(e) => {
            if is_not_found_error(&e) {
                Ok(None)
            } else {
                Err(e)
            }
        }
    }
}

/// Get the latest version of a provider via HTTP API (returns None if not found)
pub async fn http_get_latest_provider_version(provider_name: &str) -> Result<Option<ProviderResp>> {
    let all = http_get_all_latest_providers().await?;
    Ok(all.into_iter().find(|p| p.name == provider_name))
}

/// Download provider content as base64 via HTTP API
pub async fn http_download_provider(s3_key: &str) -> Result<Vec<u8>> {
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};

    let path = "/api/v1/provider/download";
    let body = json!({
        "s3_key": s3_key
    });

    let response = http_post(path, &body).await?;

    let zip_base64 = response
        .get("zip_base64")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Response missing zip_base64 field"))?;

    BASE64
        .decode(zip_base64)
        .context("Failed to decode base64 provider content")
}

/// Download a module zip as raw bytes via HTTP API.
///
/// Uses the module download endpoint, which streams the zip file directly.
pub async fn http_download_module_zip(
    track: &str,
    module_name: &str,
    module_version: &str,
) -> Result<Vec<u8>> {
    let path = format!(
        "/api/v1/module/{}/{}/{}/download",
        track, module_name, module_version
    );
    http_get_bytes(&path).await
}

/// Download a stack zip as raw bytes via HTTP API.
///
/// Uses the stack download endpoint, which streams the zip file directly.
pub async fn http_download_stack_zip(
    track: &str,
    stack_name: &str,
    stack_version: &str,
) -> Result<Vec<u8>> {
    let path = format!(
        "/api/v1/stack/{}/{}/{}/download",
        track, stack_name, stack_version
    );
    http_get_bytes(&path).await
}

/// Submit a claim job via the HTTP API
///
/// Posts the claim payload to the server, which inserts the deployment record
/// and launches the runner task. Returns the job ID.
pub async fn http_submit_claim_job(
    payload_with_variables: &ApiInfraPayloadWithVariables,
) -> Result<String> {
    let payload = &payload_with_variables.payload;

    if payload.project_id == "http-mode-no-project" {
        return Err(anyhow!(
            "Project ID is required for deployment operations in HTTP mode.\n\
            Usage: infraweave <cmd> --project <project-id>"
        ));
    }

    let path = match payload.command.as_str() {
        "apply" => "/api/v1/apply",
        "plan" => "/api/v1/plan",
        "destroy" => "/api/v1/destroy",
        command => {
            return Err(anyhow!(
                "Unsupported deployment command for HTTP API: {}",
                command
            ))
        }
    };

    let response = http_post(path, &serde_json::to_value(payload_with_variables)?)
        .await
        .map_err(|e| anyhow!("Failed to submit claim via HTTP: {}", e))?;

    let job_id = response["job_id"]
        .as_str()
        .ok_or_else(|| anyhow!("No job_id in response"))?
        .to_string();

    info!("Claim submitted via HTTP, job_id: {}", job_id);

    Ok(job_id)
}

/// HTTP-mode: Check if a deployment plan job is still in progress
///
/// Uses the HTTP API to check ECS task status and fetch the plan deployment record.
pub async fn http_is_deployment_plan_in_progress(
    project_id: &str,
    region: &str,
    deployment_id: &str,
    environment: &str,
    job_id: &str,
) -> (bool, String, Option<DeploymentResp>) {
    let job_id_short = job_id.split('/').next_back().unwrap_or(job_id);

    if let Ok(job_status) = http_get_job_status(project_id, region, job_id_short).await {
        let status = job_status
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("UNKNOWN");
        let stopped_reason = job_status
            .get("stopped_reason")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let exit_code = job_status
            .get("exit_code")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);

        info!(
            "ECS task status: {}, stopped_reason: {}, exit_code: {}",
            status, stopped_reason, exit_code
        );

        let fetch_plan_deployment = async {
            match http_get_plan_deployment(
                project_id,
                region,
                environment,
                deployment_id,
                job_id_short,
            )
            .await
            {
                Ok(v) => match serde_json::from_value::<DeploymentResp>(v.clone()) {
                    Ok(d) => Some(d),
                    Err(e) => {
                        log::warn!(
                            "Plan deployment response could not be parsed for {}: {} (raw: {})",
                            job_id_short,
                            e,
                            v
                        );
                        None
                    }
                },
                Err(e) => {
                    log::debug!("Plan deployment lookup for {} failed: {}", job_id_short, e);
                    None
                }
            }
        };

        if status == "STOPPED" || status == "DEPROVISIONING" {
            let deployment = fetch_plan_deployment.await;
            if let Some(ref d) = deployment {
                // Trust the plan record: its status reflects what the runner
                // actually wrote, independent of ECS lifecycle timing.
                info!(
                    "Found deployment plan record for job {}: status={}",
                    job_id_short, d.status
                );
                let in_progress = d.status.is_busy();
                return (in_progress, job_id_short.to_string(), Some(d.clone()));
            }
            log::error!(
                "Job {} stopped (exit_code={}, reason={}) without a plan record; treating as failed",
                job_id_short,
                exit_code,
                stopped_reason
            );
            return (false, job_id_short.to_string(), None);
        } else if matches!(
            status,
            "RUNNING" | "PENDING" | "PROVISIONING" | "ACTIVATING"
        ) {
            let deployment = fetch_plan_deployment.await;
            return (true, job_id_short.to_string(), deployment);
        }
    }

    // Fallback: couldn't determine status from job check
    (true, job_id_short.to_string(), None)
}

/// HTTP-mode: Check the progress of a standard deployment (apply/destroy)
///
/// Uses the HTTP API to check ECS task status and fetch the deployment record.
pub async fn http_check_deployment_progress(
    project_id: &str,
    region: &str,
    deployment_id: &str,
    environment: &str,
    job_id: &str,
) -> (bool, String, Option<DeploymentResp>) {
    let job_id_short = job_id.split('/').next_back().unwrap_or(job_id);

    if let Ok(job_status) = http_get_job_status(project_id, region, job_id_short).await {
        let status = job_status
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("UNKNOWN");
        let stopped_reason = job_status
            .get("stopped_reason")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let exit_code = job_status
            .get("exit_code")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);

        info!(
            "ECS task status: {}, stopped_reason: {}, exit_code: {}",
            status, stopped_reason, exit_code
        );

        let fetch_deployment = async {
            http_describe_deployment(project_id, region, environment, deployment_id)
                .await
                .ok()
                .and_then(|v| {
                    if v.is_null() {
                        None
                    } else {
                        serde_json::from_value::<DeploymentResp>(v).ok()
                    }
                })
        };

        if status == "STOPPED" || status == "DEPROVISIONING" {
            let deployment = fetch_deployment.await;
            if let Some(ref d) = deployment {
                let in_progress = d.status.is_busy();
                return (in_progress, job_id_short.to_string(), Some(d.clone()));
            }
            log::error!(
                "Job {} stopped (exit_code={}, reason={}) without a deployment record; treating as failed",
                job_id_short,
                exit_code,
                stopped_reason
            );
            return (false, job_id_short.to_string(), None);
        } else if matches!(
            status,
            "RUNNING" | "PENDING" | "PROVISIONING" | "ACTIVATING"
        ) {
            let deployment = fetch_deployment.await;
            return (true, job_id_short.to_string(), deployment);
        }
    }

    // Fallback: couldn't determine status from job check
    (true, job_id_short.to_string(), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    type Page = Result<(Value, Option<String>)>;
    type SeenTokens = Arc<Mutex<Vec<Option<String>>>>;

    /// Serves canned `(body, next_token)` pages and records the token each call got.
    fn pager(
        pages: Vec<(Value, Option<&str>)>,
    ) -> (
        impl FnMut(Option<String>) -> std::future::Ready<Page>,
        SeenTokens,
    ) {
        let pages: VecDeque<_> = pages
            .into_iter()
            .map(|(body, token)| (body, token.map(str::to_string)))
            .collect();
        let pages = Arc::new(Mutex::new(pages));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_by_fetch = seen.clone();
        let fetch = move |token: Option<String>| {
            seen_by_fetch.lock().unwrap().push(token);
            let page = pages
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| anyhow!("fetched past the last page"));
            std::future::ready(page)
        };
        (fetch, seen)
    }

    #[tokio::test]
    async fn collect_pages_follows_tokens_until_absent() {
        let (fetch, seen) = pager(vec![
            (json!([1, 2]), Some("a")),
            (json!([3]), Some("b")),
            (json!([4, 5]), None),
        ]);

        let items = collect_pages(fetch).await.unwrap();

        assert_eq!(
            items,
            vec![json!(1), json!(2), json!(3), json!(4), json!(5)]
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec![None, Some("a".to_string()), Some("b".to_string())]
        );
    }

    #[tokio::test]
    async fn collect_pages_continues_past_an_empty_page_with_a_token() {
        let (fetch, _) = pager(vec![
            (json!([]), Some("a")),
            (json!([]), Some("b")),
            (json!(["x"]), None),
        ]);

        assert_eq!(collect_pages(fetch).await.unwrap(), vec![json!("x")]);
    }

    #[tokio::test]
    async fn collect_pages_stops_on_a_repeated_or_empty_token() {
        let (fetch, seen) = pager(vec![(json!([1]), Some("a")), (json!([2]), Some("a"))]);
        assert_eq!(
            collect_pages(fetch).await.unwrap(),
            vec![json!(1), json!(2)]
        );
        assert_eq!(seen.lock().unwrap().len(), 2);

        let (fetch, seen) = pager(vec![(json!([1]), Some(""))]);
        assert_eq!(collect_pages(fetch).await.unwrap(), vec![json!(1)]);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn collect_pages_rejects_a_non_array_page() {
        let (fetch, _) = pager(vec![(json!({"error": "nope"}), None)]);
        assert!(collect_pages(fetch).await.is_err());
    }

    #[test]
    fn parse_log_page_reads_aws_events_and_forward_token() {
        let body = json!({
            "events": [
                { "timestamp": 10, "message": "init" },
                { "timestamp": 11, "message": "apply" }
            ],
            "nextForwardToken": "f/123",
            "nextBackwardToken": "b/1"
        });

        let page = parse_log_page(&body).unwrap();

        assert_eq!(
            page.lines,
            vec![
                LogLine {
                    timestamp: 10,
                    message: "init".into()
                },
                LogLine {
                    timestamp: 11,
                    message: "apply".into()
                },
            ]
        );
        assert_eq!(page.next_token.as_deref(), Some("f/123"));
    }

    #[test]
    fn parse_log_page_splits_the_azure_tail_without_a_token() {
        let page = parse_log_page(&json!({ "logs": "one\ntwo\n" })).unwrap();

        assert_eq!(
            page.lines
                .iter()
                .map(|l| l.message.as_str())
                .collect::<Vec<_>>(),
            vec!["one", "two"]
        );
        assert_eq!(page.next_token, None);
    }

    #[test]
    fn parse_log_page_rejects_an_unknown_shape() {
        assert!(parse_log_page(&json!({ "unexpected": true })).is_err());
    }

    #[test]
    fn api_default_headers_adds_ci_header_when_set() {
        let headers = api_default_headers(Some("s3cret_value-123"));
        let value = headers.get(CI_HEADER_NAME).expect("header set");
        assert_eq!(value, "s3cret_value-123");
        assert!(value.is_sensitive());
    }

    #[test]
    fn api_default_headers_empty_when_unset_empty_or_invalid() {
        assert!(api_default_headers(None).is_empty());
        assert!(api_default_headers(Some("")).is_empty());
        assert!(api_default_headers(Some("bad\nvalue")).is_empty());
    }
}
