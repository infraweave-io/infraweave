use anyhow::{anyhow, Context, Result};
use colored::Colorize;
use env_utils::config_path::get_token_path;
use http_client::ci_auth::{self, CiEnv};
use http_client::tokens::{
    extract_jwt_expiration, load_tokens, store_tokens, AuthMethod, StoredTokens, IW_SCOPE_PREFIX,
};
use rand::RngExt;
use serde::Deserialize;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;

/// The scopes `infraweave login` asks for: the CLI's own default, read and
/// the sensitive reads. Changing things needs `--scope` (see [`login_scopes`]).
pub const DEFAULT_LOGIN_SCOPES: &str =
    "openid email profile iw/read iw/graph iw/logs iw/changes iw/cost";
/// What the login asks for when the user pool does not offer the
/// `iw/` scopes yet (`invalid_scope`).
const BASE_LOGIN_SCOPES: &str = "openid email profile";

/// The scopes for an interactive login: the default plus `--scope`'s
/// space- or comma-separated scopes, each sent as given (`iw/apply`, not
/// `apply`).
fn login_scopes(scope: Option<&str>) -> String {
    let mut scopes: Vec<&str> = DEFAULT_LOGIN_SCOPES.split(' ').collect();
    let requested = scope.unwrap_or_default().split([' ', ',']);
    for s in requested.filter(|s| !s.is_empty()) {
        if !scopes.contains(&s) {
            scopes.push(s);
        }
    }
    scopes.join(" ")
}

/// `read, graph, ... + apply, destroy`: the default's `iw/` scopes, then what
/// `--scope` added, without the `iw/` prefix.
fn scope_preview(scopes: &str) -> String {
    let short = |s: &str| s.strip_prefix(IW_SCOPE_PREFIX).unwrap_or(s).to_string();
    let defaults: Vec<&str> = DEFAULT_LOGIN_SCOPES.split(' ').collect();
    let (base, added): (Vec<&str>, Vec<&str>) =
        scopes.split(' ').partition(|s| defaults.contains(s));
    let base: Vec<String> = base
        .into_iter()
        .filter(|s| s.starts_with(IW_SCOPE_PREFIX))
        .map(short)
        .collect();
    let added: Vec<String> = added.into_iter().map(short).collect();
    if added.is_empty() {
        base.join(", ")
    } else {
        format!("{} + {}", base.join(", "), added.join(", "))
    }
}

/// The identity provider refused the requested scopes.
#[derive(Debug)]
struct InvalidScope;

impl std::fmt::Display for InvalidScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the identity provider refused the requested scopes (invalid_scope)"
        )
    }
}

impl std::error::Error for InvalidScope {}

const CALLBACK_PATH: &str = "/callback";
const DEFAULT_CALLBACK_PORT: u16 = 19847;
const AUTH_TIMEOUT_SECS: u64 = 300;

#[derive(Debug, Deserialize)]
struct TokenResponse {
    sign_in_url: Option<String>,
    access_token: Option<String>,
    id_token: Option<String>,
    refresh_token: Option<String>,
    #[serde(default)]
    success: bool,
    message: Option<String>,
}

/// Execute login flow: get sign-in URL, open browser, catch callback, exchange code for tokens
pub async fn execute_login(api_endpoint: String, scope: Option<String>) -> Result<()> {
    let scopes = login_scopes(scope.as_deref());
    println!("Requesting scopes: {}", scope_preview(&scopes));
    // `--scope` always signs in again, so the new token's auth_time starts the
    // 60-minute window even when the browser still has a session.
    let prompt = scope.is_some().then_some("login");
    match login_once(&api_endpoint, &scopes, prompt).await {
        Err(e) if e.downcast_ref::<InvalidScope>().is_some() && scope.is_none() => {
            println!(
                "{}",
                "The identity provider does not offer the iw/ scopes yet; signing in without them."
                    .yellow()
            );
            login_once(&api_endpoint, BASE_LOGIN_SCOPES, None).await
        }
        result => result,
    }
}

async fn login_once(api_endpoint: &str, scopes: &str, prompt: Option<&str>) -> Result<()> {
    let api_endpoint = api_endpoint.to_string();
    println!("{}", "Starting OAuth login flow...".bright_blue());

    // Step 1: Get the sign-in URL from the API
    println!("Requesting sign-in URL...");
    let client = reqwest::Client::builder()
        .user_agent(env_utils::http_user_agent())
        .build()?;

    let token_url = format!("{}/api/v1/auth/token", api_endpoint.trim_end_matches('/'));

    let is_local_endpoint =
        api_endpoint.contains("127.0.0.1") || api_endpoint.contains("localhost");

    // Check cloud provider credentials availability
    let (has_credentials, mut region) = match http_client::http_auth::get_auth_context().await {
        Ok(ctx) => ctx,
        Err(e) => {
            if is_local_endpoint {
                return store_local_tokens(&api_endpoint);
            }
            return Err(e).context("Failed to check cloud credentials");
        }
    };

    if !has_credentials {
        if is_local_endpoint {
            return store_local_tokens(&api_endpoint);
        }
        return Err(anyhow!(
            "No cloud credentials found. Configure credentials or use a local endpoint."
        ));
    }

    // Always attempt to discover region from the API metadata
    // This supports both standard regional endpoints and multi-region custom domains
    println!(
        "{}",
        "Discovering API region from metadata endpoint...".dimmed()
    );
    let meta_url = format!("{}/api/v1/meta", api_endpoint.trim_end_matches('/'));

    // NOTE: The /meta endpoint MUST be unauthenticated because we cannot sign the request
    // until we know which region we are talking to (bootstrap problem).
    match client
        .get(&meta_url)
        .timeout(std::time::Duration::from_secs(3))
        .send()
        .await
    {
        Ok(resp) => {
            if resp.status().is_success() {
                if let Ok(json) = resp.json::<serde_json::Value>().await {
                    if let Some(r) = json.get("region").and_then(|v| v.as_str()) {
                        if r != region {
                            println!(
                                "{}",
                                format!("✓ Discovered region '{}' from metadata", r).green()
                            );
                            region = r.to_string();
                        } else {
                            println!(
                                "{}",
                                format!("✓ Confirmed region '{}' from metadata", r).green()
                            );
                        }
                    }
                }
            } else {
                println!(
                    "{}",
                    format!(
                        "Warning: Metadata endpoint returned status {}. Proceeding with configured region: {}",
                        resp.status(),
                        region
                    )
                    .yellow()
                );
            }
        }
        Err(e) => {
            println!(
                "{}",
                format!(
                    "Warning: Failed to discover region metadata ({}). Proceeding with configured region: {}",
                    e, region
                )
                .yellow()
            );
        }
    }

    // Step 2: Bind the callback server on a fixed port (must match the IdP's registered
    // redirect URI). Override with INFRAWEAVE_CALLBACK_PORT if needed.
    let callback_port: u16 = std::env::var("INFRAWEAVE_CALLBACK_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_CALLBACK_PORT);

    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    let listener = TcpListener::bind(format!("127.0.0.1:{}", callback_port)).context(format!(
        "Failed to bind to localhost:{}. Is another process using this port?",
        callback_port
    ))?;
    let redirect_uri = format!("http://localhost:{}{}", callback_port, CALLBACK_PATH);

    println!(
        "{}",
        format!(
            "Starting local server on http://localhost:{}...",
            callback_port
        )
        .bright_blue()
    );

    // Generate PKCE code verifier and challenge (RFC 7636)
    let code_verifier = generate_pkce_verifier();
    let code_challenge = generate_pkce_challenge(&code_verifier);

    // Make the first request to get the sign-in URL
    let mut body = serde_json::json!({
        "redirect_uri": redirect_uri,
        "code_challenge": code_challenge,
        "code_challenge_method": "S256",
        "scope": scopes,
    });
    if let Some(prompt) = prompt {
        body["prompt"] = serde_json::json!(prompt);
    }
    let (status, response_text) = http_client::http_auth::call_authenticated_http_raw(
        "POST",
        &token_url,
        Some(body),
        Some(&region),
    )
    .await
    .context("Failed to request sign-in URL")?;

    if !(200..300).contains(&status) {
        return Err(anyhow!(
            "API request failed with status {} (region: {}): {}",
            status,
            region,
            response_text
        ));
    }

    let token_response: TokenResponse = serde_json::from_str(&response_text).context(format!(
        "Failed to parse sign-in URL response. Response body: {}",
        response_text
    ))?;

    if !token_response.success {
        return Err(anyhow!(
            "Failed to get sign-in URL: {}",
            token_response.message.unwrap_or_default()
        ));
    }

    let sign_in_url = token_response
        .sign_in_url
        .ok_or_else(|| anyhow!("No sign-in URL in response"))?;

    println!("{} {}", "Sign-in URL:".green(), sign_in_url);

    // Generate a random state parameter to prevent CSRF attacks
    let oauth_state: String = {
        let mut rng = rand::rng();
        (0..32)
            .map(|_| {
                let idx = rng.random_range(0..36);
                if idx < 10 {
                    (b'0' + idx) as char
                } else {
                    (b'a' + idx - 10) as char
                }
            })
            .collect()
    };
    let expected_state = oauth_state.clone();

    // Spawn a server thread that loops to handle preflight/favicon requests until the code is received.
    thread::spawn(move || {
        // Set a timeout so the thread doesn't hang forever if the main thread gives up
        listener
            .set_nonblocking(false)
            .expect("Cannot set blocking");
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(AUTH_TIMEOUT_SECS + 10);

        while std::time::Instant::now() < deadline {
            let (mut stream, _) = match listener.accept() {
                Ok(conn) => conn,
                Err(_) => break,
            };

            let buf_reader = BufReader::new(&stream);
            let request_line = buf_reader.lines().next();

            let line = match request_line {
                Some(Ok(l)) => l,
                _ => continue,
            };

            // Validate the request path matches CALLBACK_PATH
            let expected_prefix = format!("GET {}", CALLBACK_PATH);
            if !line.starts_with(&expected_prefix) {
                let body = "<html><body><h1>Not Found</h1></body></html>";
                let response = format!("HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                let _ = stream.write_all(response.as_bytes());
                continue;
            }

            // Parse query parameters from the request line
            let (query_start, http_start) = match (line.find('?'), line.find(" HTTP/")) {
                (Some(q), Some(h)) => (q, h),
                _ => {
                    let body = "<html><body><h1>Error</h1><p>No authorization code found.</p></body></html>";
                    let response = format!("HTTP/1.1 400 Bad Request\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                    let _ = stream.write_all(response.as_bytes());
                    continue;
                }
            };

            let query = &line[query_start + 1..http_start];
            let params: std::collections::HashMap<String, String> =
                url::form_urlencoded::parse(query.as_bytes())
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();

            // Validate state parameter to prevent CSRF
            match params.get("state") {
                Some(state) if state == &expected_state => {}
                _ => {
                    let body = "<html><body><h1>Error</h1><p>Invalid or missing state parameter.</p></body></html>";
                    let response = format!("HTTP/1.1 400 Bad Request\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                    let _ = stream.write_all(response.as_bytes());
                    continue;
                }
            }

            if let Some(code) = params.get("code") {
                let body = "<html><body><h1>Login Successful!</h1><p>You can close this window and return to the CLI.</p></body></html>";
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                let _ = stream.write_all(response.as_bytes());
                let _ = tx.send(Ok(code.clone()));
                return;
            }

            // The IdP redirected back with an error (e.g. invalid_scope).
            if let Some(error) = params.get("error") {
                let body = "<html><body><h1>Sign-in failed</h1><p>Return to the CLI for details.</p></body></html>";
                let response = format!("HTTP/1.1 400 Bad Request\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                let _ = stream.write_all(response.as_bytes());
                let _ = tx.send(Err(error.clone()));
                return;
            }

            let body =
                "<html><body><h1>Error</h1><p>No authorization code found.</p></body></html>";
            let response = format!("HTTP/1.1 400 Bad Request\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
            let _ = stream.write_all(response.as_bytes());
        }
    });

    // Step 3: Open browser (append state to the sign-in URL)
    let sign_in_url_with_state = if sign_in_url.contains('?') {
        format!("{}&state={}", sign_in_url, oauth_state)
    } else {
        format!("{}?state={}", sign_in_url, oauth_state)
    };

    println!("{}", "Opening browser...".bright_blue());
    if let Err(e) = webbrowser::open(&sign_in_url_with_state) {
        eprintln!(
            "{} {}",
            "Warning: Could not open browser automatically:".yellow(),
            e
        );
        println!("\n{}", "Please open this URL manually:".yellow());
        println!("{}\n", sign_in_url_with_state.bright_cyan());
    }

    // Step 4: Wait for callback
    println!("{}", "Waiting for authentication callback...".bright_blue());
    let code = match rx
        .recv_timeout(std::time::Duration::from_secs(AUTH_TIMEOUT_SECS))
        .context("Timeout waiting for authentication (5 minutes)")?
    {
        Ok(code) => code,
        Err(error) if error == "invalid_scope" => return Err(InvalidScope.into()),
        Err(error) => return Err(anyhow!("Sign-in failed: {}", error)),
    };

    println!("{}", "✓ Authorization code received".green());

    // Step 5: Exchange code for tokens
    println!("Exchanging code for tokens...");

    let exchange_body = serde_json::json!({
        "code": code,
        "redirect_uri": redirect_uri,
        "code_verifier": code_verifier,
    });

    let (status, response_text) = http_client::http_auth::call_authenticated_http_raw(
        "POST",
        &token_url,
        Some(exchange_body),
        Some(&region),
    )
    .await
    .context("Failed to exchange code for tokens")?;

    if !(200..300).contains(&status) {
        return Err(anyhow!(
            "Token exchange failed with status {}: {}",
            status,
            response_text
        ));
    }

    let token_response: TokenResponse = serde_json::from_str(&response_text).context(format!(
        "Failed to parse token response. Response body: {}",
        response_text
    ))?;

    if !token_response.success {
        return Err(anyhow!(
            "Failed to exchange code for tokens: {}",
            token_response.message.unwrap_or_default()
        ));
    }

    let access_token = token_response
        .access_token
        .ok_or_else(|| anyhow!("No access token in response"))?;
    let id_token = token_response
        .id_token
        .ok_or_else(|| anyhow!("No ID token in response"))?;

    // Parse JWT to get expiration time
    let expires_at = extract_jwt_expiration(&access_token).ok();

    // Step 6: Store tokens
    let tokens = StoredTokens {
        access_token: access_token.clone(),
        id_token: id_token.clone(),
        refresh_token: token_response.refresh_token,
        expires_at,
        api_endpoint: api_endpoint.clone(),
        region: Some(region),
        method: Some(AuthMethod::Interactive),
        ci_source: None,
    };

    store_tokens(&tokens)?;

    println!("{}", "✓ Login successful! Tokens stored.".green());
    println!(
        "{}",
        format!("Token file: {}", get_token_path()?.display()).dimmed()
    );
    println!(
        "{}",
        format!("API endpoint configured: {}", api_endpoint).dimmed()
    );

    Ok(())
}

/// Store tokens for local/unauthenticated mode
fn store_local_tokens(api_endpoint: &str) -> Result<()> {
    println!(
        "{}",
        "No cloud credentials needed for local endpoint. Storing API endpoint for local mode."
            .yellow()
    );
    let tokens = StoredTokens {
        access_token: http_client::LOCAL_TOKEN.to_string(),
        id_token: http_client::LOCAL_TOKEN.to_string(),
        refresh_token: None,
        expires_at: None,
        api_endpoint: api_endpoint.to_string(),
        region: None,
        method: Some(AuthMethod::Interactive),
        ci_source: None,
    };
    store_tokens(&tokens)?;
    println!("{}", "✓ API endpoint configured.".green());
    println!("{}", format!("API endpoint: {}", api_endpoint).dimmed());
    Ok(())
}

/// Check if user is logged in (has non-expired tokens)
pub fn is_logged_in() -> bool {
    match load_tokens() {
        Ok(tokens) => {
            if let Some(expires_at) = tokens.expires_at {
                let now = chrono::Utc::now().timestamp();
                return now < expires_at;
            }
            true
        }
        Err(_) => false,
    }
}

/// Get the current bearer token (for use in API calls) without renewing it.
pub fn get_id_token() -> Result<String> {
    let tokens = load_tokens()?;

    if let Some(expires_at) = tokens.expires_at {
        let now = chrono::Utc::now().timestamp();
        if now >= expires_at {
            return Err(anyhow!(
                "Token has expired. Please run `infraweave login` to re-authenticate."
            ));
        }
    }

    Ok(tokens.bearer_token().to_string())
}

/// Get the current bearer token, renewing it if it has expired (refresh token
/// for interactive logins, a new OIDC exchange for CI logins).
pub async fn get_id_token_or_refresh() -> Result<String> {
    http_client::get_bearer_token().await
}

/// Non-interactive login for CI jobs: obtain an OIDC token from the CI system
/// and exchange it for an InfraWeave access token.
pub async fn execute_ci_login(
    api_endpoint: String,
    oidc_token_file: Option<PathBuf>,
    audience: String,
    scope: Option<String>,
) -> Result<()> {
    let env = CiEnv::from_process();
    let ci_source = ci_auth::resolve_ci_source(oidc_token_file.as_deref(), &audience, scope, &env)?;

    println!(
        "{}",
        format!("Exchanging CI OIDC token from {}...", ci_source.describe()).bright_blue()
    );
    let tokens = ci_auth::ci_login(&api_endpoint, &ci_source, &env).await?;
    store_tokens(&tokens)?;

    println!("{}", "✓ CI login successful! Token stored.".green());
    if let Some(expires_at) = tokens.expires_at {
        if let Some(when) = chrono::DateTime::from_timestamp(expires_at, 0) {
            println!(
                "{}",
                format!(
                    "Token expires at {} (renewed automatically on expiry)",
                    when.to_rfc3339()
                )
                .dimmed()
            );
        }
    }
    println!(
        "{}",
        format!("Token file: {}", get_token_path()?.display()).dimmed()
    );
    println!(
        "{}",
        format!("API endpoint configured: {}", api_endpoint).dimmed()
    );
    Ok(())
}

/// Generate a PKCE code verifier (RFC 7636 §4.1).
/// 32 random bytes → 43-char base64url string (no padding).
fn generate_pkce_verifier() -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let mut buf = [0u8; 32];
    rand::fill(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

/// Derive the PKCE code challenge from a verifier (RFC 7636 §4.2).
/// challenge = BASE64URL(SHA256(verifier))
fn generate_pkce_challenge(verifier: &str) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    use sha2::{Digest, Sha256};
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_login_scopes_are_single_space_separated() {
        // Sent as the `scope` parameter: no newlines, tabs or empty entries.
        assert!(DEFAULT_LOGIN_SCOPES
            .split(' ')
            .all(|s| !s.is_empty() && !s.contains(char::is_whitespace)));
    }

    #[test]
    fn login_scopes_add_the_requested_scopes_to_the_default() {
        assert_eq!(login_scopes(None), DEFAULT_LOGIN_SCOPES);
        assert!(!DEFAULT_LOGIN_SCOPES.contains("iw/plan"));
        assert_eq!(
            login_scopes(Some("iw/apply iw/destroy iw/module:publish")),
            format!(
                "{} iw/apply iw/destroy iw/module:publish",
                DEFAULT_LOGIN_SCOPES
            )
        );
        assert_eq!(
            login_scopes(Some("iw/apply,iw/plan, iw/destroy")),
            format!("{} iw/apply iw/plan iw/destroy", DEFAULT_LOGIN_SCOPES)
        );
        // Defaults and repeats are not added twice.
        assert_eq!(
            login_scopes(Some("openid iw/read iw/apply iw/apply")),
            format!("{} iw/apply", DEFAULT_LOGIN_SCOPES)
        );
    }

    #[test]
    fn login_scopes_send_scopes_as_given() {
        // No prefix is added: a bare `apply` is not `iw/apply`.
        assert_eq!(
            login_scopes(Some("apply")),
            format!("{} apply", DEFAULT_LOGIN_SCOPES)
        );
    }

    #[test]
    fn scope_preview_lists_the_default_then_what_was_added() {
        assert_eq!(
            scope_preview(DEFAULT_LOGIN_SCOPES),
            "read, graph, logs, changes, cost"
        );
        assert_eq!(
            scope_preview(&login_scopes(Some("iw/apply,iw/destroy"))),
            "read, graph, logs, changes, cost + apply, destroy"
        );
    }

    #[test]
    fn test_pkce_challenge_matches_rfc7636_example() {
        // RFC 7636 Appendix B
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            generate_pkce_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(generate_pkce_verifier().len(), 43);
    }
}
