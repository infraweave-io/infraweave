use super::authz::sha256_hex;
use super::store::{memory::MemoryAccessStore, AuthzItem};
use super::*;
use axum::{body::Body, http::Method, http::Request};
use std::collections::BTreeSet;
use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::MutexGuard;
use tower::ServiceExt;

const ALICE: &str = "IDP_alice@example.com";
/// PowerUserAccess -> deploy
const P_DEPLOY: &str = "222222222222";
/// ReadOnlyAccess + DeveloperAccess -> plan (highest of the two)
const P_PLAN: &str = "111111111111";
/// ReadOnlyAccess -> read
const P_READ: &str = "333333333333";
/// Not entitled at all.
const P_NONE: &str = "999999999999";
const BRIDGE: &str = "bridge-client-id";
/// The example authz shipped with the API (and Terraform's default).
const ACCESS_REGO: &str = include_str!("access.rego");

/// Serializes tests that read the claim-key env vars or run the router (the
/// scope layer reads `M2M_CLIENT_ID`/`AUTH_SCOPE_ENFORCEMENT`).
fn env_lock() -> MutexGuard<'static, ()> {
    crate::auth_handler::tests::ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn config() -> AccessConfig {
    AccessConfig {
        mode: ProjectAccessMode::Entitlements,
        table_name: Some("infraweave-access-test".to_string()),
        bridge_client_id: Some(BRIDGE.to_string()),
        ..AccessConfig::default()
    }
}

fn claim_config() -> AccessConfig {
    AccessConfig {
        mode: ProjectAccessMode::Claim,
        ..config()
    }
}

fn alice_entitlements(updated_at: i64) -> Entitlements {
    Entitlements {
        accounts: BTreeMap::from([
            (P_DEPLOY.to_string(), vec!["PowerUserAccess".to_string()]),
            (
                P_PLAN.to_string(),
                vec!["ReadOnlyAccess".to_string(), "DeveloperAccess".to_string()],
            ),
            (P_READ.to_string(), vec!["ReadOnlyAccess".to_string()]),
        ]),
        updated_at,
        expires_at: None,
    }
}

fn authz_item(rego: &str) -> AuthzItem {
    AuthzItem {
        rego: rego.to_string(),
        updated_at: "2026-12-11T13:45:07Z".to_string(),
    }
}

/// A store with the shipped authz and no entitlements.
fn store_with_authz() -> Arc<MemoryAccessStore> {
    let store = Arc::new(MemoryAccessStore::default());
    store.set_authz(Some(authz_item(ACCESS_REGO)));
    store
}

fn store_with_alice() -> Arc<MemoryAccessStore> {
    let store = store_with_authz();
    store.set_entitlements(ALICE, alice_entitlements(now_epoch()));
    store
}

/// A human access token (the shape once humans carry infraweave scopes).
fn human_claims() -> Value {
    json!({
        "token_use": "access",
        "client_id": "human-client-id",
        "username": ALICE,
        "scope": "openid iw/read iw/plan iw/apply",
        // Signed in a minute ago: plan/apply/reapply/destroy need a sign-in
        // from the last 60 minutes.
        "auth_time": now_epoch() - 60,
        // The trigger puts the same account list in the access token as in
        // the ID token; reads are checked against it.
        crate::auth_handler::allowed_projects_claim_key(): "111111111111, 222222222222, 333333333333",
    })
}

/// A human ID token (today's shape).
fn human_id_claims() -> Value {
    json!({
        "token_use": "id",
        "aud": "human-client-id",
        "cognito:username": ALICE,
        "email": "alice@example.com",
        crate::auth_handler::allowed_projects_claim_key(): "444444444444, 555555555555",
    })
}

fn ci_claims(scope: &str) -> Value {
    json!({
        "token_use": "access",
        "client_id": BRIDGE,
        "sub": BRIDGE,
        "scope": scope,
        "infraweave:principal": "github:example-org/repo",
        // As the bridge issues them: a JSON string.
        "infraweave:grants": "{\"module\":[],\"stack\":[\"stack_aa\"],\"deploy\":{\"stack\":[\"stack_aa\"]}}",
        crate::auth_handler::allowed_projects_claim_key(): P_PLAN,
    })
}

fn encode(claims: &Value) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    URL_SAFE_NO_PAD.encode(claims.to_string())
}

fn headers_for(claims: &Value) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-auth-user", "someone".parse().unwrap());
    headers.insert(
        "x-infraweave-verified-claims",
        encode(claims).parse().unwrap(),
    );
    headers
}

async fn with_access<F: Future>(
    config: AccessConfig,
    store: Arc<MemoryAccessStore>,
    future: F,
) -> F::Output {
    TEST_OVERRIDE
        .scope(TestOverride { config, store }, future)
        .await
}

/// A deployment of `stack_aa` (in `ci_claims`' deploy grants).
fn target(name: &str) -> DeploymentTarget {
    DeploymentTarget {
        region: "us-west-2".into(),
        environment: "github/repo".into(),
        deployment_id: format!("stack/{}", name),
        kind: "stack".into(),
        name: name.into(),
        track: "stable".into(),
        version: "1.0.0".into(),
        auto_remediate: false,
    }
}

/// Decide one request for these claims, as the routes do; deployment actions
/// change a deployment of `stack_aa`.
async fn decide(
    config: AccessConfig,
    store: &Arc<MemoryAccessStore>,
    claims: &Value,
    project: &str,
    action: Action,
) -> Result<(), AccessError> {
    decide_target(config, store, claims, project, action, &target("stack_aa")).await
}

async fn decide_target(
    config: AccessConfig,
    store: &Arc<MemoryAccessStore>,
    claims: &Value,
    project: &str,
    action: Action,
    target: &DeploymentTarget,
) -> Result<(), AccessError> {
    let ctx = AccessContext::for_test(config, store.clone());
    let request = AccessRequest {
        project,
        action,
        target: action.is_deployment().then_some(target),
    };
    let (subject, decision) = evaluate(&ctx, claims, Some(&request)).await?;
    request_outcome(&subject, &decision, &request)
}

/// Decide one request for Alice.
async fn check(
    config: AccessConfig,
    store: &Arc<MemoryAccessStore>,
    project: &str,
    action: Action,
) -> Result<(), AccessError> {
    decide(config, store, &human_claims(), project, action).await
}

/// Evaluate a authz text directly, with no table involved.
fn run_authz(rego: &str, input: Value) -> anyhow::Result<authz::AuthzAccessDecision> {
    authz::AuthzCompiled::compile(&authz_item(rego))?.evaluate(&input, input.get("scope").is_some())
}

fn human_input(sets: Value, request: Option<(&str, &str)>) -> Value {
    let mut input = json!({
        "caller": "human",
        "username": ALICE,
        "permission_sets": sets,
        "claim_projects": ["777777777777"],
        "scopes": ["iw/apply"],
        "claims": { "auth_time": 1000 },
        "now": 1100,
    });
    if let Some((project, scope)) = request {
        input["project"] = json!(project);
        input["scope"] = json!(scope);
        input["request"] = json!({ "action": "apply", "kind": "stack", "name": "stack_aa" });
    }
    input
}

fn ci_input(scopes: &[&str], request: Option<(&str, &str)>) -> Value {
    let mut input = json!({
        "caller": "ci",
        "username": "github:example-org/repo",
        "permission_sets": { "888888888888": ["PowerUserAccess"] },
        "claim_projects": [P_PLAN, P_DEPLOY],
        "scopes": scopes,
        "claims": { "infraweave:grants": { "deploy": { "stack": ["stack_aa"] } } },
        "now": 1100,
    });
    if let Some((project, scope)) = request {
        input["project"] = json!(project);
        input["scope"] = json!(scope);
        input["request"] = json!({ "action": "apply", "kind": "stack", "name": "stack_aa" });
    }
    input
}

fn scopes_of(decision: &authz::AuthzAccessDecision) -> BTreeMap<&str, Vec<&str>> {
    decision
        .projects
        .iter()
        .map(|(p, scopes)| (p.as_str(), scopes.iter().map(String::as_str).collect()))
        .collect()
}

const ALL_PROJECT_SCOPES: [&str; 9] = [
    "iw/apply",
    "iw/changes",
    "iw/cost",
    "iw/destroy",
    "iw/graph",
    "iw/logs",
    "iw/plan",
    "iw/read",
    "iw/reapply",
];

/// DeveloperAccess: read, the sensitive reads, and plan.
const DEVELOPER_ACCESS_SCOPES: [&str; 6] = [
    "iw/changes",
    "iw/cost",
    "iw/graph",
    "iw/logs",
    "iw/plan",
    "iw/read",
];

/// Send one request through the full router with this access configuration.
async fn call(
    config: AccessConfig,
    store: &Arc<MemoryAccessStore>,
    method: Method,
    uri: &str,
    claims: Option<&Value>,
    body: Value,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(claims) = claims {
        builder = builder
            .header("x-auth-user", "someone")
            .header("x-infraweave-verified-claims", encode(claims));
    }
    let request = builder.body(Body::from(body.to_string())).unwrap();
    let response = with_access(
        config,
        store.clone(),
        crate::http_router::create_router().oneshot(request),
    )
    .await
    .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)))
    };
    (status, body)
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

fn lookup(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let vars: HashMap<String, String> = vars
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |name| vars.get(name).cloned()
}

#[test]
fn config_defaults_are_claim_mode() {
    let config = AccessConfig::from_lookup(lookup(&[]));
    assert_eq!(config.mode, ProjectAccessMode::Claim);
    assert_eq!(config.entitlements_max_age_seconds, 90_000);
    assert!(config.misconfiguration.is_none());
}

#[test]
fn config_reads_every_variable() {
    let config = AccessConfig::from_lookup(lookup(&[
        ("AUTH_PROJECT_ACCESS", "entitlements"),
        ("AUTH_ACCESS_TABLE_NAME", "infraweave-access-prod"),
        ("AUTH_ACCESS_TABLE_REGION", "us-west-2"),
        ("AUTH_ENTITLEMENTS_MAX_AGE_SECONDS", "600"),
        ("M2M_CLIENT_ID", BRIDGE),
    ]));
    assert_eq!(config.mode, ProjectAccessMode::Entitlements);
    assert_eq!(config.table_name.as_deref(), Some("infraweave-access-prod"));
    assert_eq!(config.table_region.as_deref(), Some("us-west-2"));
    assert_eq!(config.entitlements_max_age_seconds, 600);
    assert_eq!(config.bridge_client_id.as_deref(), Some(BRIDGE));
    assert!(config.misconfiguration.is_none());
}

#[test]
fn bad_config_fails_closed() {
    for vars in [
        vec![("AUTH_PROJECT_ACCESS", "entitlements")],
        // An unknown mode is the stricter one, not claim.
        vec![
            ("AUTH_PROJECT_ACCESS", "entitlement"),
            ("AUTH_ACCESS_TABLE_NAME", "t"),
        ],
    ] {
        let config = AccessConfig::from_lookup(lookup(&vars));
        assert_eq!(config.mode, ProjectAccessMode::Entitlements, "{:?}", vars);
        assert!(config.misconfiguration.is_some(), "{:?}", vars);
    }
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn misconfiguration_and_missing_table_deny_with_503() {
    let _env = env_lock();
    let store = store_with_alice();
    let mut no_table = config();
    no_table.table_name = None;
    let mut bad = config();
    bad.misconfiguration = Some("unknown AUTH_PROJECT_ACCESS".into());
    for config in [no_table, bad] {
        for (method, uri, body) in [
            (
                Method::POST,
                "/api/v1/plan",
                prepared("plan", P_DEPLOY, "stack_aa"),
            ),
            (Method::GET, "/api/v1/auth/access", json!({})),
        ] {
            let (status, body) = call(
                config.clone(),
                &store,
                method,
                uri,
                Some(&human_claims()),
                body,
            )
            .await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{}", uri);
            assert_eq!(body["error"], "temporarily_unavailable", "{}", uri);
        }
        // Plain reads do not depend on the access table.
        assert!(with_access(
            config.clone(),
            store.clone(),
            ensure_project_access(
                AuthMode::STRICT,
                &headers_for(&human_claims()),
                P_DEPLOY,
                Action::Read
            ),
        )
        .await
        .is_ok());
    }
    assert_eq!(store.entitlement_reads.load(Ordering::SeqCst), 0);
}

#[test]
fn commands_map_to_actions() {
    assert_eq!(Action::for_command("plan"), Some(Action::Plan));
    assert_eq!(Action::for_command("apply"), Some(Action::Apply));
    assert_eq!(Action::for_command("reapply"), Some(Action::Reapply));
    assert_eq!(Action::for_command("destroy"), Some(Action::Destroy));
    // Unknown commands get no scope rather than a guessed one.
    assert_eq!(Action::for_command("anything-else"), None);
    assert_eq!(Action::Read.scope(), "iw/read");
    assert_eq!(Action::Plan.scope(), "iw/plan");
    assert_eq!(Action::Apply.scope(), "iw/apply");
    assert_eq!(Action::Reapply.scope(), "iw/reapply");
    assert_eq!(Action::Destroy.scope(), "iw/destroy");
}

// ---------------------------------------------------------------------------
// Callers
// ---------------------------------------------------------------------------

#[test]
fn callers_are_identified_by_the_bridge_predicate() {
    assert_eq!(
        identify_caller(&ci_claims("iw/read"), Some(BRIDGE)),
        Caller::Ci {
            principal: "github:example-org/repo".into()
        }
    );
    // Without M2M_CLIENT_ID nothing is a bridge token.
    assert!(matches!(
        identify_caller(&ci_claims("iw/read"), None),
        Caller::Human { .. }
    ));
    assert_eq!(
        identify_caller(&human_claims(), Some(BRIDGE)),
        Caller::Human {
            username: Some(ALICE.into())
        }
    );
    // ID tokens carry cognito:username; used verbatim.
    let _env = env_lock();
    assert_eq!(
        identify_caller(&human_id_claims(), Some(BRIDGE)),
        Caller::Human {
            username: Some(ALICE.into())
        }
    );
    assert_eq!(
        identify_caller(&json!({ "token_use": "id", "sub": "x" }), Some(BRIDGE)),
        Caller::Human { username: None }
    );
}

// ---------------------------------------------------------------------------
// The shipped authz (access.rego)
// ---------------------------------------------------------------------------

#[test]
fn shipped_authz_maps_permission_sets_to_scopes() {
    let decision = run_authz(
        ACCESS_REGO,
        human_input(
            json!({
                "a": ["ReadOnlyAccess"],
                "b": ["DeveloperAccess"],
                "c": ["PowerUserAccess"],
                "d": ["Billing"],
                "e": ["ReadOnlyAccess", "DeveloperAccess"],
                "f": ["Billing", "PowerUserAccess", "ReadOnlyAccess"],
                "g": [],
            }),
            None,
        ),
    )
    .unwrap();
    // Unmapped -> read, several sets combine, no sets -> no project. The
    // claim does not count for humans.
    let read = vec!["iw/read"];
    let plan = DEVELOPER_ACCESS_SCOPES.to_vec();
    let all = ALL_PROJECT_SCOPES.to_vec();
    assert_eq!(
        scopes_of(&decision),
        BTreeMap::from([
            ("a", read.clone()),
            ("b", plan.clone()),
            ("c", all.clone()),
            ("d", read),
            ("e", plan),
            ("f", all),
        ])
    );
    assert!(!decision.allow);
}

#[test]
fn shipped_authz_gives_nothing_without_entitlements() {
    let decision = run_authz(ACCESS_REGO, human_input(json!({}), Some(("a", "iw/read")))).unwrap();
    assert!(decision.projects.is_empty());
    assert!(!decision.allow);
}

#[test]
fn shipped_authz_gives_ci_its_claim_with_its_project_scopes() {
    for (scopes, expected) in [
        (vec!["iw/read", "iw/apply"], vec!["iw/apply", "iw/read"]),
        (vec!["iw/destroy"], vec!["iw/destroy"]),
        (
            vec!["iw/read", "iw/plan", "iw/publish", "openid"],
            vec!["iw/plan", "iw/read"],
        ),
        (vec!["iw/publish"], vec![]),
        (vec![], vec![]),
    ] {
        let decision = run_authz(ACCESS_REGO, ci_input(&scopes, None)).unwrap();
        // Every claimed account gets the token's project scopes (publish is
        // not per account); permission sets do not count for CI.
        let want: BTreeMap<&str, Vec<&str>> =
            BTreeMap::from([(P_PLAN, expected.clone()), (P_DEPLOY, expected)]);
        assert_eq!(scopes_of(&decision), want, "{:?}", scopes);
    }
}

#[test]
fn shipped_authz_allows_exactly_the_scopes_of_the_account() {
    let sets = json!({ "r": ["ReadOnlyAccess"], "p": ["DeveloperAccess"], "d": ["PowerUserAccess"], "rp": ["ReadOnlyAccess", "DeveloperAccess"] });
    let cases = [
        ("r", "iw/read", true),
        ("r", "iw/plan", false),
        ("r", "iw/apply", false),
        ("p", "iw/plan", true),
        ("p", "iw/apply", false),
        ("p", "iw/destroy", false),
        // Two sets: the scopes of both.
        ("rp", "iw/plan", true),
        ("rp", "iw/reapply", false),
        ("d", "iw/plan", true),
        ("d", "iw/apply", true),
        ("d", "iw/reapply", true),
        ("d", "iw/destroy", true),
        ("d", "iw/publish", false),
        ("x", "iw/read", false),
    ];
    for (project, scope, allowed) in cases {
        let decision = run_authz(
            ACCESS_REGO,
            human_input(sets.clone(), Some((project, scope))),
        )
        .unwrap();
        assert_eq!(decision.allow, allowed, "{} {}", project, scope);
    }
    for (token, scope, allowed) in [
        ("iw/plan", "iw/plan", true),
        ("iw/plan", "iw/apply", false),
        ("iw/apply", "iw/apply", true),
        ("iw/apply", "iw/destroy", false),
        ("iw/destroy", "iw/destroy", true),
    ] {
        let decision = run_authz(ACCESS_REGO, ci_input(&[token], Some((P_PLAN, scope)))).unwrap();
        assert_eq!(decision.allow, allowed, "{} {}", token, scope);
        // Not in its claim.
        let decision = run_authz(
            ACCESS_REGO,
            ci_input(&[token], Some(("999999999999", scope))),
        )
        .unwrap();
        assert!(!decision.allow);
    }
}

#[test]
fn shipped_authz_checks_sensitive_reads_per_account() {
    let sets = json!({ "r": ["ReadOnlyAccess"], "p": ["DeveloperAccess"] });
    for scope in ["iw/graph", "iw/logs", "iw/changes", "iw/cost"] {
        let mut input = human_input(sets.clone(), Some(("r", scope)));
        input.as_object_mut().unwrap().remove("request");
        assert!(
            !run_authz(ACCESS_REGO, input.clone()).unwrap().allow,
            "{}",
            scope
        );
        input["project"] = json!("p");
        // Sensitive reads need no recent sign-in.
        input["claims"]["auth_time"] = json!(0);
        assert!(run_authz(ACCESS_REGO, input).unwrap().allow, "{}", scope);
    }
}

#[test]
fn shipped_authz_needs_a_recent_sign_in_for_deployments() {
    let sets = json!({ "d": ["PowerUserAccess"] });
    let mut input = human_input(sets, Some(("d", "iw/apply")));
    input["now"] = json!(1000 + 3600);
    let decision = run_authz(ACCESS_REGO, input.clone()).unwrap();
    assert!(decision.allow);
    assert!(decision.deny_reasons.is_empty());

    input["now"] = json!(1000 + 3601);
    let decision = run_authz(ACCESS_REGO, input.clone()).unwrap();
    assert!(!decision.allow);
    assert_eq!(
        decision.deny_reasons,
        BTreeSet::from(["sign_in_age".to_string()])
    );

    // No auth_time at all counts as too old.
    input["claims"] = json!({});
    assert!(!run_authz(ACCESS_REGO, input).unwrap().allow);
}

#[test]
fn shipped_authz_limits_ci_deployments_to_its_deploy_grants() {
    let scopes = ["iw/apply", "iw/reapply", "iw/destroy", "iw/logs"];
    let mut input = ci_input(&scopes, Some((P_PLAN, "iw/destroy")));
    assert!(run_authz(ACCESS_REGO, input.clone()).unwrap().allow);

    input["request"]["name"] = json!("network_core");
    let decision = run_authz(ACCESS_REGO, input.clone()).unwrap();
    assert!(!decision.allow);
    assert_eq!(
        decision.deny_reasons,
        BTreeSet::from(["not_granted".to_string()])
    );

    // A module of the same name is not the granted stack.
    input["request"] = json!({ "action": "apply", "kind": "module", "name": "stack_aa" });
    assert!(!run_authz(ACCESS_REGO, input.clone()).unwrap().allow);

    // The grants as the bridge issues them: a JSON string.
    let mut input = ci_input(&scopes, Some((P_PLAN, "iw/apply")));
    input["claims"]["infraweave:grants"] = json!("{\"deploy\":{\"stack\":[\"stack_aa\"]}}");
    assert!(run_authz(ACCESS_REGO, input.clone()).unwrap().allow);

    // Sensitive reads need no deploy grant.
    input["scope"] = json!("iw/logs");
    input["claims"]["infraweave:grants"] = json!("{}");
    assert!(run_authz(ACCESS_REGO, input).unwrap().allow);
}

#[test]
fn shipped_authz_needs_reapply_to_turn_on_auto_remediation() {
    let mut input = ci_input(&["iw/apply"], Some((P_PLAN, "iw/apply")));
    assert!(run_authz(ACCESS_REGO, input.clone()).unwrap().allow);
    input["request"]["auto_remediate"] = json!(true);
    let decision = run_authz(ACCESS_REGO, input.clone()).unwrap();
    assert!(!decision.allow);
    assert_eq!(
        decision.deny_reasons,
        BTreeSet::from(["auto_remediate".to_string()])
    );

    let mut input = ci_input(&["iw/apply", "iw/reapply"], Some((P_PLAN, "iw/apply")));
    input["request"]["auto_remediate"] = json!(true);
    assert!(run_authz(ACCESS_REGO, input).unwrap().allow);
}

// ---------------------------------------------------------------------------
// Loading and validating the authz
// ---------------------------------------------------------------------------

#[test]
fn compiled_authz_cache_is_per_table() {
    let cache = AuthzAccessCache {
        entry: Mutex::new(None),
    };
    assert!(cache.get("t").is_none());
    let compiled = Arc::new(authz::AuthzCompiled::compile(&authz_item(ACCESS_REGO)).unwrap());
    cache.insert("t", compiled.clone());
    assert_eq!(cache.get("t").unwrap().sha256, sha256_hex(ACCESS_REGO));
    assert!(cache.get("other-table").is_none());
}

#[test]
fn authz_outputs_are_validated() {
    let bad = [
        // Not a set of scopes.
        r#"package infraweave.access
projects := {"111111111111": "iw/read"}"#,
        r#"package infraweave.access
projects := {"111111111111": 3}"#,
        // Unknown scope, or one that is not per account.
        r#"package infraweave.access
projects := {"111111111111": {"infraweave/admin"}}"#,
        r#"package infraweave.access
projects := {"111111111111": {"iw/publish"}}"#,
        r#"package infraweave.access
projects := {"111111111111": {"read"}}"#,
        r#"package infraweave.access
projects := {"111111111111": [1]}"#,
        // Bad key.
        r#"package infraweave.access
projects := {"111/111": {"iw/read"}}"#,
        r#"package infraweave.access
projects := {"": {"iw/read"}}"#,
        // Not an object.
        r#"package infraweave.access
projects := ["111111111111"]"#,
        // allow is not a boolean.
        r#"package infraweave.access
projects := {}
allow := "yes""#,
        // Unknown deny reason.
        r#"package infraweave.access
projects := {}
deny_reasons := {"because"}"#,
    ];
    for rego in bad {
        assert!(
            run_authz(
                rego,
                human_input(json!({}), Some(("111111111111", "iw/read")))
            )
            .is_err(),
            "{}",
            rego
        );
    }
    // Undefined projects and allow are "nothing" and "deny".
    let empty = run_authz(
        "package infraweave.access",
        human_input(json!({}), Some(("111111111111", "iw/read"))),
    )
    .unwrap();
    assert_eq!(empty, authz::AuthzAccessDecision::default());
    // An empty set is valid: the account, with nothing in it.
    let none = run_authz(
        "package infraweave.access\nprojects := {\"111111111111\": set()}",
        human_input(json!({}), None),
    )
    .unwrap();
    assert_eq!(none.projects["111111111111"].len(), 0);
    // A long but valid key.
    let long = format!(
        "package infraweave.access\nprojects := {{\"{}\": {{\"iw/read\"}}}}",
        "a".repeat(128)
    );
    assert!(run_authz(&long, human_input(json!({}), None)).is_ok());
    let too_long = format!(
        "package infraweave.access\nprojects := {{\"{}\": {{\"iw/read\"}}}}",
        "a".repeat(129)
    );
    assert!(run_authz(&too_long, human_input(json!({}), None)).is_err());
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn authz_problems_fail_closed_with_503() {
    let _env = env_lock();
    let cases = [
        ("missing item", None),
        (
            "compile error",
            Some(authz_item("package infraweave.access\nallow if {")),
        ),
        (
            "bad scope",
            Some(authz_item(
                "package infraweave.access\nprojects := {\"222222222222\": {\"infraweave/owner\"}}",
            )),
        ),
        (
            "bad key",
            Some(authz_item(
                "package infraweave.access\nprojects := {\"a b\": {\"iw/read\"}}",
            )),
        ),
        (
            "evaluation error",
            Some(authz_item(
                "package infraweave.access\nimport rego.v1\nprojects[\"a\"] := {\"iw/read\"} if { 1 / 0 > 0 }\nallow if { 1 / 0 > 0 }",
            )),
        ),
    ];
    for (name, item) in cases {
        let store = store_with_alice();
        store.set_authz(item);
        for claims in [human_claims(), ci_claims("iw/read iw/apply")] {
            let err = decide(config(), &store, &claims, P_DEPLOY, Action::Apply)
                .await
                .unwrap_err();
            assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE, "{}", name);
        }
        let (status, body) = call(
            config(),
            &store,
            Method::GET,
            "/api/v1/auth/access",
            Some(&human_claims()),
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{}", name);
        assert_eq!(body["error"], "temporarily_unavailable", "{}", name);
        // Plain reads never load the authz, so a broken one does not
        // affect them.
        assert!(
            with_access(
                config(),
                store.clone(),
                ensure_project_access(
                    AuthMode::STRICT,
                    &headers_for(&human_claims()),
                    P_DEPLOY,
                    Action::Read
                ),
            )
            .await
            .is_ok(),
            "{}",
            name
        );
    }
}

#[allow(clippy::await_holding_lock)]
#[test]
fn authz_input_has_the_contract_shape() {
    let _env = env_lock();
    let claims = json!({
        "username": ALICE,
        "scope": "openid iw/read iw/apply",
        crate::auth_handler::allowed_projects_claim_key(): "111111111111, 222222222222",
    });
    let subject = Subject {
        caller: "human",
        username: ALICE.to_string(),
        permission_sets: BTreeMap::from([(
            P_DEPLOY.to_string(),
            vec!["PowerUserAccess".to_string()],
        )]),
        entitlements_updated_at: Some(1),
        entitlements_expires_at: Some(2),
    };
    let mut t = target("stack_aa");
    t.auto_remediate = true;
    let request = AccessRequest {
        project: P_DEPLOY,
        action: Action::Apply,
        target: Some(&t),
    };
    assert_eq!(
        authz_input(&subject, &claims, Some(&request), 1795181300),
        json!({
            "caller": "human",
            "scope": "iw/apply",
            "project": P_DEPLOY,
            "username": ALICE,
            "permission_sets": { P_DEPLOY: ["PowerUserAccess"] },
            "claim_projects": ["111111111111", "222222222222"],
            "scopes": ["openid", "iw/read", "iw/apply"],
            "claims": claims,
            "now": 1795181300,
            "request": {
                "action": "apply",
                "project": P_DEPLOY,
                "region": "us-west-2",
                "environment": "github/repo",
                "deployment_id": "stack/stack_aa",
                "kind": "stack",
                "name": "stack_aa",
                "track": "stable",
                "version": "1.0.0",
                "auto_remediate": true,
            },
        })
    );
    // A sensitive read: no request block.
    let read = AccessRequest {
        project: P_DEPLOY,
        action: Action::Logs,
        target: None,
    };
    let input = authz_input(&subject, &claims, Some(&read), 1);
    assert_eq!(input["scope"], "iw/logs");
    assert!(input.get("request").is_none());
    let listing = authz_input(&subject, &claims, None, 1);
    assert!(listing.get("scope").is_none());
    assert!(listing.get("project").is_none());
}

// ---------------------------------------------------------------------------
// Decisions with the shipped authz
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stale_entitlements_are_ignored() {
    let store = store_with_authz();
    let config = config();
    store.set_entitlements(
        ALICE,
        alice_entitlements(now_epoch() - config.entitlements_max_age_seconds - 1),
    );
    assert_eq!(
        check(config.clone(), &store, P_DEPLOY, Action::Read).await,
        Err(AccessError::NoEntitlement)
    );

    store.set_entitlements(
        ALICE,
        alice_entitlements(now_epoch() - config.entitlements_max_age_seconds + 60),
    );
    assert!(check(config.clone(), &store, P_DEPLOY, Action::Read)
        .await
        .is_ok());

    // With the trigger's expires_at, that decides, not the max age.
    let mut item = alice_entitlements(now_epoch() - 10);
    item.expires_at = Some(now_epoch() - 1);
    store.set_entitlements(ALICE, item.clone());
    assert_eq!(
        check(config.clone(), &store, P_DEPLOY, Action::Apply).await,
        Err(AccessError::NoEntitlement)
    );
    let mut old_but_live =
        alice_entitlements(now_epoch() - config.entitlements_max_age_seconds - 1_000);
    old_but_live.expires_at = Some(now_epoch() + 60);
    store.set_entitlements(ALICE, old_but_live);
    assert!(check(config, &store, P_DEPLOY, Action::Apply).await.is_ok());
}

#[test]
fn expires_at_is_exclusive() {
    let config = config();
    let mut item = alice_entitlements(100);
    item.expires_at = Some(200);
    assert!(config.is_fresh(&item, 199));
    assert!(!config.is_fresh(&item, 200));
}

#[tokio::test]
async fn no_entitlement_is_the_existing_403() {
    let store = store_with_alice();
    let err = check(config(), &store, P_NONE, Action::Read)
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        err.body(),
        json!({ "error": "Access denied to this project" })
    );

    // No item at all.
    let empty = store_with_authz();
    assert_eq!(
        check(config(), &empty, P_DEPLOY, Action::Read).await,
        Err(AccessError::NoEntitlement)
    );
}

#[tokio::test]
async fn missing_scope_in_the_account_is_insufficient_access() {
    let store = store_with_alice();
    let err = check(config(), &store, P_PLAN, Action::Apply)
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        err.body(),
        json!({
            "error": "insufficient_access",
            "error_description": "Your access in 111111111111 (ReadOnlyAccess, DeveloperAccess) allows iw/changes, iw/cost, iw/graph, iw/logs, iw/plan, iw/read; apply needs iw/apply",
            "project": P_PLAN,
            "scopes": DEVELOPER_ACCESS_SCOPES,
            "required_scope": "iw/apply",
        })
    );

    let err = check(config(), &store, P_READ, Action::Plan)
        .await
        .unwrap_err();
    assert_eq!(
        err.body()["error_description"],
        "Your access in 333333333333 (ReadOnlyAccess) allows iw/read; plan needs iw/plan"
    );

    // Each scope separately: PowerUserAccess has all of them, DeveloperAccess only plan.
    for action in [
        Action::Plan,
        Action::Apply,
        Action::Reapply,
        Action::Destroy,
    ] {
        assert!(
            check(config(), &store, P_DEPLOY, action).await.is_ok(),
            "{:?}",
            action
        );
        assert_eq!(
            check(config(), &store, P_PLAN, action).await.is_ok(),
            action == Action::Plan,
            "{:?}",
            action
        );
    }
}

#[test]
fn entitlements_cache_expires() {
    let cache = EntitlementsCache::new();
    assert_eq!(cache.get(ALICE), None);
    cache.insert(ALICE, Some(alice_entitlements(1)), Duration::from_secs(30));
    assert_eq!(cache.get(ALICE), Some(Some(alice_entitlements(1))));
    cache.insert("bob", None, Duration::from_secs(30));
    assert_eq!(cache.get("bob"), Some(None));
    cache.insert(ALICE, Some(alice_entitlements(1)), Duration::ZERO);
    assert_eq!(cache.get(ALICE), None);
}

#[tokio::test]
async fn table_errors_fail_closed() {
    let store = store_with_alice();
    store.fail.store(true, Ordering::SeqCst);
    for action in [
        Action::Plan,
        Action::Apply,
        Action::Reapply,
        Action::Destroy,
    ] {
        let err = check(config(), &store, P_DEPLOY, action).await.unwrap_err();
        assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(err.body()["error"], "temporarily_unavailable");
    }
}

// ---------------------------------------------------------------------------
// ensure_project_access (the entry point routes use)
// ---------------------------------------------------------------------------

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn claim_mode_is_unchanged() {
    let _env = env_lock();
    let store = store_with_alice();
    // The claim grants 444... and 555...; entitlements are not consulted.
    let headers = headers_for(&human_id_claims());
    let result = with_access(
        claim_config(),
        store.clone(),
        ensure_project_access(AuthMode::STRICT, &headers, "444444444444", Action::Destroy),
    )
    .await;
    assert!(result.is_ok());
    let (status, Json(body)) = with_access(
        claim_config(),
        store.clone(),
        ensure_project_access(AuthMode::STRICT, &headers, P_DEPLOY, Action::Read),
    )
    .await
    .unwrap_err();
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, json!({ "error": "Access denied to this project" }));
    assert_eq!(store.entitlement_reads.load(Ordering::SeqCst), 0);
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn ci_tokens_are_decided_by_the_authz() {
    let _env = env_lock();
    let store = store_with_alice();
    let deployer = ci_claims("iw/read iw/plan iw/apply iw/logs");
    for action in [Action::Read, Action::Logs] {
        let result = with_access(
            config(),
            store.clone(),
            ensure_project_access(AuthMode::STRICT, &headers_for(&deployer), P_PLAN, action),
        )
        .await;
        assert!(result.is_ok(), "{:?}", action);
    }
    // Deployments of stack_aa, which its deploy grants list.
    for action in [Action::Plan, Action::Apply] {
        assert!(
            decide(config(), &store, &deployer, P_PLAN, action)
                .await
                .is_ok(),
            "{:?}",
            action
        );
    }
    // Another stack in the same account: not granted.
    let err = decide_target(
        config(),
        &store,
        &deployer,
        P_PLAN,
        Action::Apply,
        &target("network_core"),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.body(),
        json!({
            "error": "insufficient_access",
            "error_description": "github:example-org/repo may not apply stack network_core: not in its deploy grants",
            "project": P_PLAN,
            "deployment_id": "stack/network_core",
            "required_scope": "iw/apply",
        })
    );
    // Turning on auto-remediation without reapply.
    let mut remediating = target("stack_aa");
    remediating.auto_remediate = true;
    let err = decide_target(
        config(),
        &store,
        &deployer,
        P_PLAN,
        Action::Apply,
        &remediating,
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.body()["error_description"],
        "Automatic drift remediation also needs iw/reapply in 111111111111"
    );
    // Not in its claim.
    assert_eq!(
        decide(config(), &store, &deployer, P_DEPLOY, Action::Read).await,
        Err(AccessError::NoEntitlement)
    );
    // Without destroy in the token, destroy is insufficient_access, without
    // permission sets in the description.
    let err = decide(config(), &store, &deployer, P_PLAN, Action::Destroy)
        .await
        .unwrap_err();
    assert_eq!(
        err.body(),
        json!({
            "error": "insufficient_access",
            "error_description": "Your access in 111111111111 allows iw/apply, iw/logs, iw/plan, iw/read; destroy needs iw/destroy",
            "project": P_PLAN,
            "scopes": ["iw/apply", "iw/logs", "iw/plan", "iw/read"],
            "required_scope": "iw/destroy",
        })
    );
    // Entitlements are never read for CI, but the authz is: table down -> 503.
    assert_eq!(store.entitlement_reads.load(Ordering::SeqCst), 0);
    store.fail.store(true, Ordering::SeqCst);
    let err = decide(config(), &store, &deployer, P_PLAN, Action::Apply)
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn deployments_need_a_recent_sign_in_reads_do_not() {
    let store = store_with_alice();
    let mut old = human_claims();
    old["auth_time"] = json!(now_epoch() - 3_700);
    for action in [
        Action::Plan,
        Action::Apply,
        Action::Reapply,
        Action::Destroy,
    ] {
        let err = decide(config(), &store, &old, P_DEPLOY, action)
            .await
            .unwrap_err();
        assert_eq!(err, AccessError::ReauthenticationRequired, "{:?}", action);
        assert_eq!(err.status(), StatusCode::FORBIDDEN);
        assert_eq!(err.body()["error"], "reauthentication_required");
    }
    for action in [Action::Graph, Action::Logs, Action::Changes, Action::Cost] {
        assert!(
            decide(config(), &store, &old, P_DEPLOY, action)
                .await
                .is_ok(),
            "{:?}",
            action
        );
    }
    // A missing scope is reported as such, not as an old sign-in.
    assert!(matches!(
        decide(config(), &store, &old, P_READ, Action::Apply).await,
        Err(AccessError::InsufficientAccess { .. })
    ));
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn ci_tokens_go_through_the_authz_in_claim_mode_too() {
    let _env = env_lock();
    let store = store_with_alice();
    let ci = headers_for(&ci_claims("iw/read iw/logs"));
    assert!(with_access(
        claim_config(),
        store.clone(),
        ensure_project_access(AuthMode::STRICT, &ci, P_PLAN, Action::Logs),
    )
    .await
    .is_ok());
    assert_eq!(store.authz_reads.load(Ordering::SeqCst), 1);
    // ... so they need the authz item.
    store.set_authz(None);
    let (status, _) = with_access(
        claim_config(),
        store.clone(),
        ensure_project_access(AuthMode::STRICT, &ci, P_PLAN, Action::Logs),
    )
    .await
    .unwrap_err();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    // People in claim mode keep the claim check alone.
    let people = headers_for(&human_id_claims());
    assert!(with_access(
        claim_config(),
        store.clone(),
        ensure_project_access(AuthMode::STRICT, &people, "444444444444", Action::Logs),
    )
    .await
    .is_ok());
}

#[tokio::test]
async fn humans_without_a_username_are_denied() {
    let store = store_with_alice();
    let headers = headers_for(&json!({
        "token_use": "access",
        "client_id": "human",
        "sub": "x",
        crate::auth_handler::allowed_projects_claim_key(): P_DEPLOY,
    }));
    let (status, Json(body)) = with_access(
        config(),
        store,
        ensure_project_access(AuthMode::STRICT, &headers, P_DEPLOY, Action::Plan),
    )
    .await
    .unwrap_err();
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body,
        json!({ "error": "Access denied: no username in token" })
    );
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn entitlements_mode_only_trusts_verified_claims() {
    let _env = env_lock();
    let store = store_with_alice();
    // A user header and a bearer token, but no gateway-verified claims.
    let mut headers = HeaderMap::new();
    headers.insert("x-auth-user", ALICE.parse().unwrap());
    let token = format!(
        "Bearer e30.{}.sig",
        encode(
            &json!({ crate::auth_handler::allowed_projects_claim_key(): P_DEPLOY, "username": ALICE })
        )
    );
    headers.insert("authorization", token.parse().unwrap());
    let (status, _) = with_access(
        config(),
        store,
        ensure_project_access(AuthMode::STRICT, &headers, P_DEPLOY, Action::Plan),
    )
    .await
    .unwrap_err();
    assert_eq!(status, StatusCode::FORBIDDEN);
}

// ---------------------------------------------------------------------------
// Router: project-scoped routes
// ---------------------------------------------------------------------------

// ENV_LOCK serializes env vars the router reads; tokio tests run on a
// current-thread runtime, so holding it across awaits cannot deadlock.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn plain_reads_use_only_the_claim() {
    let _env = env_lock();
    // No entitlements item for Alice: plain reads must not need one.
    let store = store_with_authz();
    let headers = headers_for(&human_claims());
    let read = |project: &'static str| {
        with_access(
            config(),
            store.clone(),
            ensure_project_access(AuthMode::STRICT, &headers, project, Action::Read),
        )
    };
    assert!(read(P_DEPLOY).await.is_ok());
    let (status, Json(body)) = read(P_NONE).await.unwrap_err();
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, json!({ "error": "Access denied to this project" }));
    // The access table is never read for a plain read, so an outage does
    // not affect them.
    assert_eq!(store.entitlement_reads.load(Ordering::SeqCst), 0);
    assert_eq!(store.authz_reads.load(Ordering::SeqCst), 0);
    store.fail.store(true, Ordering::SeqCst);
    assert!(read(P_DEPLOY).await.is_ok());
}

// ENV_LOCK serializes env vars the router reads; tokio tests run on a
// current-thread runtime, so holding it across awaits cannot deadlock.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn router_sensitive_reads_go_through_the_authz() {
    let _env = env_lock();
    let store = store_with_alice();
    let claims = human_claims();
    // The cost routes need iw/cost in every project. Two projects make
    // the handler answer 400 right after the access check, so 400 means
    // "allowed" and nothing touches AWS.
    let costs = |projects: &str| format!("/api/v1/costs/{}/us-west-2", projects);
    let (status, _) = call(
        config(),
        &store,
        Method::GET,
        &costs("222222222222,111111111111"),
        Some(&claims),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // ReadOnlyAccess in 333...: no cost there.
    let (status, body) = call(
        config(),
        &store,
        Method::GET,
        &costs("222222222222,333333333333"),
        Some(&claims),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "insufficient_access");
    assert_eq!(body["required_scope"], "iw/cost");

    // Not in the token's claim.
    let (status, body) = call(
        config(),
        &store,
        Method::GET,
        &costs("222222222222,999999999999"),
        Some(&claims),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, json!({ "error": "Access denied to this project" }));

    // Table down: sensitive reads fail closed.
    store.fail.store(true, Ordering::SeqCst);
    let (status, _) = call(
        config(),
        &store,
        Method::GET,
        &costs("222222222222,111111111111"),
        Some(&claims),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    // People in claim mode: the claim alone, even with the table down.
    let (status, _) = call(
        claim_config(),
        &store,
        Method::GET,
        &costs("444444444444,555555555555"),
        Some(&human_id_claims()),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn plan_and_deploy_need_the_claim_and_the_authz() {
    let _env = env_lock();
    let store = store_with_alice();
    // Entitled to deploy in P_DEPLOY, but the token's claim does not list it.
    let mut claims = human_claims();
    claims[crate::auth_handler::allowed_projects_claim_key()] = json!(P_PLAN);
    let (status, body) = with_access(
        config(),
        store.clone(),
        ensure_project_access(
            AuthMode::STRICT,
            &headers_for(&claims),
            P_DEPLOY,
            Action::Apply,
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body.0, json!({ "error": "Access denied to this project" }));
    assert_eq!(store.authz_reads.load(Ordering::SeqCst), 0);

    // In the claim: the authz decides, from the entitlements item.
    assert!(with_access(
        config(),
        store.clone(),
        ensure_project_access(
            AuthMode::STRICT,
            &headers_for(&human_claims()),
            P_DEPLOY,
            Action::Apply
        ),
    )
    .await
    .is_ok());
    assert_eq!(store.entitlement_reads.load(Ordering::SeqCst), 1);
    assert_eq!(store.authz_reads.load(Ordering::SeqCst), 1);
}

/// A prepared deployment request (`payload` + `variables`), which reaches
/// the access check without any AWS call: the authz decides on it right
/// before the runner would start.
fn prepared(command: &str, project: &str, stack: &str) -> Value {
    let mut payload = crate::deployment_routes::tests::payload(command);
    payload.project_id = project.into();
    payload.region = "us-west-2".into();
    payload.environment = "github/repo".into();
    payload.deployment_id = format!("stack/{}", stack);
    payload.module = stack.into();
    payload.module_type = "stack".into();
    payload.drift_detection = Default::default();
    json!({ "payload": payload, "variables": {} })
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn router_deployments_are_decided_on_the_final_payload() {
    let _env = env_lock();
    let store = store_with_alice();
    let mut claims = human_claims();
    claims["scope"] = json!("openid iw/read iw/plan iw/apply iw/reapply iw/destroy");
    let post = |uri: &'static str, claims: Value, body: Value| {
        let store = store.clone();
        async move { call(config(), &store, Method::POST, uri, Some(&claims), body).await }
    };

    // Plan in a read-only project; apply and destroy where DeveloperAccess has only plan.
    for (uri, body, scope) in [
        (
            "/api/v1/plan",
            prepared("plan", P_READ, "stack_aa"),
            "iw/plan",
        ),
        (
            "/api/v1/apply",
            prepared("apply", P_PLAN, "stack_aa"),
            "iw/apply",
        ),
        (
            "/api/v1/destroy",
            prepared("destroy", P_PLAN, "stack_aa"),
            "iw/destroy",
        ),
    ] {
        let (status, body) = post(uri, claims.clone(), body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{}", uri);
        assert_eq!(body["error"], "insufficient_access", "{}", uri);
        assert_eq!(body["required_scope"], scope, "{}", uri);
    }

    // An old sign-in, where the scope would be there.
    let mut old = claims.clone();
    old["auth_time"] = json!(now_epoch() - 3_700);
    let (status, body) = post(
        "/api/v1/apply",
        old,
        prepared("apply", P_DEPLOY, "stack_aa"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "reauthentication_required");

    // CI: a stack outside its deploy grants, from the payload it would run.
    let ci = ci_claims("iw/read iw/apply");
    let (status, body) = post(
        "/api/v1/apply",
        ci,
        prepared("apply", P_PLAN, "network_core"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["deployment_id"], "stack/network_core");

    // Table down: fail closed.
    store.fail.store(true, Ordering::SeqCst);
    let (status, _) = post(
        "/api/v1/apply",
        claims,
        prepared("apply", P_DEPLOY, "stack_aa"),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

// ---------------------------------------------------------------------------
// Router: /api/v1/auth/*
// ---------------------------------------------------------------------------

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn access_for_a_human_in_entitlements_mode() {
    let _env = env_lock();
    let store = store_with_alice();
    let updated_at = now_epoch() - 10;
    let mut item = alice_entitlements(updated_at);
    item.expires_at = Some(updated_at + 90_000);
    store.set_entitlements(ALICE, item);

    // The token carries read, plan and apply.
    let (status, body) = call(
        config(),
        &store,
        Method::GET,
        "/api/v1/auth/access",
        Some(&human_claims()),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "username": ALICE,
            "caller": "human",
            "project_access": "entitlements",
            "token_scopes": ["iw/apply", "iw/plan", "iw/read", "openid"],
            "projects": {
                P_DEPLOY: {
                    "scopes": ["iw/apply", "iw/plan", "iw/read"],
                    "not_in_token": [
                        "iw/changes",
                        "iw/cost",
                        "iw/destroy",
                        "iw/graph",
                        "iw/logs",
                        "iw/reapply",
                    ],
                },
                P_PLAN: {
                    "scopes": ["iw/plan", "iw/read"],
                    "not_in_token": [
                        "iw/changes",
                        "iw/cost",
                        "iw/graph",
                        "iw/logs",
                    ],
                },
                P_READ: { "scopes": ["iw/read"], "not_in_token": [] },
            },
            "entitlements_updated_at": updated_at,
            "entitlements_expires_at": updated_at + 90_000,
        })
    );

    // Expired entitlements: the claimed accounts with read only, and the
    // timestamps show why.
    let mut expired = alice_entitlements(now_epoch() - 100);
    expired.expires_at = Some(now_epoch() - 1);
    store.set_entitlements(ALICE, expired);
    let (_, body) = call(
        config(),
        &store,
        Method::GET,
        "/api/v1/auth/access",
        Some(&human_claims()),
        json!({}),
    )
    .await;
    assert_eq!(
        body["projects"][P_DEPLOY],
        json!({ "scopes": ["iw/read"], "not_in_token": [] })
    );
    assert_eq!(body["entitlements_expires_at"], json!(now_epoch() - 1));

    // No item at all.
    let (_, body) = call(
        config(),
        &store_with_authz(),
        Method::GET,
        "/api/v1/auth/access",
        Some(&human_claims()),
        json!({}),
    )
    .await;
    assert_eq!(
        body["projects"][P_PLAN],
        json!({ "scopes": ["iw/read"], "not_in_token": [] })
    );
    assert_eq!(body["entitlements_updated_at"], Value::Null);

    store.fail.store(true, Ordering::SeqCst);
    let (status, body) = call(
        config(),
        &store,
        Method::GET,
        "/api/v1/auth/access",
        Some(&human_claims()),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "temporarily_unavailable");
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn access_in_claim_mode_and_for_ci() {
    let _env = env_lock();
    let store = store_with_alice();

    // Claim mode: every project scope in every claimed account; the ID token
    // carries no scopes, so all of them are "not in token".
    let (status, body) = call(
        claim_config(),
        &store,
        Method::GET,
        "/api/v1/auth/access",
        Some(&human_id_claims()),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let everything = json!({ "scopes": [], "not_in_token": ALL_PROJECT_SCOPES });
    assert_eq!(
        body,
        json!({
            "username": ALICE,
            "caller": "human",
            "project_access": "claim",
            "token_scopes": [],
            "projects": { "444444444444": everything, "555555555555": everything },
            "entitlements_updated_at": null,
            "entitlements_expires_at": null,
        })
    );

    // CI in entitlements mode: the authz gives the token's project scopes.
    for (scope, expected) in [
        ("iw/read", vec!["iw/read"]),
        ("iw/read iw/plan", vec!["iw/plan", "iw/read"]),
        ("iw/read iw/apply iw/publish", vec!["iw/apply", "iw/read"]),
    ] {
        let (status, body) = call(
            config(),
            &store,
            Method::GET,
            "/api/v1/auth/access",
            Some(&ci_claims(scope)),
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{}", scope);
        assert_eq!(body["caller"], "ci", "{}", scope);
        assert_eq!(body["username"], "github:example-org/repo", "{}", scope);
        assert_eq!(
            body["projects"],
            json!({ P_PLAN: { "scopes": expected, "not_in_token": [] } }),
            "{}",
            scope
        );
        assert_eq!(body["entitlements_updated_at"], Value::Null);
    }

    let (status, _) = call(
        config(),
        &store,
        Method::GET,
        "/api/v1/auth/access",
        None,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn meta_reports_no_scopes() {
    // Clients choose their own login scopes; meta never suggests any, even
    // with OIDC_SCOPES (the /auth/token fallback) set.
    let _env = env_lock();
    let store = store_with_alice();
    let previous = std::env::var("OIDC_SCOPES").ok();
    std::env::set_var("OIDC_SCOPES", "openid email profile iw/read");
    let (status, body) = call(
        config(),
        &store,
        Method::GET,
        "/api/v1/meta",
        None,
        json!({}),
    )
    .await;
    match previous {
        Some(v) => std::env::set_var("OIDC_SCOPES", v),
        None => std::env::remove_var("OIDC_SCOPES"),
    }
    assert_eq!(status, StatusCode::OK);
    assert!(body.get("region").is_some());
    assert!(body.get("auth").is_none(), "{}", body);
}

// ---------------------------------------------------------------------------
// Token-scoped lists
// ---------------------------------------------------------------------------

#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn token_scoped_lists_use_the_claim() {
    let _env = env_lock();
    let store = store_with_alice();
    for config in [config(), claim_config()] {
        for (claims, expected) in [
            (human_claims(), json!([P_PLAN, P_DEPLOY, P_READ])),
            (ci_claims("iw/read"), json!([P_PLAN])),
        ] {
            let mut payload = json!({});
            let response = with_access(config.clone(), store.clone(), async {
                crate::http_router::apply_project_scope(
                    AuthMode::STRICT,
                    &headers_for(&claims),
                    &mut payload,
                )
            })
            .await;
            assert!(response.is_none());
            assert_eq!(payload["allowed_projects"], expected);
        }
    }
    // Lists are reads: the access table is not involved.
    assert_eq!(store.entitlement_reads.load(Ordering::SeqCst), 0);
    assert_eq!(store.authz_reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn exchange_authz_is_read_from_the_table() {
    let store = Arc::new(MemoryAccessStore::default());
    let ctx = AccessContext::for_test(config(), store.clone());
    let err = ctx.exchange_authz().await.unwrap_err();
    assert!(err.to_string().contains("AUTHZ#exchange"), "{}", err);

    let rego = "package infraweave.exchange\nallow := false\n";
    store.set_exchange_authz(Some(authz_item(rego)));
    assert_eq!(ctx.exchange_authz().await.unwrap(), rego);

    store.set_exchange_authz(Some(authz_item("")));
    let err = ctx.exchange_authz().await.unwrap_err();
    assert!(err.to_string().contains("empty"), "{}", err);

    let no_table = AccessConfig {
        table_name: None,
        ..config()
    };
    assert!(AccessContext::for_test(no_table, store)
        .exchange_authz()
        .await
        .is_err());
}

/// The central Terraform module ships a copy of `access.rego` as its default
/// authz; the two must stay byte-identical (see README.md).
#[test]
fn terraform_default_authz_is_the_shipped_example() {
    assert_eq!(
        ACCESS_REGO,
        include_str!("../../../terraform/aws/central/access.rego")
    );
}
