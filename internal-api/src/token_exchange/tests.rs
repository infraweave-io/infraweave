use super::*;
use aws_lc_rs::{
    encoding::AsDer,
    rsa::{KeyPair, KeySize},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use jsonwebtoken::{EncodingKey, Header};
use std::collections::HashMap;
use std::sync::MutexGuard;

const EXCHANGE_GITHUB_REGO: &str = include_str!("exchange_github.rego");

const ISSUER: &str = "https://token.actions.githubusercontent.com";
const AUDIENCE: &str = "https://infraweave.example.com";
const JWKS_URI: &str = "https://token.actions.githubusercontent.com/.well-known/jwks";
const KID: &str = "test-key-1";
const SECRET_PARAMETER: &str = "/infraweave/test/m2m-client-secret";
const CLIENT_ID: &str = "bridge-client-id";
const CLIENT_SECRET: &str = "bridge-client-secret";
const TOKEN_ENDPOINT: &str = "https://auth.example.com/oauth2/token";
const DEFAULT_TOKEN_ENDPOINT: &str = "https://default.example.com/oauth2/token";

// Placeholders pinned in exchange_github.rego.
const ORG_ID: &str = "10000000";
const REPO_ID: &str = "100000001";
const SHARED_WORKFLOW: &str =
    "example-org/infraweave-workflows/.github/workflows/publish.yml@refs/heads/main";

/// `allowed_projects_claim_key()` reads an env var that auth_handler tests
/// change, so hold their lock while exercising claim validation.
fn env_guard() -> MutexGuard<'static, ()> {
    crate::auth_handler::tests::ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Keys and tokens
// ---------------------------------------------------------------------------

struct TestKeys {
    signing: EncodingKey,
    other: EncodingKey,
    jwk: Value,
}

fn generate_rsa_key() -> EncodingKey {
    let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let der = pair.as_der().unwrap();
    let b64 = STANDARD.encode(der.as_ref());
    let body = b64
        .as_bytes()
        .chunks(64)
        .map(|chunk| std::str::from_utf8(chunk).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        body
    );
    EncodingKey::from_rsa_pem(pem.as_bytes()).unwrap()
}

fn keys() -> &'static TestKeys {
    static KEYS: OnceLock<TestKeys> = OnceLock::new();
    KEYS.get_or_init(|| {
        let signing = generate_rsa_key();
        let other = generate_rsa_key();
        let mut jwk = Jwk::from_encoding_key(&signing, Algorithm::RS256).unwrap();
        jwk.common.key_id = Some(KID.to_string());
        jwk.common.public_key_use = Some(PublicKeyUse::Signature);
        TestKeys {
            signing,
            other,
            jwk: serde_json::to_value(&jwk).unwrap(),
        }
    })
}

fn github_claims() -> Value {
    let now = unix_now();
    json!({
        "iss": ISSUER,
        "aud": AUDIENCE,
        "sub": "repo:example-org/tf-module-aa:ref:refs/heads/main",
        "repository": "example-org/tf-module-aa",
        "repository_id": REPO_ID,
        "repository_owner": "example-org",
        "repository_owner_id": ORG_ID,
        "ref": "refs/heads/main",
        "ref_type": "branch",
        "event_name": "push",
        "job_workflow_ref": SHARED_WORKFLOW,
        "iat": now - 10,
        "nbf": now - 10,
        "exp": now + 300,
    })
}

fn sign_with(claims: &Value, algorithm: Algorithm, key: &EncodingKey, kid: Option<&str>) -> String {
    let mut header = Header::new(algorithm);
    header.kid = kid.map(str::to_string);
    jsonwebtoken::encode(&header, claims, key).unwrap()
}

fn sign(claims: &Value) -> String {
    sign_with(claims, Algorithm::RS256, &keys().signing, Some(KID))
}

fn request_body(token: &str, scope: Option<&str>) -> Vec<u8> {
    let mut body = json!({
        "grant_type": GRANT_TYPE_TOKEN_EXCHANGE,
        "subject_token": token,
        "subject_token_type": SUBJECT_TOKEN_TYPE_JWT,
    });
    if let Some(scope) = scope {
        body["scope"] = json!(scope);
    }
    serde_json::to_vec(&body).unwrap()
}

// ---------------------------------------------------------------------------
// Fake backend
// ---------------------------------------------------------------------------

struct FakeBackend {
    documents: HashMap<String, Value>,
    parameters: HashMap<String, String>,
    authz: Option<String>,
    token_status: u16,
    token_body: String,
    gets: Mutex<Vec<String>>,
    token_requests: Mutex<Vec<TokenEndpointRequest>>,
}

impl FakeBackend {
    fn with_authz(authz: &str) -> Self {
        let mut documents = HashMap::new();
        documents.insert(
            format!("{}/.well-known/openid-configuration", ISSUER),
            json!({ "issuer": ISSUER, "jwks_uri": JWKS_URI }),
        );
        documents.insert(
            JWKS_URI.to_string(),
            json!({ "keys": [keys().jwk.clone(), { "kty": "unsupported" }] }),
        );
        let mut parameters = HashMap::new();
        parameters.insert(SECRET_PARAMETER.to_string(), CLIENT_SECRET.to_string());
        Self {
            documents,
            parameters,
            authz: Some(authz.to_string()),
            token_status: 200,
            token_body: json!({
                "access_token": "m2m-access-token",
                "expires_in": 3600,
                "token_type": "Bearer",
                "scope": "iw/module:publish iw/read",
            })
            .to_string(),
            gets: Mutex::new(Vec::new()),
            token_requests: Mutex::new(Vec::new()),
        }
    }

    fn github() -> Self {
        Self::with_authz(EXCHANGE_GITHUB_REGO)
    }

    fn get_count(&self) -> usize {
        self.gets.lock().unwrap().len()
    }

    fn token_requests(&self) -> Vec<TokenEndpointRequest> {
        self.token_requests.lock().unwrap().clone()
    }
}

impl ExchangeBackend for FakeBackend {
    async fn get_json(&self, url: &str) -> Result<Value> {
        self.gets.lock().unwrap().push(url.to_string());
        self.documents
            .get(url)
            .cloned()
            .ok_or_else(|| anyhow!("404 {}", url))
    }

    async fn read_parameter(&self, name: &str) -> Result<String> {
        self.parameters
            .get(name)
            .cloned()
            .ok_or_else(|| anyhow!("parameter {} not found", name))
    }

    async fn read_exchange_authz(&self) -> Result<String> {
        self.authz
            .clone()
            .ok_or_else(|| anyhow!("no exchange authz item"))
    }

    async fn default_token_endpoint(&self) -> Result<String> {
        Ok(DEFAULT_TOKEN_ENDPOINT.to_string())
    }

    async fn post_token_request(
        &self,
        request: TokenEndpointRequest,
    ) -> Result<TokenEndpointResponse> {
        self.token_requests.lock().unwrap().push(request);
        Ok(TokenEndpointResponse {
            status: self.token_status,
            body: self.token_body.clone(),
        })
    }
}

fn config() -> ExchangeConfig {
    ExchangeConfig {
        issuers: parse_trusted_issuers(
            &json!({ ISSUER: { "audience": AUDIENCE, "algorithms": ["RS256"] } }).to_string(),
        )
        .unwrap(),
        client_id: CLIENT_ID.to_string(),
        client_secret_parameter: SECRET_PARAMETER.to_string(),
        token_endpoint: Some(TOKEN_ENDPOINT.to_string()),
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

fn run_with(
    backend: &FakeBackend,
    config: &ExchangeConfig,
    jwks: &JwksCache,
    body: &[u8],
) -> Result<ExchangeResponse, ExchangeError> {
    block_on(exchange(body, config, backend, jwks))
}

fn run(backend: &FakeBackend, body: &[u8]) -> Result<ExchangeResponse, ExchangeError> {
    run_with(backend, &config(), &JwksCache::new(), body)
}

fn assert_error(
    result: Result<ExchangeResponse, ExchangeError>,
    status: u16,
    code: &str,
) -> String {
    let error = result.expect_err("exchange should fail");
    assert_eq!(
        error.status().as_u16(),
        status,
        "detail: {}",
        error.detail()
    );
    assert_eq!(error.code(), code);
    // Responses never echo the internal detail.
    assert_eq!(
        error.body().as_object().unwrap().keys().collect::<Vec<_>>(),
        vec!["error", "error_description"]
    );
    assert!(!error.body()["error_description"]
        .as_str()
        .unwrap()
        .contains(error.detail()));
    error.detail().to_string()
}

// ---------------------------------------------------------------------------
// Happy path
// ---------------------------------------------------------------------------

#[test]
fn happy_path_sends_exact_form_body_to_token_endpoint() {
    let _env = env_guard();
    let backend = FakeBackend::github();
    let token = sign(&github_claims());

    let response = run(
        &backend,
        &request_body(&token, Some("iw/module:publish iw/read")),
    )
    .unwrap();

    assert_eq!(response.access_token, "m2m-access-token");
    assert_eq!(response.issued_token_type, ISSUED_TOKEN_TYPE_ACCESS_TOKEN);
    assert_eq!(response.token_type, "Bearer");
    assert_eq!(response.expires_in, 3600);
    assert_eq!(response.scope, "iw/module:publish iw/read");
    assert_eq!(
        serde_json::to_value(&response).unwrap(),
        json!({
            "access_token": "m2m-access-token",
            "issued_token_type": "urn:ietf:params:oauth:token-type:access_token",
            "token_type": "Bearer",
            "expires_in": 3600,
            "scope": "iw/module:publish iw/read",
        })
    );

    let requests = backend.token_requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.endpoint, TOKEN_ENDPOINT);
    assert_eq!(request.client_id, CLIENT_ID);
    assert_eq!(request.client_secret, CLIENT_SECRET);

    let claims_json = concat!(
        r#"{"custom:allowed_projects":"111111111111","#,
        // Structured values travel as JSON strings: API Gateway flattens
        // array/object claims into a non-JSON form before the Lambda sees them.
        r#""infraweave:grants":"{\"deploy\":{\"module\":[],\"stack\":[\"stack_aa\"]},\"module\":[\"module_aa\"],\"policy\":[],\"provider\":[],\"stack\":[\"stack_aa\"]}","#,
        r#""infraweave:principal":"github:example-org/tf-module-aa","#,
        r#""infraweave:ref":"refs/heads/main","#,
        r#""infraweave:workflow_ref":"example-org/infraweave-workflows/.github/workflows/publish.yml@refs/heads/main"}"#
    );
    let metadata = format!(
        r#"{{"infraweave_claims":{}}}"#,
        serde_json::to_string(claims_json).unwrap()
    );
    let expected_body = format!(
        "grant_type=client_credentials&scope=iw%2Fmodule%3Apublish%20iw%2Fread&aws_client_metadata={}",
        urlencoding::encode(&metadata)
    );
    assert_eq!(request.body, expected_body);

    // And the trigger's view: json.loads(clientMetadata["infraweave_claims"]).
    let form: HashMap<String, String> = request
        .body
        .split('&')
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap();
            (
                urlencoding::decode(k).unwrap().into_owned(),
                urlencoding::decode(v).unwrap().into_owned(),
            )
        })
        .collect();
    let client_metadata: Value = serde_json::from_str(&form["aws_client_metadata"]).unwrap();
    let infraweave_claims: Value =
        serde_json::from_str(client_metadata["infraweave_claims"].as_str().unwrap()).unwrap();
    assert_eq!(
        infraweave_claims["infraweave:principal"],
        "github:example-org/tf-module-aa"
    );
    let grants: Value =
        serde_json::from_str(infraweave_claims["infraweave:grants"].as_str().unwrap()).unwrap();
    assert_eq!(
        grants,
        json!({
            "module": ["module_aa"],
            "stack": ["stack_aa"],
            "provider": [],
            "policy": [],
            "deploy": { "module": [], "stack": ["stack_aa"] },
        })
    );
}

#[test]
fn no_requested_scopes_grants_all_authz_scopes() {
    let _env = env_guard();
    let mut backend = FakeBackend::github();
    // Cognito omitting `scope` falls back to the granted set.
    backend.token_body = json!({ "access_token": "t", "expires_in": 60 }).to_string();

    let response = run(&backend, &request_body(&sign(&github_claims()), None)).unwrap();

    assert_eq!(
        response.scope,
        "iw/apply iw/changes iw/cost iw/destroy iw/graph iw/logs iw/module:publish iw/plan iw/read iw/reapply iw/stack:publish"
    );
    assert!(backend.token_requests()[0]
        .body
        .contains("scope=iw%2Fapply%20iw%2Fchanges%20iw%2Fcost%20iw%2Fdestroy%20iw%2Fgraph%20iw%2Flogs%20iw%2Fmodule%3Apublish%20iw%2Fplan%20iw%2Fread%20iw%2Freapply%20iw%2Fstack%3Apublish&"));
}

#[test]
fn requested_scopes_narrow_the_grant() {
    let _env = env_guard();
    let backend = FakeBackend::github();

    run(
        &backend,
        &request_body(&sign(&github_claims()), Some("iw/read")),
    )
    .unwrap();

    assert!(backend.token_requests()[0]
        .body
        .starts_with("grant_type=client_credentials&scope=iw%2Fread&"));
}

#[test]
fn default_token_endpoint_is_used_without_override() {
    let _env = env_guard();
    let backend = FakeBackend::github();
    let mut config = config();
    config.token_endpoint = None;

    run_with(
        &backend,
        &config,
        &JwksCache::new(),
        &request_body(&sign(&github_claims()), None),
    )
    .unwrap();

    assert_eq!(backend.token_requests()[0].endpoint, DEFAULT_TOKEN_ENDPOINT);
}

#[test]
fn jwks_is_cached_per_issuer() {
    let _env = env_guard();
    let backend = FakeBackend::github();
    let jwks = JwksCache::new();
    let body = request_body(&sign(&github_claims()), None);

    run_with(&backend, &config(), &jwks, &body).unwrap();
    run_with(&backend, &config(), &jwks, &body).unwrap();

    // Discovery + JWKS once.
    assert_eq!(backend.get_count(), 2);
}

// ---------------------------------------------------------------------------
// Request validation
// ---------------------------------------------------------------------------

#[test]
fn malformed_requests_are_invalid_request() {
    let backend = FakeBackend::github();
    let token = sign(&github_claims());

    assert_error(run(&backend, b"not json"), 400, "invalid_request");
    assert_error(run(&backend, b"{}"), 400, "invalid_request");
    assert_error(
        run(&backend, br#"{"subject_token": "  "}"#),
        400,
        "invalid_request",
    );
    assert_error(
        run(
            &backend,
            &serde_json::to_vec(
                &json!({ "subject_token": token, "grant_type": "client_credentials" }),
            )
            .unwrap(),
        ),
        400,
        "invalid_request",
    );
    assert_error(
        run(
            &backend,
            &serde_json::to_vec(&json!({
                "subject_token": token,
                "subject_token_type": "urn:ietf:params:oauth:token-type:id_token",
            }))
            .unwrap(),
        ),
        400,
        "invalid_request",
    );
    assert_error(
        run(&backend, &request_body(&token, Some("iw/read \"x\""))),
        400,
        "invalid_request",
    );
    assert_eq!(backend.get_count(), 0);
}

#[test]
fn optional_type_fields_may_be_omitted() {
    let _env = env_guard();
    let backend = FakeBackend::github();
    let body = serde_json::to_vec(&json!({ "subject_token": sign(&github_claims()) })).unwrap();

    run(&backend, &body).unwrap();
}

// ---------------------------------------------------------------------------
// Token verification
// ---------------------------------------------------------------------------

#[test]
fn untrusted_issuer_is_rejected_without_fetching() {
    let backend = FakeBackend::github();
    let mut claims = github_claims();
    claims["iss"] = json!("https://evil.example.com");

    assert_error(
        run(&backend, &request_body(&sign(&claims), None)),
        401,
        "invalid_token",
    );
    assert_eq!(backend.get_count(), 0);
}

#[test]
fn bad_signature_is_rejected() {
    let backend = FakeBackend::github();
    let token = sign_with(&github_claims(), Algorithm::RS256, &keys().other, Some(KID));

    let detail = assert_error(
        run(&backend, &request_body(&token, None)),
        401,
        "invalid_token",
    );
    assert!(detail.contains("InvalidSignature"), "{}", detail);
}

#[test]
fn tampered_payload_is_rejected() {
    let backend = FakeBackend::github();
    let token = sign(&github_claims());
    let mut parts: Vec<String> = token.split('.').map(str::to_string).collect();
    let mut claims = github_claims();
    claims["repository_id"] = json!("999");
    parts[1] = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(serde_json::to_vec(&claims).unwrap());

    assert_error(
        run(&backend, &request_body(&parts.join("."), None)),
        401,
        "invalid_token",
    );
}

#[test]
fn wrong_audience_is_rejected() {
    let backend = FakeBackend::github();
    let mut claims = github_claims();
    claims["aud"] = json!("https://someone-else.example.com");

    let detail = assert_error(
        run(&backend, &request_body(&sign(&claims), None)),
        401,
        "invalid_token",
    );
    assert!(detail.contains("InvalidAudience"), "{}", detail);
}

#[test]
fn missing_audience_is_rejected() {
    let backend = FakeBackend::github();
    let mut claims = github_claims();
    claims.as_object_mut().unwrap().remove("aud");

    assert_error(
        run(&backend, &request_body(&sign(&claims), None)),
        401,
        "invalid_token",
    );
}

#[test]
fn claims_of_the_wrong_type_are_rejected() {
    for claim in ["aud", "iss", "exp", "nbf"] {
        let backend = FakeBackend::github();
        let mut claims = github_claims();
        claims[claim] = json!({ "unexpected": true });

        assert_error(
            run(&backend, &request_body(&sign(&claims), None)),
            401,
            "invalid_token",
        );
        assert!(backend.token_requests().is_empty(), "{claim}");
    }
}

#[test]
fn unknown_critical_header_is_rejected() {
    let backend = FakeBackend::github();
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some(KID.to_string());
    header.crit = Some(vec!["unknown-extension".to_string()]);
    let token = jsonwebtoken::encode(&header, &github_claims(), &keys().signing).unwrap();

    assert_error(
        run(&backend, &request_body(&token, None)),
        401,
        "invalid_token",
    );
}

#[test]
fn unusable_jwk_does_not_shadow_key_with_same_kid() {
    let _env = env_guard();
    let mut backend = FakeBackend::github();
    backend.documents.insert(
        JWKS_URI.to_string(),
        json!({ "keys": [
            { "kty": "AKP", "alg": "ML-DSA-44", "kid": KID, "pub": "AA" },
            { "kty": "RSA", "alg": "RS256", "kid": KID },
            keys().jwk.clone(),
        ] }),
    );

    run(&backend, &request_body(&sign(&github_claims()), None)).unwrap();
}

#[test]
fn expired_token_is_rejected() {
    let backend = FakeBackend::github();
    let now = unix_now();
    let mut claims = github_claims();
    claims["iat"] = json!(now - 7200);
    claims["nbf"] = json!(now - 7200);
    claims["exp"] = json!(now - 3600);

    let detail = assert_error(
        run(&backend, &request_body(&sign(&claims), None)),
        401,
        "invalid_token",
    );
    assert!(detail.contains("ExpiredSignature"), "{}", detail);
}

#[test]
fn missing_exp_is_rejected() {
    let backend = FakeBackend::github();
    let mut claims = github_claims();
    claims.as_object_mut().unwrap().remove("exp");

    assert_error(
        run(&backend, &request_body(&sign(&claims), None)),
        401,
        "invalid_token",
    );
}

#[test]
fn future_nbf_and_iat_are_rejected() {
    let backend = FakeBackend::github();
    let now = unix_now();

    let mut claims = github_claims();
    claims["nbf"] = json!(now + 600);
    assert_error(
        run(&backend, &request_body(&sign(&claims), None)),
        401,
        "invalid_token",
    );

    let mut claims = github_claims();
    claims["iat"] = json!(now + 600);
    let detail = assert_error(
        run(&backend, &request_body(&sign(&claims), None)),
        401,
        "invalid_token",
    );
    assert!(detail.contains("iat"), "{}", detail);
}

#[test]
fn algorithm_not_configured_for_issuer_is_rejected() {
    let backend = FakeBackend::github();

    // Same RSA key, but RS384 is not in the issuer's algorithm list.
    let token = sign_with(
        &github_claims(),
        Algorithm::RS384,
        &keys().signing,
        Some(KID),
    );
    let detail = assert_error(
        run(&backend, &request_body(&token, None)),
        401,
        "invalid_token",
    );
    assert!(detail.contains("not allowed"), "{}", detail);

    // HS256 keyed with public material (classic alg confusion).
    let n = keys().jwk["n"].as_str().unwrap();
    let token = sign_with(
        &github_claims(),
        Algorithm::HS256,
        &EncodingKey::from_secret(n.as_bytes()).unwrap(),
        Some(KID),
    );
    assert_error(
        run(&backend, &request_body(&token, None)),
        401,
        "invalid_token",
    );
}

#[test]
fn alg_none_is_rejected() {
    let backend = FakeBackend::github();
    let header = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(br#"{"alg":"none","typ":"JWT","kid":"test-key-1"}"#);
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(serde_json::to_vec(&github_claims()).unwrap());
    let token = format!("{}.{}.", header, payload);

    assert_error(
        run(&backend, &request_body(&token, None)),
        401,
        "invalid_token",
    );
}

#[test]
fn jwk_algorithm_must_match_token_algorithm() {
    let backend = {
        let mut backend = FakeBackend::github();
        let mut jwk = keys().jwk.clone();
        jwk["alg"] = json!("RS512");
        backend
            .documents
            .insert(JWKS_URI.to_string(), json!({ "keys": [jwk] }));
        backend
    };

    assert_error(
        run(&backend, &request_body(&sign(&github_claims()), None)),
        401,
        "invalid_token",
    );
}

#[test]
fn missing_kid_is_rejected() {
    let backend = FakeBackend::github();
    let token = sign_with(&github_claims(), Algorithm::RS256, &keys().signing, None);

    assert_error(
        run(&backend, &request_body(&token, None)),
        401,
        "invalid_token",
    );
}

#[test]
fn unknown_kid_refetches_at_most_once_per_interval() {
    let backend = FakeBackend::github();
    let jwks = JwksCache::new();
    let token = sign_with(
        &github_claims(),
        Algorithm::RS256,
        &keys().signing,
        Some("rotated"),
    );
    let body = request_body(&token, None);

    assert_error(
        run_with(&backend, &config(), &jwks, &body),
        401,
        "invalid_token",
    );
    assert_eq!(backend.get_count(), 2);

    // Immediately again: no new fetch.
    assert_error(
        run_with(&backend, &config(), &jwks, &body),
        401,
        "invalid_token",
    );
    assert_eq!(backend.get_count(), 2);
}

#[test]
fn discovery_must_name_the_issuer_and_use_https() {
    let mut backend = FakeBackend::github();
    backend.documents.insert(
        format!("{}/.well-known/openid-configuration", ISSUER),
        json!({ "issuer": ISSUER, "jwks_uri": "http://insecure.example.com/jwks" }),
    );
    assert_error(
        run(&backend, &request_body(&sign(&github_claims()), None)),
        502,
        "server_error",
    );

    let mut backend = FakeBackend::github();
    backend.documents.insert(
        format!("{}/.well-known/openid-configuration", ISSUER),
        json!({ "issuer": "https://evil.example.com", "jwks_uri": JWKS_URI }),
    );
    assert_error(
        run(&backend, &request_body(&sign(&github_claims()), None)),
        502,
        "server_error",
    );
}

// ---------------------------------------------------------------------------
// Authz
// ---------------------------------------------------------------------------

#[test]
fn authz_deny_is_access_denied() {
    let _env = env_guard();
    let backend = FakeBackend::github();
    let mut claims = github_claims();
    claims["event_name"] = json!("pull_request_target");

    assert_error(
        run(&backend, &request_body(&sign(&claims), None)),
        403,
        "access_denied",
    );
    assert!(backend.token_requests().is_empty());
}

#[test]
fn authz_emitting_disallowed_claim_key_is_rejected() {
    let _env = env_guard();
    let backend = FakeBackend::with_authz(
        r#"package infraweave.exchange
import rego.v1
allow := true
scopes := {"iw/read"}
claims := {"infraweave:principal": "github:x/y", "cognito:groups": ["admins"]}
"#,
    );

    let detail = assert_error(
        run(&backend, &request_body(&sign(&github_claims()), None)),
        403,
        "access_denied",
    );
    assert!(detail.contains("cognito:groups"), "{}", detail);
    assert!(backend.token_requests().is_empty());
}

#[test]
fn authz_without_principal_is_rejected() {
    let _env = env_guard();
    let backend = FakeBackend::with_authz(
        r#"package infraweave.exchange
import rego.v1
allow := true
scopes := {"iw/read"}
claims := {"infraweave:ref": "refs/heads/main"}
"#,
    );

    let detail = assert_error(
        run(&backend, &request_body(&sign(&github_claims()), None)),
        403,
        "access_denied",
    );
    assert!(detail.contains(PRINCIPAL_CLAIM), "{}", detail);
    assert!(backend.token_requests().is_empty());
}

#[test]
fn empty_scope_intersection_is_access_denied() {
    let _env = env_guard();
    let backend = FakeBackend::github();

    let detail = assert_error(
        run(
            &backend,
            &request_body(&sign(&github_claims()), Some("infraweave/admin")),
        ),
        403,
        "access_denied",
    );
    assert!(detail.contains("no scopes"), "{}", detail);
    assert!(backend.token_requests().is_empty());
}

#[test]
fn authz_read_failure_fails_closed() {
    let mut backend = FakeBackend::github();
    backend.authz = None;

    assert_error(
        run(&backend, &request_body(&sign(&github_claims()), None)),
        502,
        "server_error",
    );
    assert!(backend.token_requests().is_empty());
}

#[test]
fn broken_authz_fails_closed() {
    let backend = FakeBackend::with_authz("package infraweave.exchange\nallow := {");

    assert_error(
        run(&backend, &request_body(&sign(&github_claims()), None)),
        502,
        "server_error",
    );
}

#[test]
fn validate_authz_claims_shapes() {
    let _env = env_guard();
    let ok = |claims: Value| validate_authz_claims(claims.as_object().unwrap());

    assert_eq!(
        ok(json!({ "infraweave:principal": "github:a/b" })).unwrap(),
        "github:a/b"
    );
    assert!(ok(json!({ "infraweave:principal": "" })).is_err());
    assert!(ok(json!({ "infraweave:principal": 7 })).is_err());
    assert!(ok(json!({ "infraweave:principal": "p", "infraweave:ref": null })).is_err());
    assert!(ok(json!({ "infraweave:principal": "p", "infraweave:grants": [1, 2] })).is_err());
    assert!(ok(json!({ "infraweave:principal": "p", "custom:allowed_projects": ["1"] })).is_err());
    assert!(ok(json!({ "infraweave:principal": "p", "custom:allowed_projects": "" })).is_err());
    assert!(ok(json!({ "infraweave:principal": "p", "custom:allowed_projects": "1,,2" })).is_err());
    assert!(ok(json!({ "infraweave:principal": "p", "custom:allowed_projects": "1,2" })).is_ok());
    assert!(ok(json!({
        "infraweave:principal": "p",
        "infraweave:grants": { "module": ["m"] },
        "infraweave:workflow_ref": "w",
    }))
    .is_ok());
}

#[test]
fn grant_scopes_intersects_and_sorts() {
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(grant_scopes(&s(&["b", "a"]), &[]), s(&["a", "b"]));
    assert_eq!(grant_scopes(&s(&["b", "a"]), &s(&["a", "c"])), s(&["a"]));
    assert!(grant_scopes(&s(&["a"]), &s(&["c"])).is_empty());
}

// ---------------------------------------------------------------------------
// Token endpoint
// ---------------------------------------------------------------------------

#[test]
fn token_endpoint_error_is_server_error() {
    let _env = env_guard();
    let mut backend = FakeBackend::github();
    backend.token_status = 400;
    backend.token_body = r#"{"error":"invalid_client"}"#.to_string();

    let detail = assert_error(
        run(&backend, &request_body(&sign(&github_claims()), None)),
        502,
        "server_error",
    );
    assert!(detail.contains("invalid_client"), "{}", detail);
    assert!(!detail.contains(CLIENT_SECRET));
}

#[test]
fn token_endpoint_response_without_access_token_is_server_error() {
    let _env = env_guard();
    let mut backend = FakeBackend::github();
    backend.token_body = json!({ "expires_in": 3600 }).to_string();

    assert_error(
        run(&backend, &request_body(&sign(&github_claims()), None)),
        502,
        "server_error",
    );
}

#[test]
fn debug_output_redacts_secrets() {
    let request = TokenEndpointRequest {
        endpoint: TOKEN_ENDPOINT.into(),
        client_id: CLIENT_ID.into(),
        client_secret: CLIENT_SECRET.into(),
        body: String::new(),
    };
    assert!(!format!("{:?}", request).contains(CLIENT_SECRET));

    let response = ExchangeResponse {
        access_token: "super-secret-token".into(),
        issued_token_type: ISSUED_TOKEN_TYPE_ACCESS_TOKEN,
        token_type: "Bearer",
        expires_in: 1,
        scope: String::new(),
    };
    assert!(!format!("{:?}", response).contains("super-secret-token"));
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

#[test]
fn trusted_issuers_parsing() {
    assert!(parse_trusted_issuers("").unwrap().is_empty());
    assert!(parse_trusted_issuers("{}").unwrap().is_empty());

    let parsed = parse_trusted_issuers(
        r#"{"https://token.actions.githubusercontent.com": {"audience": "aud", "algorithms": ["RS256", "RS256", "ES256"]}}"#,
    )
    .unwrap();
    assert_eq!(
        parsed[ISSUER],
        TrustedIssuer {
            audience: "aud".into(),
            algorithms: vec![Algorithm::RS256, Algorithm::ES256],
        }
    );

    for bad in [
        "not json",
        r#"{"http://insecure.example.com": {"audience": "a", "algorithms": ["RS256"]}}"#,
        r#"{"https://x.example.com": {"audience": "", "algorithms": ["RS256"]}}"#,
        r#"{"https://x.example.com": {"audience": "a", "algorithms": []}}"#,
        r#"{"https://x.example.com": {"audience": "a", "algorithms": ["HS256"]}}"#,
        r#"{"https://x.example.com": {"audience": "a", "algorithms": ["none"]}}"#,
        r#"{"https://x.example.com": {"audience": "a", "algorithms": ["RS256"], "extra": 1}}"#,
    ] {
        assert!(parse_trusted_issuers(bad).is_err(), "{}", bad);
    }
}

#[test]
fn route_is_open_and_unconfigured_exchange_is_unavailable() {
    use axum::body::Body;
    use axum::http::{Method, Request};
    use tower::ServiceExt;

    // No AUTH_EXCHANGE_* env is set in tests: the route must still be
    // reachable without auth context and answer 503.
    assert!(std::env::var(TRUSTED_ISSUERS_ENV).is_err());
    let response = block_on(
        crate::http_router::create_router().oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/exchange")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"subject_token":"x"}"#))
                .unwrap(),
        ),
    )
    .unwrap();

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let body = block_on(axum::body::to_bytes(response.into_body(), usize::MAX)).unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"], "temporarily_unavailable");
}

// ---------------------------------------------------------------------------
// exchange_github.rego
// ---------------------------------------------------------------------------

fn github_decision(claims: Value) -> AuthzExchangeDecision {
    let input = authz_input(ISSUER, claims.as_object().unwrap(), &[]);
    evaluate_authz(EXCHANGE_GITHUB_REGO, &input).unwrap()
}

#[test]
fn github_authz_allows_main_ref_with_grants() {
    let decision = github_decision(github_claims());

    assert!(decision.allow);
    assert_eq!(decision.scopes, s(&TRUSTED_SCOPES));
    assert_eq!(
        Value::Object(decision.claims),
        json!({
            "infraweave:principal": "github:example-org/tf-module-aa",
            "infraweave:grants": {
                "module": ["module_aa"],
                "stack": ["stack_aa"],
                "provider": [],
                "policy": [],
                "deploy": { "module": [], "stack": ["stack_aa"] },
            },
            "infraweave:ref": "refs/heads/main",
            "infraweave:workflow_ref": SHARED_WORKFLOW,
            "custom:allowed_projects": "111111111111",
        })
    );
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

const TRUSTED_SCOPES: [&str; 11] = [
    "iw/apply",
    "iw/changes",
    "iw/cost",
    "iw/destroy",
    "iw/graph",
    "iw/logs",
    // The test grant publishes a module and a stack, no provider or policy.
    "iw/module:publish",
    "iw/plan",
    "iw/read",
    "iw/reapply",
    "iw/stack:publish",
];
const UNTRUSTED_SCOPES: [&str; 4] = ["iw/changes", "iw/logs", "iw/plan", "iw/read"];

#[test]
fn github_authz_gives_publish_scopes_only_for_granted_kinds() {
    // Same repo, its grant edited: only a provider to publish.
    let rego = EXCHANGE_GITHUB_REGO.replace(
        "\"module\": [\"module_aa\"],\n\t\"stack\": [\"stack_aa\"],",
        "\"provider\": [\"aws-5\"],",
    );
    assert_ne!(rego, EXCHANGE_GITHUB_REGO, "test grant layout changed");
    let input = authz_input(ISSUER, github_claims().as_object().unwrap(), &[]);
    let decision = evaluate_authz(&rego, &input).unwrap();
    let publish: Vec<&String> = decision
        .scopes
        .iter()
        .filter(|s| s.ends_with(":publish"))
        .collect();
    assert_eq!(publish, ["iw/provider:publish"]);
    assert_eq!(
        decision.claims["infraweave:grants"]["provider"],
        json!(["aws-5"])
    );
}

#[test]
fn github_authz_trusts_main_from_push_dispatch_and_schedule() {
    for event in ["push", "workflow_dispatch", "schedule"] {
        let mut claims = github_claims();
        claims["event_name"] = json!(event);
        let decision = github_decision(claims);
        assert!(decision.allow, "{}", event);
        assert_eq!(decision.scopes, s(&TRUSTED_SCOPES), "{}", event);
    }
}

#[test]
fn github_authz_gives_untrusted_runs_read_and_plan_only() {
    let cases: Vec<(&str, &str, &str)> = vec![
        ("other branch", "refs/heads/feature", "push"),
        ("branch named like main", "refs/heads/main-old", "push"),
        ("tag", "refs/tags/v1.0.0", "push"),
        ("tag named main", "refs/tags/main", "push"),
        ("pull request", "refs/pull/7/merge", "pull_request"),
        (
            "dispatch on a branch",
            "refs/heads/feature",
            "workflow_dispatch",
        ),
        (
            "merge queue",
            "refs/heads/gh-readonly-queue/main/pr-7-abc",
            "merge_group",
        ),
        // Default-branch events driven by people who cannot push to main.
        ("comment on main", "refs/heads/main", "issue_comment"),
        ("workflow_run on main", "refs/heads/main", "workflow_run"),
    ];
    for (name, git_ref, event) in cases {
        let mut claims = github_claims();
        claims["ref"] = json!(git_ref);
        claims["event_name"] = json!(event);
        let decision = github_decision(claims);

        assert!(decision.allow, "{} should still be allowed", name);
        assert_eq!(decision.scopes, s(&UNTRUSTED_SCOPES), "{}", name);
        assert_eq!(decision.claims["infraweave:ref"], git_ref, "{}", name);
    }

    // No event_name at all is not trusted either.
    let mut claims = github_claims();
    claims.as_object_mut().unwrap().remove("event_name");
    assert_eq!(github_decision(claims).scopes, s(&UNTRUSTED_SCOPES));
}

#[test]
fn github_authz_can_require_an_environment() {
    let authz = EXCHANGE_GITHUB_REGO.replace(
        "trusted_environment := \"\"",
        "trusted_environment := \"production\"",
    );
    assert_ne!(authz, EXCHANGE_GITHUB_REGO, "placeholder not found");
    let decide = |claims: Value| {
        let input = authz_input(ISSUER, claims.as_object().unwrap(), &[]);
        evaluate_authz(&authz, &input).unwrap()
    };

    assert_eq!(decide(github_claims()).scopes, s(&UNTRUSTED_SCOPES));

    let mut claims = github_claims();
    claims["environment"] = json!("staging");
    assert_eq!(decide(claims).scopes, s(&UNTRUSTED_SCOPES));

    let mut claims = github_claims();
    claims["environment"] = json!("production");
    assert_eq!(decide(claims).scopes, s(&TRUSTED_SCOPES));

    // The environment does not make another ref trusted.
    let mut claims = github_claims();
    claims["environment"] = json!("production");
    claims["ref"] = json!("refs/heads/feature");
    assert_eq!(decide(claims).scopes, s(&UNTRUSTED_SCOPES));
}

type ClaimsMutation = Box<dyn Fn(&mut Value)>;

#[test]
fn github_authz_denies() {
    let cases: Vec<(&str, ClaimsMutation)> = vec![
        (
            "foreign org",
            Box::new(|c| c["repository_owner_id"] = json!("99999999")),
        ),
        (
            "unknown repository id",
            Box::new(|c| c["repository_id"] = json!("424242")),
        ),
        (
            "missing repository id",
            Box::new(|c| {
                c.as_object_mut().unwrap().remove("repository_id");
            }),
        ),
        (
            "unpinned workflow",
            Box::new(|c| {
                c["job_workflow_ref"] =
                    json!("example-org/tf-module-aa/.github/workflows/publish.yml@refs/heads/main")
            }),
        ),
        (
            "lookalike workflow repo",
            Box::new(|c| {
                c["job_workflow_ref"] = json!(
                    "example-org/infraweave-workflows-evil/.github/workflows/publish.yml@refs/heads/main"
                )
            }),
        ),
        (
            "pull_request_target",
            Box::new(|c| c["event_name"] = json!("pull_request_target")),
        ),
    ];
    for (name, mutate) in cases {
        let mut claims = github_claims();
        mutate(&mut claims);
        assert!(!github_decision(claims).allow, "{} should be denied", name);
    }

    // Wrong issuer even with otherwise valid claims.
    let input = authz_input(
        "https://gitlab.com",
        github_claims().as_object().unwrap(),
        &[],
    );
    assert!(!evaluate_authz(EXCHANGE_GITHUB_REGO, &input).unwrap().allow);
}
