//! CI workload login: RFC 8693-style token exchange.
//!
//! `POST /api/v1/auth/exchange` takes an OIDC JWT minted by a CI system (e.g.
//! GitHub Actions), verifies it against a configured set of trusted issuers,
//! asks a Rego authz what the workload may do, and trades it for an M2M
//! access token from the platform's token endpoint (Cognito
//! `client_credentials`). The authz's claims are passed to the Cognito pre
//! token generation trigger through `aws_client_metadata`, which copies the
//! allowlisted ones into the access token.
//!
//! The route sits outside any API Gateway authorizer: the subject token *is*
//! the credential, and it is verified here. See [`README.md`](README.md) for
//! configuration and the authz contract.

use anyhow::{anyhow, Result};
use axum::{
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use jsonwebtoken::{
    jwk::{AlgorithmParameters, Jwk, JwkSet, PublicKeyUse},
    Algorithm, DecodingKey, Validation,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    str::FromStr,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::parameter_cache::{ttl_from_env, ParameterCache};
use crate::publish_auth::json_to_rego_value;

pub(crate) const GRANT_TYPE_TOKEN_EXCHANGE: &str =
    "urn:ietf:params:oauth:grant-type:token-exchange";
pub(crate) const SUBJECT_TOKEN_TYPE_JWT: &str = "urn:ietf:params:oauth:token-type:jwt";
pub(crate) const ISSUED_TOKEN_TYPE_ACCESS_TOKEN: &str =
    "urn:ietf:params:oauth:token-type:access_token";

pub(crate) const PRINCIPAL_CLAIM: &str = "infraweave:principal";
pub(crate) const GRANTS_CLAIM: &str = "infraweave:grants";
pub(crate) const REF_CLAIM: &str = "infraweave:ref";
pub(crate) const WORKFLOW_REF_CLAIM: &str = "infraweave:workflow_ref";

const TRUSTED_ISSUERS_ENV: &str = "AUTH_EXCHANGE_TRUSTED_ISSUERS";
/// The access table, which holds the exchange authz.
const ACCESS_TABLE_ENV: &str = "AUTH_ACCESS_TABLE_NAME";
const CLIENT_ID_ENV: &str = "M2M_CLIENT_ID";
const CLIENT_SECRET_PARAMETER_ENV: &str = "M2M_CLIENT_SECRET_PARAMETER";
const TOKEN_ENDPOINT_ENV: &str = "M2M_TOKEN_ENDPOINT";
const PARAMETER_CACHE_TTL_ENV: &str = "AUTH_EXCHANGE_PARAMETER_CACHE_TTL_SECONDS";

/// Upper bound on the subject token, well above any real CI OIDC token.
const MAX_SUBJECT_TOKEN_BYTES: usize = 16 * 1024;
/// Clock skew tolerated on `exp`, `nbf` and `iat`.
const JWT_LEEWAY_SECONDS: u64 = 30;
const JWKS_CACHE_TTL: Duration = Duration::from_secs(600);
/// Minimum gap between JWKS fetches for one issuer when a `kid` is unknown
/// (or a previous fetch failed), so junk tokens cannot drive refetches.
const JWKS_MIN_REFETCH_INTERVAL: Duration = Duration::from_secs(60);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_HTTP_BODY_BYTES: usize = 1024 * 1024;
const MAX_PRINCIPAL_CHARS: usize = 512;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Failure modes, each mapped to one OAuth error. The `String` is detail for
/// the logs only; responses carry a fixed, generic description.
#[derive(Debug)]
pub(crate) enum ExchangeError {
    /// 400 `invalid_request`
    InvalidRequest(String),
    /// 401 `invalid_token`
    InvalidToken(String),
    /// 403 `access_denied`
    AccessDenied(String),
    /// 503 `temporarily_unavailable`: the exchange is not configured.
    Unavailable(String),
    /// 502 `server_error`: parameter store, JWKS, authz or token endpoint failure.
    Upstream(String),
}

impl ExchangeError {
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::InvalidRequest(_) => StatusCode::BAD_REQUEST,
            Self::InvalidToken(_) => StatusCode::UNAUTHORIZED,
            Self::AccessDenied(_) => StatusCode::FORBIDDEN,
            Self::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::Upstream(_) => StatusCode::BAD_GATEWAY,
        }
    }

    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "invalid_request",
            Self::InvalidToken(_) => "invalid_token",
            Self::AccessDenied(_) => "access_denied",
            Self::Unavailable(_) => "temporarily_unavailable",
            Self::Upstream(_) => "server_error",
        }
    }

    fn description(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "The token exchange request is malformed.",
            Self::InvalidToken(_) => "The subject token is not valid.",
            Self::AccessDenied(_) => "The subject token is not authorized for this exchange.",
            Self::Unavailable(_) => "Token exchange is not available.",
            Self::Upstream(_) => "Token exchange failed.",
        }
    }

    pub(crate) fn detail(&self) -> &str {
        match self {
            Self::InvalidRequest(d)
            | Self::InvalidToken(d)
            | Self::AccessDenied(d)
            | Self::Unavailable(d)
            | Self::Upstream(d) => d,
        }
    }

    pub(crate) fn body(&self) -> Value {
        json!({
            "error": self.code(),
            "error_description": self.description(),
        })
    }
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustedIssuerSpec {
    audience: String,
    algorithms: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrustedIssuer {
    pub(crate) audience: String,
    pub(crate) algorithms: Vec<Algorithm>,
}

/// Parse `AUTH_EXCHANGE_TRUSTED_ISSUERS`. Empty input yields an empty map.
/// Issuers must be https, audiences non-empty, and algorithms asymmetric.
pub(crate) fn parse_trusted_issuers(raw: &str) -> Result<BTreeMap<String, TrustedIssuer>> {
    if raw.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    let specs: BTreeMap<String, TrustedIssuerSpec> = serde_json::from_str(raw)
        .map_err(|e| anyhow!("{} is not a valid JSON object: {}", TRUSTED_ISSUERS_ENV, e))?;

    let mut issuers = BTreeMap::new();
    for (issuer, spec) in specs {
        if !is_https_url(&issuer) {
            return Err(anyhow!("trusted issuer '{}' must be an https URL", issuer));
        }
        if spec.audience.trim().is_empty() {
            return Err(anyhow!("trusted issuer '{}' has an empty audience", issuer));
        }
        if spec.algorithms.is_empty() {
            return Err(anyhow!("trusted issuer '{}' lists no algorithms", issuer));
        }
        let mut algorithms = Vec::with_capacity(spec.algorithms.len());
        for name in &spec.algorithms {
            let algorithm = Algorithm::from_str(name).map_err(|_| {
                anyhow!(
                    "trusted issuer '{}' lists unknown algorithm '{}'",
                    issuer,
                    name
                )
            })?;
            if !is_asymmetric(algorithm) {
                return Err(anyhow!(
                    "trusted issuer '{}' lists symmetric algorithm '{}'; only asymmetric algorithms are accepted",
                    issuer,
                    name
                ));
            }
            if !algorithms.contains(&algorithm) {
                algorithms.push(algorithm);
            }
        }
        issuers.insert(
            issuer,
            TrustedIssuer {
                audience: spec.audience,
                algorithms,
            },
        );
    }
    Ok(issuers)
}

fn is_asymmetric(algorithm: Algorithm) -> bool {
    !matches!(
        algorithm,
        Algorithm::HS256 | Algorithm::HS384 | Algorithm::HS512
    )
}

fn is_https_url(url: &str) -> bool {
    url.strip_prefix("https://")
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
}

/// Everything the exchange needs from the environment. The client secret is
/// only a parameter *name*; it and the authz (from the access table) are read
/// lazily, after the subject token has been verified.
#[derive(Debug, Clone)]
pub(crate) struct ExchangeConfig {
    pub(crate) issuers: BTreeMap<String, TrustedIssuer>,
    pub(crate) client_id: String,
    pub(crate) client_secret_parameter: String,
    /// `M2M_TOKEN_ENDPOINT`; when unset the backend's default (the token
    /// bridge's discovered endpoint) is used.
    pub(crate) token_endpoint: Option<String>,
}

impl ExchangeConfig {
    pub(crate) fn from_env() -> Result<Self, ExchangeError> {
        let issuers =
            parse_trusted_issuers(&env_non_empty(TRUSTED_ISSUERS_ENV).unwrap_or_default())
                .map_err(|e| ExchangeError::Unavailable(e.to_string()))?;
        if issuers.is_empty() {
            return Err(ExchangeError::Unavailable(format!(
                "{} is unset or empty",
                TRUSTED_ISSUERS_ENV
            )));
        }
        required_env(ACCESS_TABLE_ENV)?;
        Ok(Self {
            issuers,
            client_id: required_env(CLIENT_ID_ENV)?,
            client_secret_parameter: required_env(CLIENT_SECRET_PARAMETER_ENV)?,
            token_endpoint: env_non_empty(TOKEN_ENDPOINT_ENV),
        })
    }
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn required_env(name: &str) -> Result<String, ExchangeError> {
    env_non_empty(name).ok_or_else(|| ExchangeError::Unavailable(format!("{} is unset", name)))
}

// ---------------------------------------------------------------------------
// Backend (network + parameter store), injectable for tests
// ---------------------------------------------------------------------------

/// A token endpoint call. `body` is the exact
/// `application/x-www-form-urlencoded` request body.
#[derive(Clone)]
pub(crate) struct TokenEndpointRequest {
    pub(crate) endpoint: String,
    pub(crate) client_id: String,
    pub(crate) client_secret: String,
    pub(crate) body: String,
}

impl std::fmt::Debug for TokenEndpointRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenEndpointRequest")
            .field("endpoint", &self.endpoint)
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .field("body", &self.body)
            .finish()
    }
}

pub(crate) struct TokenEndpointResponse {
    pub(crate) status: u16,
    pub(crate) body: String,
}

/// Side effects of the exchange. Production uses [`HttpBackend`]; tests
/// substitute an in-memory fake so nothing touches the network.
pub(crate) trait ExchangeBackend: Sync {
    /// GET a JSON document (OIDC discovery or JWKS).
    fn get_json(&self, url: &str) -> impl Future<Output = Result<Value>> + Send;
    /// Read a value from the cloud parameter store (the client secret).
    fn read_parameter(&self, name: &str) -> impl Future<Output = Result<String>> + Send;
    /// The exchange Rego authz text (access table, `PK = AUTHZ#exchange`).
    fn read_exchange_authz(&self) -> impl Future<Output = Result<String>> + Send;
    /// Token endpoint to use when `M2M_TOKEN_ENDPOINT` is unset.
    fn default_token_endpoint(&self) -> impl Future<Output = Result<String>> + Send;
    /// POST the client credentials request to the token endpoint.
    fn post_token_request(
        &self,
        request: TokenEndpointRequest,
    ) -> impl Future<Output = Result<TokenEndpointResponse>> + Send;
}

pub(crate) struct HttpBackend;

static PARAMETER_CACHE: ParameterCache = ParameterCache::new("token exchange");

fn http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .connect_timeout(HTTP_CONNECT_TIMEOUT)
        // Discovery/JWKS URLs are checked to be https before fetching; a
        // redirect would bypass that check.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| anyhow!("failed to build HTTP client: {}", e))?;
    Ok(CLIENT.get_or_init(|| client))
}

async fn read_limited_body(response: reqwest::Response) -> Result<String> {
    let bytes = response
        .bytes()
        .await
        .map_err(|e| anyhow!("failed to read response body: {}", e))?;
    if bytes.len() > MAX_HTTP_BODY_BYTES {
        return Err(anyhow!(
            "response body exceeds {} bytes",
            MAX_HTTP_BODY_BYTES
        ));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

impl ExchangeBackend for HttpBackend {
    async fn get_json(&self, url: &str) -> Result<Value> {
        let response = http_client()?
            .get(url)
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| anyhow!("GET {} failed: {}", url, e))?;
        let status = response.status();
        if !status.is_success() {
            return Err(anyhow!("GET {} returned status {}", url, status));
        }
        let body = read_limited_body(response).await?;
        serde_json::from_str(&body).map_err(|e| anyhow!("GET {} returned invalid JSON: {}", url, e))
    }

    async fn read_parameter(&self, name: &str) -> Result<String> {
        PARAMETER_CACHE
            .get_or_load(name, ttl_from_env(PARAMETER_CACHE_TTL_ENV, 300))
            .await
    }

    async fn read_exchange_authz(&self) -> Result<String> {
        crate::access::AccessContext::current()
            .exchange_authz()
            .await
    }

    async fn default_token_endpoint(&self) -> Result<String> {
        crate::auth_handler::oidc_token_endpoint().await
    }

    async fn post_token_request(
        &self,
        request: TokenEndpointRequest,
    ) -> Result<TokenEndpointResponse> {
        let response = http_client()?
            .post(&request.endpoint)
            .basic_auth(&request.client_id, Some(&request.client_secret))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ACCEPT, "application/json")
            .body(request.body)
            .send()
            .await
            .map_err(|e| anyhow!("POST {} failed: {}", request.endpoint, e))?;
        let status = response.status().as_u16();
        let body = read_limited_body(response).await?;
        Ok(TokenEndpointResponse { status, body })
    }
}

// ---------------------------------------------------------------------------
// JWKS cache
// ---------------------------------------------------------------------------

struct JwksEntry {
    keys: Option<JwkSet>,
    fetched_at: Option<Instant>,
    last_attempt: Instant,
}

/// Per-issuer JWKS cache. Keys are reused for [`JWKS_CACHE_TTL`]; an unknown
/// `kid` triggers at most one refetch per [`JWKS_MIN_REFETCH_INTERVAL`].
pub(crate) struct JwksCache {
    entries: Mutex<BTreeMap<String, JwksEntry>>,
}

static JWKS_CACHE: JwksCache = JwksCache::new();

impl JwksCache {
    pub(crate) const fn new() -> Self {
        Self {
            entries: Mutex::new(BTreeMap::new()),
        }
    }

    async fn key_for<B: ExchangeBackend>(
        &self,
        backend: &B,
        issuer: &str,
        kid: &str,
    ) -> Result<Jwk, ExchangeError> {
        let (cached_keys, may_fetch) = {
            let mut entries = self
                .entries
                .lock()
                .map_err(|_| ExchangeError::Upstream("JWKS cache mutex poisoned".into()))?;
            let now = Instant::now();
            let entry = entries.get(issuer);
            let cached_keys = entry.and_then(|e| {
                e.fetched_at
                    .filter(|at| now.duration_since(*at) < JWKS_CACHE_TTL)
                    .and(e.keys.clone())
            });
            if let Some(key) = cached_keys.as_ref().and_then(|keys| keys.find(kid)) {
                return Ok(key.clone());
            }
            let may_fetch = entry
                .is_none_or(|e| now.duration_since(e.last_attempt) >= JWKS_MIN_REFETCH_INTERVAL);
            if may_fetch {
                // Record the attempt up front so concurrent requests with
                // unknown kids do not all fetch.
                let entry = entries.entry(issuer.to_string()).or_insert(JwksEntry {
                    keys: None,
                    fetched_at: None,
                    last_attempt: now,
                });
                entry.last_attempt = now;
            }
            (cached_keys, may_fetch)
        };

        if !may_fetch {
            return Err(match cached_keys {
                Some(_) => ExchangeError::InvalidToken(format!(
                    "kid '{}' not in cached JWKS for issuer and refetch is rate-limited",
                    kid
                )),
                None => ExchangeError::Upstream(
                    "JWKS unavailable for issuer (recent fetch failed)".into(),
                ),
            });
        }

        let keys = fetch_jwks(backend, issuer).await?;
        let key = keys.find(kid).cloned();
        if let Ok(mut entries) = self.entries.lock() {
            let entry = entries.entry(issuer.to_string()).or_insert(JwksEntry {
                keys: None,
                fetched_at: None,
                last_attempt: Instant::now(),
            });
            entry.keys = Some(keys);
            entry.fetched_at = Some(Instant::now());
        }
        key.ok_or_else(|| {
            ExchangeError::InvalidToken(format!("kid '{}' not found in issuer JWKS", kid))
        })
    }
}

/// OIDC discovery -> `jwks_uri` -> JWKS. Both URLs must be https and the
/// discovery document must name the same issuer.
async fn fetch_jwks<B: ExchangeBackend>(
    backend: &B,
    issuer: &str,
) -> Result<JwkSet, ExchangeError> {
    let discovery_url = format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    );
    if !is_https_url(&discovery_url) {
        return Err(ExchangeError::Upstream(format!(
            "discovery URL '{}' is not https",
            discovery_url
        )));
    }
    let discovery = backend
        .get_json(&discovery_url)
        .await
        .map_err(|e| ExchangeError::Upstream(format!("OIDC discovery failed: {}", e)))?;
    if discovery.get("issuer").and_then(Value::as_str) != Some(issuer) {
        return Err(ExchangeError::Upstream(
            "OIDC discovery document names a different issuer".into(),
        ));
    }
    let jwks_uri = discovery
        .get("jwks_uri")
        .and_then(Value::as_str)
        .ok_or_else(|| ExchangeError::Upstream("OIDC discovery document has no jwks_uri".into()))?;
    if !is_https_url(jwks_uri) {
        return Err(ExchangeError::Upstream(format!(
            "jwks_uri '{}' is not https",
            jwks_uri
        )));
    }
    let jwks = backend
        .get_json(jwks_uri)
        .await
        .map_err(|e| ExchangeError::Upstream(format!("JWKS fetch failed: {}", e)))?;
    let raw_keys = jwks
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| ExchangeError::Upstream("JWKS document has no keys array".into()))?;
    // Parse keys one by one so a single unsupported key does not take the whole
    // set down. Unknown key types and malformed keys parse as `Other`; drop them
    // so they cannot shadow a usable key with the same `kid`.
    let keys = raw_keys
        .iter()
        .filter_map(|key| serde_json::from_value::<Jwk>(key.clone()).ok())
        .filter(|key| !matches!(key.algorithm, AlgorithmParameters::Other(_)))
        .collect();
    Ok(JwkSet { keys })
}

// ---------------------------------------------------------------------------
// Request / response
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct RawExchangeRequest {
    grant_type: Option<String>,
    subject_token: Option<String>,
    subject_token_type: Option<String>,
    scope: Option<String>,
}

struct ExchangeRequest {
    subject_token: String,
    requested_scopes: Vec<String>,
}

fn parse_request(body: &[u8]) -> Result<ExchangeRequest, ExchangeError> {
    let raw: RawExchangeRequest = serde_json::from_slice(body).map_err(|e| {
        ExchangeError::InvalidRequest(format!("body is not a valid JSON request: {}", e))
    })?;

    if let Some(grant_type) = raw.grant_type.as_deref() {
        if grant_type != GRANT_TYPE_TOKEN_EXCHANGE {
            return Err(ExchangeError::InvalidRequest(format!(
                "unsupported grant_type '{}'",
                truncate(grant_type, 100)
            )));
        }
    }
    if let Some(token_type) = raw.subject_token_type.as_deref() {
        if token_type != SUBJECT_TOKEN_TYPE_JWT {
            return Err(ExchangeError::InvalidRequest(format!(
                "unsupported subject_token_type '{}'",
                truncate(token_type, 100)
            )));
        }
    }
    let subject_token = raw
        .subject_token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .ok_or_else(|| ExchangeError::InvalidRequest("subject_token is required".into()))?;
    if subject_token.len() > MAX_SUBJECT_TOKEN_BYTES {
        return Err(ExchangeError::InvalidRequest(format!(
            "subject_token exceeds {} bytes",
            MAX_SUBJECT_TOKEN_BYTES
        )));
    }

    let mut requested_scopes = Vec::new();
    for scope in raw.scope.as_deref().unwrap_or("").split_whitespace() {
        if !is_scope_token(scope) {
            return Err(ExchangeError::InvalidRequest(
                "scope contains invalid characters".into(),
            ));
        }
        if !requested_scopes.iter().any(|s| s == scope) {
            requested_scopes.push(scope.to_string());
        }
    }

    Ok(ExchangeRequest {
        subject_token,
        requested_scopes,
    })
}

/// RFC 6749 `scope-token = 1*( %x21 / %x23-5B / %x5D-7E )`.
fn is_scope_token(scope: &str) -> bool {
    !scope.is_empty()
        && scope
            .bytes()
            .all(|b| b == 0x21 || (0x23..=0x5B).contains(&b) || (0x5D..=0x7E).contains(&b))
}

#[derive(Serialize)]
pub(crate) struct ExchangeResponse {
    pub(crate) access_token: String,
    pub(crate) issued_token_type: &'static str,
    pub(crate) token_type: &'static str,
    pub(crate) expires_in: u64,
    pub(crate) scope: String,
}

impl std::fmt::Debug for ExchangeResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExchangeResponse")
            .field("access_token", &"<redacted>")
            .field("issued_token_type", &self.issued_token_type)
            .field("token_type", &self.token_type)
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Subject token verification
// ---------------------------------------------------------------------------

/// Verify the subject token against its (trusted) issuer and return the
/// claims. Nothing read from the token is trusted before this returns.
async fn verify_subject_token<B: ExchangeBackend>(
    token: &str,
    config: &ExchangeConfig,
    backend: &B,
    jwks: &JwksCache,
    log_ctx: &mut LogContext,
) -> Result<(String, Map<String, Value>), ExchangeError> {
    // Untrusted peek: only to route to an issuer and pick a key.
    let header = jsonwebtoken::decode_header(token)
        .map_err(|e| ExchangeError::InvalidToken(format!("malformed JWT header: {}", e)))?;
    let unverified = jsonwebtoken::dangerous::insecure_decode::<Value>(token)
        .map_err(|e| ExchangeError::InvalidToken(format!("malformed JWT payload: {}", e)))?;
    let issuer = unverified
        .claims
        .get("iss")
        .and_then(Value::as_str)
        .ok_or_else(|| ExchangeError::InvalidToken("JWT has no iss claim".into()))?
        .to_string();
    log_ctx.issuer = Some(truncate(&issuer, 200));

    let trusted = config
        .issuers
        .get(&issuer)
        .ok_or_else(|| ExchangeError::InvalidToken("issuer is not trusted".into()))?;
    if !trusted.algorithms.contains(&header.alg) {
        return Err(ExchangeError::InvalidToken(format!(
            "algorithm {:?} is not allowed for issuer",
            header.alg
        )));
    }
    let kid = header
        .kid
        .as_deref()
        .ok_or_else(|| ExchangeError::InvalidToken("JWT header has no kid".into()))?;

    let jwk = jwks.key_for(backend, &issuer, kid).await?;
    if let Some(key_algorithm) = jwk.common.key_algorithm {
        if Algorithm::from_str(&key_algorithm.to_string()).ok() != Some(header.alg) {
            return Err(ExchangeError::InvalidToken(format!(
                "JWK algorithm {} does not match token algorithm {:?}",
                key_algorithm, header.alg
            )));
        }
    }
    if matches!(
        jwk.common.public_key_use,
        Some(ref key_use) if *key_use != PublicKeyUse::Signature
    ) {
        return Err(ExchangeError::InvalidToken(
            "JWK is not a signing key".into(),
        ));
    }
    let decoding_key = DecodingKey::from_jwk(&jwk)
        .map_err(|e| ExchangeError::InvalidToken(format!("unusable JWK: {}", e)))?;

    let mut validation = Validation::new(header.alg);
    validation.algorithms = trusted.algorithms.clone();
    validation.set_issuer(&[issuer.as_str()]);
    validation.set_audience(&[trusted.audience.as_str()]);
    validation.set_required_spec_claims(&["exp", "iss", "aud"]);
    validation.validate_exp = true;
    validation.validate_nbf = true;
    validation.validate_aud = true;
    validation.leeway = JWT_LEEWAY_SECONDS;

    let verified =
        jsonwebtoken::decode::<Value>(token, &decoding_key, &validation).map_err(|e| {
            ExchangeError::InvalidToken(format!("JWT verification failed: {:?}", e.kind()))
        })?;
    let Value::Object(claims) = verified.claims else {
        return Err(ExchangeError::InvalidToken(
            "JWT payload is not an object".into(),
        ));
    };

    // jsonwebtoken does not look at iat; reject tokens issued in the future.
    if let Some(iat) = claims.get("iat") {
        let iat = iat
            .as_f64()
            .ok_or_else(|| ExchangeError::InvalidToken("iat is not a number".into()))?;
        if iat > (unix_now() + JWT_LEEWAY_SECONDS) as f64 {
            return Err(ExchangeError::InvalidToken("iat is in the future".into()));
        }
    }

    Ok((issuer, claims))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Authz
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub(crate) struct AuthzExchangeDecision {
    pub(crate) allow: bool,
    pub(crate) claims: Map<String, Value>,
    pub(crate) scopes: Vec<String>,
}

pub(crate) fn authz_input(
    issuer: &str,
    claims: &Map<String, Value>,
    requested_scopes: &[String],
) -> Value {
    json!({
        "issuer": issuer,
        "claims": claims,
        "requested_scopes": requested_scopes,
    })
}

/// Evaluate `package infraweave.exchange`. `allow` defaults to false; when
/// allowed, `claims` (object) and `scopes` (array or set of strings) are read.
pub(crate) fn evaluate_authz(authz: &str, input: &Value) -> Result<AuthzExchangeDecision> {
    let mut engine = regorus::Engine::new();
    engine.add_policy("token_exchange.rego".to_string(), authz.to_string())?;
    engine.set_input(json_to_rego_value(input)?);

    let allow = match query_rule(&mut engine, "data.infraweave.exchange.allow")? {
        None => false,
        Some(regorus::Value::Bool(allow)) => allow,
        Some(other) => {
            return Err(anyhow!(
                "exchange authz returned non-boolean allow value: {:?}",
                other
            ))
        }
    };
    if !allow {
        return Ok(AuthzExchangeDecision::default());
    }

    let claims = match query_rule(&mut engine, "data.infraweave.exchange.claims")? {
        None => Map::new(),
        Some(value) => match serde_json::to_value(&value)? {
            Value::Object(map) => map,
            other => return Err(anyhow!("exchange authz claims is not an object: {}", other)),
        },
    };

    let scopes = match query_rule(&mut engine, "data.infraweave.exchange.scopes")? {
        None => Vec::new(),
        Some(value) => match serde_json::to_value(&value)? {
            Value::Array(items) => items
                .into_iter()
                .map(|item| match item {
                    Value::String(s) => Ok(s),
                    other => Err(anyhow!("exchange authz scope is not a string: {}", other)),
                })
                .collect::<Result<Vec<_>>>()?,
            other => {
                return Err(anyhow!(
                    "exchange authz scopes is not an array or set: {}",
                    other
                ))
            }
        },
    };

    Ok(AuthzExchangeDecision {
        allow,
        claims,
        scopes,
    })
}

pub(crate) fn query_rule(
    engine: &mut regorus::Engine,
    query: &str,
) -> Result<Option<regorus::Value>> {
    let results = engine.eval_query(query.to_string(), false)?;
    Ok(results
        .result
        .first()
        .and_then(|r| r.expressions.first())
        .map(|e| e.value.clone())
        .filter(|v| *v != regorus::Value::Undefined))
}

/// Claim keys the Cognito pre token generation trigger copies into the access
/// token. Anything else from the authz is rejected before calling Cognito.
pub(crate) fn allowed_claim_keys() -> [String; 5] {
    [
        PRINCIPAL_CLAIM.to_string(),
        GRANTS_CLAIM.to_string(),
        REF_CLAIM.to_string(),
        WORKFLOW_REF_CLAIM.to_string(),
        crate::auth_handler::allowed_projects_claim_key(),
    ]
}

/// Check the authz's claims against the trigger contract and return the
/// principal.
pub(crate) fn validate_authz_claims(claims: &Map<String, Value>) -> Result<String, ExchangeError> {
    let allowed = allowed_claim_keys();
    let projects_key = crate::auth_handler::allowed_projects_claim_key();

    for (key, value) in claims {
        if !allowed.contains(key) {
            return Err(ExchangeError::AccessDenied(format!(
                "authz emitted claim '{}' which is not in the allowlist",
                truncate(key, 100)
            )));
        }
        let shape_ok = match value {
            Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Object(_) => true,
            Value::Array(items) => items.iter().all(Value::is_string),
            Value::Null => false,
        };
        if !shape_ok {
            return Err(ExchangeError::AccessDenied(format!(
                "authz claim '{}' must be a string, number, bool, array of strings or object",
                key
            )));
        }
    }

    let principal = match claims.get(PRINCIPAL_CLAIM) {
        Some(Value::String(p))
            if !p.trim().is_empty() && p.chars().count() <= MAX_PRINCIPAL_CHARS =>
        {
            p.clone()
        }
        Some(_) => {
            return Err(ExchangeError::AccessDenied(format!(
                "authz claim '{}' must be a non-empty string of at most {} characters",
                PRINCIPAL_CLAIM, MAX_PRINCIPAL_CHARS
            )))
        }
        None => {
            return Err(ExchangeError::AccessDenied(format!(
                "authz did not emit '{}'",
                PRINCIPAL_CLAIM
            )))
        }
    };

    if let Some(projects) = claims.get(&projects_key) {
        // The API splits this claim on commas (see http_authz::ensure_access).
        let valid = projects.as_str().is_some_and(|s| {
            s.split(',').all(|p| {
                let p = p.trim();
                !p.is_empty() && !p.chars().any(char::is_whitespace)
            })
        });
        if !valid {
            return Err(ExchangeError::AccessDenied(format!(
                "authz claim '{}' must be a comma-separated string of project ids",
                projects_key
            )));
        }
    }

    Ok(principal)
}

/// Authz scopes, narrowed to the requested ones when the caller asked for
/// any. Sorted and de-duplicated.
pub(crate) fn grant_scopes(authz_scopes: &[String], requested: &[String]) -> Vec<String> {
    let authz: BTreeSet<&str> = authz_scopes
        .iter()
        .map(String::as_str)
        .filter(|s| is_scope_token(s))
        .collect();
    if requested.is_empty() {
        return authz.into_iter().map(str::to_string).collect();
    }
    let requested: BTreeSet<&str> = requested.iter().map(String::as_str).collect();
    authz
        .intersection(&requested)
        .map(|s| s.to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// Token endpoint
// ---------------------------------------------------------------------------

/// Form body for Cognito's `client_credentials` grant. Client metadata
/// values are strings, so the claims object is JSON-encoded into the
/// `infraweave_claims` value and the metadata object is JSON-encoded again
/// into `aws_client_metadata`.
///
/// Object and array claim values are sent as JSON strings. API Gateway's JWT
/// authorizer hands claims to the Lambda as strings and flattens arrays and
/// objects into a non-JSON form, so a structured claim (e.g. `infraweave:grants`)
/// would reach the publish policy unparseable. A JSON string survives the trip and
/// the policy decodes it (`json.unmarshal`, see publish_auth/m2m_bridge_raw.rego).
pub(crate) fn token_request_body(scopes: &[String], claims: &Map<String, Value>) -> Result<String> {
    let claims: Map<String, Value> = claims
        .iter()
        .map(|(key, value)| {
            let value = match value {
                Value::Object(_) | Value::Array(_) => Value::String(serde_json::to_string(value)?),
                other => other.clone(),
            };
            Ok((key.clone(), value))
        })
        .collect::<Result<_>>()?;
    let claims_json = serde_json::to_string(&claims)?;
    let metadata = serde_json::to_string(&json!({ "infraweave_claims": claims_json }))?;
    let scope = scopes.join(" ");
    let pairs = [
        ("grant_type", "client_credentials"),
        ("scope", scope.as_str()),
        ("aws_client_metadata", metadata.as_str()),
    ];
    Ok(pairs
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("&"))
}

fn parse_token_response(
    response: TokenEndpointResponse,
    granted: &[String],
) -> Result<ExchangeResponse, ExchangeError> {
    if !(200..300).contains(&response.status) {
        return Err(ExchangeError::Upstream(format!(
            "token endpoint returned status {}: {}",
            response.status,
            truncate(&response.body, 1024)
        )));
    }
    let body: Value = serde_json::from_str(&response.body).map_err(|e| {
        ExchangeError::Upstream(format!("token endpoint returned invalid JSON: {}", e))
    })?;
    let access_token = body
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| {
            ExchangeError::Upstream("token endpoint response has no access_token".into())
        })?
        .to_string();
    let expires_in = body
        .get("expires_in")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            ExchangeError::Upstream("token endpoint response has no integer expires_in".into())
        })?;
    let scope = body
        .get("scope")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| granted.join(" "));

    Ok(ExchangeResponse {
        access_token,
        issued_token_type: ISSUED_TOKEN_TYPE_ACCESS_TOKEN,
        token_type: "Bearer",
        expires_in,
        scope,
    })
}

// ---------------------------------------------------------------------------
// Exchange
// ---------------------------------------------------------------------------

#[derive(Default)]
struct LogContext {
    issuer: Option<String>,
    principal: Option<String>,
    scopes: Option<String>,
}

/// Run the full exchange. Logs one line with the decision; never logs the
/// subject token, the issued token or the client secret.
pub(crate) async fn exchange<B: ExchangeBackend>(
    body: &[u8],
    config: &ExchangeConfig,
    backend: &B,
    jwks: &JwksCache,
) -> Result<ExchangeResponse, ExchangeError> {
    let mut log_ctx = LogContext::default();
    let result = exchange_inner(body, config, backend, jwks, &mut log_ctx).await;
    let issuer = log_ctx.issuer.as_deref().unwrap_or("-");
    let principal = log_ctx.principal.as_deref().unwrap_or("-");
    match &result {
        Ok(response) => log::info!(
            "Token exchange decision=allow issuer={:?} principal={:?} scopes={:?} expires_in={}",
            issuer,
            principal,
            response.scope,
            response.expires_in
        ),
        Err(e) => {
            let scopes = log_ctx.scopes.as_deref().unwrap_or("-");
            let line = format!(
                "Token exchange decision=deny status={} error={} issuer={:?} principal={:?} scopes={:?} detail={}",
                e.status().as_u16(),
                e.code(),
                issuer,
                principal,
                scopes,
                e.detail()
            );
            match e {
                ExchangeError::Upstream(_) | ExchangeError::Unavailable(_) => {
                    log::error!("{}", line)
                }
                _ => log::info!("{}", line),
            }
        }
    }
    result
}

async fn exchange_inner<B: ExchangeBackend>(
    body: &[u8],
    config: &ExchangeConfig,
    backend: &B,
    jwks: &JwksCache,
    log_ctx: &mut LogContext,
) -> Result<ExchangeResponse, ExchangeError> {
    let request = parse_request(body)?;
    let (issuer, claims) =
        verify_subject_token(&request.subject_token, config, backend, jwks, log_ctx).await?;

    // Claims are trusted from here on.
    let authz = backend
        .read_exchange_authz()
        .await
        .map_err(|e| ExchangeError::Upstream(format!("exchange authz unavailable: {}", e)))?;
    let decision = evaluate_authz(
        &authz,
        &authz_input(&issuer, &claims, &request.requested_scopes),
    )
    .map_err(|e| ExchangeError::Upstream(format!("exchange authz evaluation failed: {}", e)))?;
    if !decision.allow {
        return Err(ExchangeError::AccessDenied(
            "authz denied the exchange".into(),
        ));
    }

    let principal = validate_authz_claims(&decision.claims)?;
    log_ctx.principal = Some(principal);

    let granted = grant_scopes(&decision.scopes, &request.requested_scopes);
    if granted.is_empty() {
        return Err(ExchangeError::AccessDenied(format!(
            "no scopes granted (authz={:?}, requested={:?})",
            decision.scopes, request.requested_scopes
        )));
    }
    log_ctx.scopes = Some(granted.join(" "));

    let client_secret = backend
        .read_parameter(&config.client_secret_parameter)
        .await
        .map_err(|e| ExchangeError::Upstream(format!("M2M client secret unavailable: {}", e)))?;
    let endpoint = match &config.token_endpoint {
        Some(endpoint) => endpoint.clone(),
        None => backend
            .default_token_endpoint()
            .await
            .map_err(|e| ExchangeError::Upstream(format!("token endpoint unavailable: {}", e)))?,
    };
    let body = token_request_body(&granted, &decision.claims)
        .map_err(|e| ExchangeError::Upstream(format!("failed to build token request: {}", e)))?;

    let response = backend
        .post_token_request(TokenEndpointRequest {
            endpoint,
            client_id: config.client_id.clone(),
            client_secret,
            body,
        })
        .await
        .map_err(|e| ExchangeError::Upstream(format!("token endpoint call failed: {}", e)))?;
    parse_token_response(response, &granted)
}

fn truncate(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_string()
    } else {
        let mut out: String = value.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}

// ---------------------------------------------------------------------------
// HTTP
// ---------------------------------------------------------------------------

fn no_store(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response
}

pub(crate) fn error_response(error: &ExchangeError) -> Response {
    no_store((error.status(), Json(error.body())).into_response())
}

/// Entry point for `POST /api/v1/auth/exchange`.
pub(crate) async fn handle_exchange(body: &[u8]) -> Response {
    let config = match ExchangeConfig::from_env() {
        Ok(config) => config,
        Err(e) => {
            log::warn!("Token exchange unavailable: {}", e.detail());
            return error_response(&e);
        }
    };
    match exchange(body, &config, &HttpBackend, &JWKS_CACHE).await {
        Ok(response) => no_store((StatusCode::OK, Json(response)).into_response()),
        Err(e) => error_response(&e),
    }
}

#[cfg(test)]
mod tests;
