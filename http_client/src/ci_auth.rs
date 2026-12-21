//! Non-interactive CI login: obtain an OIDC token from the CI system and
//! exchange it at `/api/v1/auth/exchange` (RFC 8693 token exchange) for an
//! InfraWeave access token.
//!
//! Tokens are never printed or logged by this module.

use crate::tokens::{extract_jwt_expiration, AuthMethod, StoredTokens};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Audience requested from GitHub Actions when none is given.
pub const DEFAULT_CI_AUDIENCE: &str = "infraweave";
/// Env var holding a ready-made CI OIDC token.
pub const OIDC_TOKEN_ENV: &str = "INFRAWEAVE_OIDC_TOKEN";
const GITHUB_REQUEST_URL_ENV: &str = "ACTIONS_ID_TOKEN_REQUEST_URL";
const GITHUB_REQUEST_TOKEN_ENV: &str = "ACTIONS_ID_TOKEN_REQUEST_TOKEN";

const GRANT_TYPE_TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const SUBJECT_TOKEN_TYPE_JWT: &str = "urn:ietf:params:oauth:token-type:jwt";

/// Renew CI tokens this many seconds before they expire, so a token does not
/// lapse between the local check and the server receiving the request.
pub const CI_RENEWAL_SKEW_SECS: i64 = 60;

/// Where the CI OIDC token is read from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CiTokenSource {
    /// Read from a file (re-read on every exchange, so a CI system that
    /// rotates the file keeps working).
    File { path: PathBuf },
    /// Read from `INFRAWEAVE_OIDC_TOKEN`.
    Env,
    /// Requested from the GitHub Actions OIDC provider.
    GithubActions { audience: String },
}

/// A token source plus the scope to request, as stored in the tokens file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiSource {
    #[serde(flatten)]
    pub source: CiTokenSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl CiSource {
    /// Short human-readable description (never contains a token).
    pub fn describe(&self) -> String {
        match &self.source {
            CiTokenSource::File { path } => format!("token file {}", path.display()),
            CiTokenSource::Env => format!("{} environment variable", OIDC_TOKEN_ENV),
            CiTokenSource::GithubActions { audience } => {
                format!("GitHub Actions OIDC (audience '{}')", audience)
            }
        }
    }
}

/// Snapshot of the CI-related environment variables. Passed in explicitly so
/// source selection can be tested without mutating the process environment.
#[derive(Clone, Default)]
pub struct CiEnv {
    pub oidc_token: Option<String>,
    pub github_request_url: Option<String>,
    pub github_request_token: Option<String>,
}

impl CiEnv {
    pub fn from_process() -> Self {
        fn non_empty(name: &str) -> Option<String> {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        }
        Self {
            oidc_token: non_empty(OIDC_TOKEN_ENV),
            github_request_url: non_empty(GITHUB_REQUEST_URL_ENV),
            github_request_token: non_empty(GITHUB_REQUEST_TOKEN_ENV),
        }
    }

    fn has_github_actions(&self) -> bool {
        self.github_request_url.is_some() && self.github_request_token.is_some()
    }
}

/// Pick the OIDC token source: `--oidc-token-file`, then `INFRAWEAVE_OIDC_TOKEN`,
/// then GitHub Actions auto-detection.
pub fn resolve_ci_source(
    token_file: Option<&Path>,
    audience: &str,
    scope: Option<String>,
    env: &CiEnv,
) -> Result<CiSource> {
    let scope = scope
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let source = if let Some(path) = token_file {
        // Store an absolute path so a later re-exchange from another working
        // directory reads the same file.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        CiTokenSource::File { path }
    } else if env.oidc_token.is_some() {
        CiTokenSource::Env
    } else if env.has_github_actions() {
        CiTokenSource::GithubActions {
            audience: audience.to_string(),
        }
    } else {
        return Err(no_source_error(env));
    };

    Ok(CiSource { source, scope })
}

/// Source to use for automatic CI login when no tokens file exists, or `None`
/// if the environment does not look like a CI job with an OIDC token.
pub fn auto_ci_source(env: &CiEnv) -> Option<CiSource> {
    resolve_ci_source(None, DEFAULT_CI_AUDIENCE, None, env).ok()
}

fn no_source_error(env: &CiEnv) -> anyhow::Error {
    let mut msg = String::from(
        "No CI OIDC token found. Provide one of:\n\
         \x20 1. --oidc-token-file <PATH>: a file containing the OIDC token\n\
         \x20 2. the INFRAWEAVE_OIDC_TOKEN environment variable set to the OIDC token\n\
         \x20 3. run inside GitHub Actions with `permissions: id-token: write` on the job or workflow,\n\
         \x20    which provides ACTIONS_ID_TOKEN_REQUEST_URL and ACTIONS_ID_TOKEN_REQUEST_TOKEN",
    );
    if env.github_request_url.is_some() != env.github_request_token.is_some() {
        msg.push_str(
            "\nOnly one of ACTIONS_ID_TOKEN_REQUEST_URL / ACTIONS_ID_TOKEN_REQUEST_TOKEN is set; \
             both are required.",
        );
    }
    anyhow!(msg)
}

/// Build the GitHub Actions OIDC request URL. The base URL from GitHub
/// already has a query string, so the audience is appended as another
/// (URL-encoded) query parameter.
pub fn github_oidc_request_url(base: &str, audience: &str) -> Result<String> {
    let mut url = reqwest::Url::parse(base).context("ACTIONS_ID_TOKEN_REQUEST_URL is not a URL")?;
    url.query_pairs_mut().append_pair("audience", audience);
    Ok(url.into())
}

/// Get a CI OIDC token from `source`.
pub async fn fetch_oidc_token(source: &CiTokenSource, env: &CiEnv) -> Result<String> {
    let token = match source {
        CiTokenSource::File { path } => std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read OIDC token file {}", path.display()))?
            .trim()
            .to_string(),
        CiTokenSource::Env => env
            .oidc_token
            .clone()
            .ok_or_else(|| anyhow!("{} is not set", OIDC_TOKEN_ENV))?,
        CiTokenSource::GithubActions { audience } => fetch_github_oidc_token(audience, env).await?,
    };
    if token.is_empty() {
        return Err(anyhow!(
            "The OIDC token from {} is empty",
            CiSource {
                source: source.clone(),
                scope: None
            }
            .describe()
        ));
    }
    Ok(token)
}

async fn fetch_github_oidc_token(audience: &str, env: &CiEnv) -> Result<String> {
    let (Some(base), Some(request_token)) = (&env.github_request_url, &env.github_request_token)
    else {
        return Err(anyhow!(
            "GitHub Actions OIDC is not available: ACTIONS_ID_TOKEN_REQUEST_URL and \
             ACTIONS_ID_TOKEN_REQUEST_TOKEN must be set. Add `permissions: id-token: write` \
             to the job or workflow."
        ));
    };
    let url = github_oidc_request_url(base, audience)?;

    #[derive(Deserialize)]
    struct GithubTokenResponse {
        value: String,
    }

    // Not shared_client(): that one sends the x-infraweave-ci secret, which is
    // only meant for the InfraWeave API.
    let response = reqwest::Client::builder()
        .user_agent(env_utils::http_user_agent())
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .context("Failed to build HTTP client")?
        .get(&url)
        .header("Authorization", format!("bearer {}", request_token))
        .header("Accept", "application/json; api-version=2.0")
        .send()
        .await
        .context("Failed to request an OIDC token from GitHub Actions")?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(anyhow!(
            "GitHub Actions OIDC token request failed (HTTP {}): {}",
            status.as_u16(),
            truncate(&body, 300)
        ));
    }
    let parsed: GithubTokenResponse = response
        .json()
        .await
        .context("Failed to parse GitHub Actions OIDC token response")?;
    Ok(parsed.value)
}

#[derive(Deserialize)]
struct ExchangeResponse {
    access_token: String,
    #[serde(default)]
    expires_in: Option<i64>,
}

#[derive(Deserialize)]
struct OAuthError {
    error: Option<String>,
    error_description: Option<String>,
}

fn exchange_request_body(subject_token: &str, scope: Option<&str>) -> serde_json::Value {
    let mut body = serde_json::json!({
        "grant_type": GRANT_TYPE_TOKEN_EXCHANGE,
        "subject_token": subject_token,
        "subject_token_type": SUBJECT_TOKEN_TYPE_JWT,
    });
    if let Some(scope) = scope {
        body["scope"] = serde_json::Value::String(scope.to_string());
    }
    body
}

/// Turn a non-2xx exchange response into a message with a hint.
fn exchange_error_message(status: u16, body: &str) -> String {
    let detail = match serde_json::from_str::<OAuthError>(body) {
        Ok(OAuthError {
            error: Some(error),
            error_description,
        }) => match error_description {
            Some(desc) if !desc.is_empty() => format!("{}: {}", error, desc),
            _ => error,
        },
        _ if body.trim().is_empty() => "(empty response body)".to_string(),
        _ => truncate(body.trim(), 300),
    };
    let hint = match status {
        400 => Some(
            "the exchange request was rejected; check that the OIDC token is a JWT and that --scope is valid.",
        ),
        401 => Some(
            "the CI OIDC token was not accepted: it may be expired, issued by a provider this \
             environment does not trust, or have the wrong audience (see --audience, default 'infraweave').",
        ),
        403 => Some(
            "the token is valid but this repository/workflow is not allowed to use InfraWeave; \
             check the publish grants configured for it.",
        ),
        404 => Some(
            "this API does not have /api/v1/auth/exchange; check the endpoint URL or upgrade the server.",
        ),
        502 => Some(
            "the server could not obtain an access token from its identity provider; retry, and \
             contact the platform team if it persists.",
        ),
        503 => Some("CI token exchange is not configured on this InfraWeave environment."),
        _ => None,
    };
    match hint {
        Some(hint) => format!(
            "Token exchange failed (HTTP {}): {}\nHint: {}",
            status, detail, hint
        ),
        None => format!("Token exchange failed (HTTP {}): {}", status, detail),
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}...", s.chars().take(max).collect::<String>())
    }
}

/// Exchange a CI OIDC token for an InfraWeave access token. Returns the access
/// token and its expiry (unix seconds), if known.
pub async fn exchange_oidc_token(
    api_endpoint: &str,
    subject_token: &str,
    scope: Option<&str>,
) -> Result<(String, Option<i64>)> {
    let url = format!(
        "{}/api/v1/auth/exchange",
        api_endpoint.trim_end_matches('/')
    );
    let response = crate::client::shared_client()
        .post(&url)
        .header("Accept", "application/json")
        .json(&exchange_request_body(subject_token, scope))
        .send()
        .await
        .with_context(|| format!("Failed to call token exchange endpoint {}", url))?;

    let status = response.status();
    let body = response
        .text()
        .await
        .context("Failed to read token exchange response")?;
    if !status.is_success() {
        return Err(anyhow!(exchange_error_message(status.as_u16(), &body)));
    }

    let parsed: ExchangeResponse =
        serde_json::from_str(&body).context("Failed to parse token exchange response")?;
    let expires_at = extract_jwt_expiration(&parsed.access_token)
        .ok()
        .or_else(|| {
            parsed
                .expires_in
                .map(|secs| chrono::Utc::now().timestamp() + secs)
        });
    Ok((parsed.access_token, expires_at))
}

/// Fetch an OIDC token from `ci_source`, exchange it, and build the tokens to store.
pub async fn ci_login(
    api_endpoint: &str,
    ci_source: &CiSource,
    env: &CiEnv,
) -> Result<StoredTokens> {
    let subject_token = fetch_oidc_token(&ci_source.source, env)
        .await
        .with_context(|| format!("Failed to get CI OIDC token from {}", ci_source.describe()))?;
    let (access_token, expires_at) =
        exchange_oidc_token(api_endpoint, &subject_token, ci_source.scope.as_deref()).await?;
    Ok(StoredTokens {
        id_token: access_token.clone(),
        access_token,
        refresh_token: None,
        expires_at,
        api_endpoint: api_endpoint.to_string(),
        region: None,
        method: Some(AuthMethod::Ci),
        ci_source: Some(ci_source.clone()),
        oidc_client: None,
    })
}

/// Whether a CI token should be renewed before use. Uses `expires_at`, falling
/// back to the JWT `exp`; a token with no known expiry is used as-is.
pub fn ci_token_needs_renewal(tokens: &StoredTokens, now: i64) -> bool {
    let exp = tokens
        .expires_at
        .or_else(|| extract_jwt_expiration(&tokens.access_token).ok());
    match exp {
        Some(exp) => now + CI_RENEWAL_SKEW_SECS >= exp,
        None => false,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::tokens::tests::make_jwt;

    fn env(oidc: bool, gh_url: bool, gh_token: bool) -> CiEnv {
        CiEnv {
            oidc_token: oidc.then(|| "oidc".to_string()),
            github_request_url: gh_url
                .then(|| "https://token.actions.example/x?api-version=2.0".to_string()),
            github_request_token: gh_token.then(|| "req".to_string()),
        }
    }

    #[test]
    fn token_file_takes_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("oidc");
        let src = resolve_ci_source(Some(&file), "aud", None, &env(true, true, true)).unwrap();
        assert_eq!(src.source, CiTokenSource::File { path: file });
    }

    #[test]
    fn relative_token_file_is_stored_absolute() {
        let src = resolve_ci_source(
            Some(Path::new("oidc.jwt")),
            "aud",
            None,
            &env(false, false, false),
        )
        .unwrap();
        match src.source {
            CiTokenSource::File { path } => assert!(path.is_absolute()),
            other => panic!("unexpected source {:?}", other),
        }
    }

    #[test]
    fn env_token_beats_github_actions() {
        let src = resolve_ci_source(None, "aud", None, &env(true, true, true)).unwrap();
        assert_eq!(src.source, CiTokenSource::Env);
    }

    #[test]
    fn github_actions_used_when_both_vars_set() {
        let src =
            resolve_ci_source(None, "my-aud", Some("a b".into()), &env(false, true, true)).unwrap();
        assert_eq!(
            src.source,
            CiTokenSource::GithubActions {
                audience: "my-aud".into()
            }
        );
        assert_eq!(src.scope.as_deref(), Some("a b"));
    }

    #[test]
    fn blank_scope_is_dropped() {
        let src =
            resolve_ci_source(None, "aud", Some("  ".into()), &env(true, false, false)).unwrap();
        assert!(src.scope.is_none());
    }

    #[test]
    fn no_source_explains_options() {
        let err = resolve_ci_source(None, "aud", None, &env(false, false, false)).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("--oidc-token-file"));
        assert!(msg.contains("INFRAWEAVE_OIDC_TOKEN"));
        assert!(msg.contains("id-token: write"));
        assert!(!msg.contains("both are required"));

        let err = resolve_ci_source(None, "aud", None, &env(false, true, false)).unwrap_err();
        assert!(err.to_string().contains("both are required"));
    }

    #[test]
    fn auto_source_only_in_ci_environments() {
        assert!(auto_ci_source(&env(false, false, false)).is_none());
        assert!(auto_ci_source(&env(false, true, false)).is_none());
        assert_eq!(
            auto_ci_source(&env(false, true, true)).unwrap().source,
            CiTokenSource::GithubActions {
                audience: DEFAULT_CI_AUDIENCE.into()
            }
        );
        assert_eq!(
            auto_ci_source(&env(true, false, false)).unwrap().source,
            CiTokenSource::Env
        );
    }

    #[test]
    fn github_url_appends_encoded_audience() {
        assert_eq!(
            github_oidc_request_url("https://gh.example/token?api-version=2.0", "infraweave")
                .unwrap(),
            "https://gh.example/token?api-version=2.0&audience=infraweave"
        );
        assert_eq!(
            github_oidc_request_url("https://gh.example/token", "api://my aud&x").unwrap(),
            "https://gh.example/token?audience=api%3A%2F%2Fmy+aud%26x"
        );
        assert!(github_oidc_request_url("not a url", "aud").is_err());
    }

    #[tokio::test]
    async fn file_source_is_trimmed_and_empty_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oidc");
        std::fs::write(&path, "  abc.def.ghi\n").unwrap();
        let source = CiTokenSource::File { path: path.clone() };
        assert_eq!(
            fetch_oidc_token(&source, &CiEnv::default()).await.unwrap(),
            "abc.def.ghi"
        );

        std::fs::write(&path, "\n").unwrap();
        assert!(fetch_oidc_token(&source, &CiEnv::default())
            .await
            .unwrap_err()
            .to_string()
            .contains("empty"));
    }

    #[tokio::test]
    async fn env_source_reads_snapshot() {
        assert_eq!(
            fetch_oidc_token(&CiTokenSource::Env, &env(true, false, false))
                .await
                .unwrap(),
            "oidc"
        );
        assert!(fetch_oidc_token(&CiTokenSource::Env, &CiEnv::default())
            .await
            .is_err());
    }

    #[test]
    fn exchange_body_omits_scope_unless_given() {
        let body = exchange_request_body("jwt", None);
        assert_eq!(body["grant_type"], GRANT_TYPE_TOKEN_EXCHANGE);
        assert_eq!(body["subject_token_type"], SUBJECT_TOKEN_TYPE_JWT);
        assert_eq!(body["subject_token"], "jwt");
        assert!(body.get("scope").is_none());
        assert_eq!(exchange_request_body("jwt", Some("a b"))["scope"], "a b");
    }

    #[test]
    fn exchange_errors_include_oauth_fields_and_hints() {
        let msg = exchange_error_message(
            403,
            r#"{"error":"access_denied","error_description":"repo not granted"}"#,
        );
        assert!(msg.contains("HTTP 403"));
        assert!(msg.contains("access_denied: repo not granted"));
        assert!(msg.contains("publish grants"));

        assert!(exchange_error_message(401, r#"{"error":"invalid_token"}"#).contains("audience"));
        assert!(exchange_error_message(503, "").contains("not configured"));
        assert!(exchange_error_message(503, "").contains("(empty response body)"));
        assert!(exchange_error_message(500, "<html>boom</html>").contains("<html>boom</html>"));
    }

    /// Serve one HTTP request on a random local port with a canned response.
    /// Returns the base URL and a handle yielding the raw request text.
    pub(crate) fn one_shot_server(
        status: u16,
        body: &'static str,
    ) -> (String, std::thread::JoinHandle<String>) {
        // reqwest panics when it builds a client without a crypto provider.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = stream.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).to_string();
                if let Some(header_end) = text.find("\r\n\r\n") {
                    let content_length = text[..header_end]
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if buf.len() >= header_end + 4 + content_length || n == 0 {
                        break;
                    }
                }
            }
            let response = format!(
                "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                status,
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).unwrap();
            String::from_utf8_lossy(&buf).to_string()
        });
        (base, handle)
    }

    #[tokio::test]
    async fn exchange_posts_unauthenticated_and_parses_success() {
        let (base, handle) = one_shot_server(
            200,
            r#"{"access_token":"opaque-token","issued_token_type":"urn:ietf:params:oauth:token-type:access_token","token_type":"Bearer","expires_in":3600,"scope":"x"}"#,
        );
        let before = chrono::Utc::now().timestamp();
        let (token, expires_at) =
            exchange_oidc_token(&format!("{}/", base), "subject.jwt.x", Some("x"))
                .await
                .unwrap();
        assert_eq!(token, "opaque-token");
        // Not a JWT, so expiry falls back to now + expires_in.
        let expires_at = expires_at.unwrap();
        assert!(expires_at >= before + 3600 && expires_at <= before + 3600 + 5);

        let request = handle.join().unwrap();
        assert!(request.starts_with("POST /api/v1/auth/exchange HTTP/1.1"));
        assert!(!request.to_ascii_lowercase().contains("authorization:"));
        let body = &request[request.find("\r\n\r\n").unwrap() + 4..];
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["subject_token"], "subject.jwt.x");
        assert_eq!(body["scope"], "x");
    }

    #[tokio::test]
    async fn github_actions_token_request() {
        let (base, handle) = one_shot_server(200, r#"{"count":1,"value":"gh.oidc.jwt"}"#);
        let env = CiEnv {
            oidc_token: None,
            github_request_url: Some(format!("{}/token?api-version=2.0", base)),
            github_request_token: Some("request-secret".into()),
        };
        let source = CiTokenSource::GithubActions {
            audience: "infraweave".into(),
        };
        assert_eq!(
            fetch_oidc_token(&source, &env).await.unwrap(),
            "gh.oidc.jwt"
        );

        let request = handle.join().unwrap();
        assert!(request.starts_with("GET /token?api-version=2.0&audience=infraweave HTTP/1.1"));
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("authorization: bearer request-secret"));
        assert!(lower.contains("accept: application/json; api-version=2.0"));
    }

    #[tokio::test]
    async fn exchange_surfaces_oauth_error() {
        let (base, handle) = one_shot_server(
            403,
            r#"{"error":"access_denied","error_description":"workflow not allowed"}"#,
        );
        let err = exchange_oidc_token(&base, "subject", None)
            .await
            .unwrap_err();
        let msg = format!("{:#}", err);
        assert!(msg.contains("HTTP 403"));
        assert!(msg.contains("access_denied: workflow not allowed"));
        assert!(!msg.contains("subject"));
        handle.join().unwrap();
    }

    fn ci_tokens(expires_at: Option<i64>, access_token: &str) -> StoredTokens {
        StoredTokens {
            access_token: access_token.into(),
            id_token: access_token.into(),
            refresh_token: None,
            expires_at,
            api_endpoint: "https://api.example.com".into(),
            region: None,
            method: Some(AuthMethod::Ci),
            ci_source: Some(CiSource {
                source: CiTokenSource::Env,
                scope: None,
            }),
            oidc_client: None,
        }
    }

    #[test]
    fn renewal_decision_uses_skew() {
        let now = 1_000_000;
        assert!(!ci_token_needs_renewal(
            &ci_tokens(Some(now + 3600), "x"),
            now
        ));
        assert!(!ci_token_needs_renewal(
            &ci_tokens(Some(now + CI_RENEWAL_SKEW_SECS + 1), "x"),
            now
        ));
        assert!(ci_token_needs_renewal(
            &ci_tokens(Some(now + CI_RENEWAL_SKEW_SECS), "x"),
            now
        ));
        assert!(ci_token_needs_renewal(&ci_tokens(Some(now - 10), "x"), now));
    }

    #[test]
    fn renewal_decision_falls_back_to_jwt_exp() {
        let now = 1_000_000;
        let fresh = make_jwt(&format!(r#"{{"exp":{}}}"#, now + 3600));
        let stale = make_jwt(&format!(r#"{{"exp":{}}}"#, now + 5));
        assert!(!ci_token_needs_renewal(&ci_tokens(None, &fresh), now));
        assert!(ci_token_needs_renewal(&ci_tokens(None, &stale), now));
        // No expiry information at all: use as-is and let the server decide.
        assert!(!ci_token_needs_renewal(&ci_tokens(None, "opaque"), now));
    }
}
