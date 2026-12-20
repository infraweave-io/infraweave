use super::*;
use crate::access::store::{memory::MemoryAccessStore, AuthzItem};
use crate::access::{AccessConfig, TestOverride, TEST_OVERRIDE};
use serde_json::json;
use std::sync::{Mutex, MutexGuard};

static ENV_LOCK: Mutex<()> = Mutex::new(());

const GITHUB_OIDC_REGO: &str = include_str!("github_oidc.rego");
const JWT_USER_RAW_REGO: &str = include_str!("jwt_user_raw.rego");
const AWS_IAM_RAW_REGO: &str = include_str!("aws_iam_raw.rego");
const M2M_BRIDGE_RAW_REGO: &str = include_str!("m2m_bridge_raw.rego");

const GITHUB_OIDC_ISS: &str = "https://token.actions.githubusercontent.com";
const COGNITO_ISS: &str = "https://cognito-idp.us-west-2.amazonaws.com/us-west-2_example";
const GITLAB_ISS: &str = "https://gitlab.com";
const OTHER_ISS: &str = "https://example.com";
/// Placeholders pinned in m2m_bridge_raw.rego.
const M2M_BRIDGE_CLIENT_ID: &str = "examplebridgeclientid0000";

/// The publish authz item the next `publish_allowed` reads; `None` means the
/// access table has no `AUTHZ#publish` item.
static POLICY: Mutex<Option<String>> = Mutex::new(None);

/// Serialize tests on the shared policy and start each from a clean slate.
/// Hold the returned guard for the lifetime of the test.
fn test_setup() -> MutexGuard<'static, ()> {
    let guard = ENV_LOCK.lock().unwrap();
    *POLICY.lock().unwrap() = None;
    guard
}

fn publish_allowed(
    claims: &Value,
    resource_type: &str,
    resource_name: &str,
    track: Option<&str>,
) -> bool {
    let store = Arc::new(MemoryAccessStore::default());
    store.set_publish_authz(POLICY.lock().unwrap().clone().map(|rego| AuthzItem {
        rego,
        updated_at: "2026-01-01T00:00:00Z".to_string(),
    }));
    let access = TestOverride {
        config: AccessConfig {
            table_name: Some("infraweave-access-test".to_string()),
            ..AccessConfig::default()
        },
        store,
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(TEST_OVERRIDE.scope(
            access,
            check_publish(
                claims,
                &PublishRequest::publish(resource_type, resource_name, track),
            ),
        ))
}

fn install_policy(policy: String) {
    *POLICY.lock().unwrap() = Some(policy);
}

fn replace_set(policy: &str, name: &str, values: &[&str]) -> String {
    let set = format!(
        "{{{}}}",
        values
            .iter()
            .map(|v| format!("\"{}\"", v))
            .collect::<Vec<_>>()
            .join(", ")
    );
    policy.replace(
        &format!("{} := set()", name),
        &format!("{} := {}", name, set),
    )
}

fn use_github_oidc_policy() {
    install_policy(GITHUB_OIDC_REGO.to_string());
}

fn use_aws_iam_raw_policy_with_admin_arns(arns: &[&str]) {
    install_policy(replace_set(AWS_IAM_RAW_REGO, "admin_aws_role_arns", arns));
}

fn use_aws_iam_raw_policy_with_admin_ids(ids: &[&str]) {
    install_policy(replace_set(AWS_IAM_RAW_REGO, "admin_aws_role_ids", ids));
}

fn use_jwt_user_raw_policy_with(name: &str, values: &[&str]) {
    install_policy(replace_set(JWT_USER_RAW_REGO, name, values));
}

#[test]
fn check_publish_requires_the_publish_authz_item() {
    let _guard = test_setup();
    let claims = json!({
        "iss": GITHUB_OIDC_ISS,
        "repository": "infraweave-io/tf-module-s3bucket",
        "repository_owner": "infraweave-io",
        "ref": "refs/heads/main"
    });

    assert!(!publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));

    use_github_oidc_policy();
    assert!(publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn detect_routes_github_issuer_to_github_oidc() {
    let claims = json!({ "iss": GITHUB_OIDC_ISS });
    assert_eq!(
        IdentityProvider::detect(&claims),
        IdentityProvider::GitHubOidc
    );
}

#[test]
fn detect_falls_back_to_raw_for_other_issuers() {
    let claims = json!({ "iss": GITLAB_ISS });
    assert_eq!(IdentityProvider::detect(&claims), IdentityProvider::Raw);

    let claims = json!({});
    assert_eq!(IdentityProvider::detect(&claims), IdentityProvider::Raw);
}

#[test]
fn rego_policy_allows_matching_publish() {
    let _guard = test_setup();
    use_github_oidc_policy();

    let claims = json!({
        "iss": GITHUB_OIDC_ISS,
        "repository": "infraweave-io/tf-module-s3bucket",
        "repository_owner": "infraweave-io",
        "ref": "refs/heads/main"
    });

    assert!(publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
    assert!(!publish_allowed(&claims, "module", "eks", Some("stable")));
}

#[test]
fn rego_policy_denies_stable_publish_from_non_main_ref() {
    let _guard = test_setup();
    use_github_oidc_policy();

    let claims = json!({
        "iss": GITHUB_OIDC_ISS,
        "repository": "infraweave-io/tf-module-s3bucket",
        "repository_owner": "infraweave-io",
        "ref": "refs/heads/feature"
    });

    assert!(!publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn rego_policy_allows_dev_publish_from_non_main_ref() {
    let _guard = test_setup();
    use_github_oidc_policy();

    let claims = json!({
        "iss": GITHUB_OIDC_ISS,
        "repository": "infraweave-io/tf-module-s3bucket",
        "repository_owner": "infraweave-io",
        "ref": "refs/heads/feature"
    });

    assert!(publish_allowed(&claims, "module", "s3bucket", Some("dev")));
}

#[test]
fn rego_policy_allows_matching_policy_publish_without_track() {
    let _guard = test_setup();
    use_github_oidc_policy();

    let claims = json!({
        "iss": GITHUB_OIDC_ISS,
        "repository": "infraweave-io/tf-policy-guardrail",
        "repository_owner": "infraweave-io",
        "ref": "refs/heads/feature"
    });

    assert!(publish_allowed(&claims, "policy", "guardrail", None));
    assert!(!publish_allowed(&claims, "policy", "baseline", None));
}

#[test]
fn rego_policy_denies_cross_module_publish() {
    let _guard = test_setup();
    use_github_oidc_policy();

    let claims = json!({
        "iss": GITHUB_OIDC_ISS,
        "repository": "infraweave-io/tf-module-other",
        "repository_owner": "infraweave-io",
        "ref": "refs/heads/main"
    });

    assert!(!publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn rego_policy_denies_publish_from_foreign_tenant() {
    let _guard = test_setup();
    use_github_oidc_policy();

    let claims = json!({
        "iss": GITHUB_OIDC_ISS,
        "repository": "attacker-org/tf-module-s3bucket",
        "repository_owner": "attacker-org",
        "ref": "refs/heads/main"
    });

    assert!(!publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn rego_input_contains_identity_and_request() {
    let _guard = test_setup();
    let claims = json!({
        "iss": GITHUB_OIDC_ISS,
        "repository": "infraweave-io/modules",
        "repository_owner": "infraweave-io",
        "ref": "refs/heads/main",
        "job_workflow_ref": "infraweave-io/modules/.github/workflows/publish-module-s3bucket.yml@refs/heads/main",
        "environment": "publish-module-s3bucket"
    });
    let identity = IdentityProvider::GitHubOidc.extract(&claims).unwrap();

    let input = publish_rego_input(
        &IdentityProvider::GitHubOidc,
        &identity,
        &PublishRequest::publish("module", "s3bucket", Some("stable")),
    );

    assert_eq!(
        input.pointer("/identity/provider").and_then(Value::as_str),
        Some("github_oidc")
    );
    assert_eq!(
        input
            .pointer("/identity/workflow_ref")
            .and_then(Value::as_str),
        claims.get("job_workflow_ref").and_then(Value::as_str)
    );
    assert_eq!(
        input
            .pointer("/identity/workflow_name")
            .and_then(Value::as_str),
        Some("publish-module-s3bucket")
    );
    assert_eq!(
        input
            .pointer("/identity/environment")
            .and_then(Value::as_str),
        Some("publish-module-s3bucket")
    );
    assert_eq!(
        input
            .pointer("/identity/repository")
            .and_then(Value::as_str),
        Some("infraweave-io/modules")
    );
    assert_eq!(
        input
            .pointer("/request/resource_name")
            .and_then(Value::as_str),
        Some("s3bucket")
    );
}

#[test]
fn rego_input_names_the_action_and_promote_tracks() {
    let _guard = test_setup();
    let identity = IdentityProvider::Raw
        .extract(&json!({"iss": COGNITO_ISS, "sub": "user"}))
        .unwrap();
    let request = |r: &PublishRequest| publish_rego_input(&IdentityProvider::Raw, &identity, r);

    let publish = request(&PublishRequest::publish("module", "s3bucket", Some("dev")));
    assert_eq!(publish.pointer("/request/action"), Some(&json!("publish")));
    assert_eq!(publish.pointer("/request/track"), Some(&json!("dev")));
    assert_eq!(publish.pointer("/request/from_track"), None);

    let promote = request(&PublishRequest::promote("stack", "web", "dev", "stable"));
    assert_eq!(promote.pointer("/request/action"), Some(&json!("promote")));
    assert_eq!(
        promote.pointer("/request/resource_type"),
        Some(&json!("stack"))
    );
    assert_eq!(promote.pointer("/request/from_track"), Some(&json!("dev")));
    assert_eq!(promote.pointer("/request/track"), Some(&json!("stable")));

    let deprecate = request(&PublishRequest::deprecate("module", "s3bucket", "stable"));
    assert_eq!(
        deprecate.pointer("/request/action"),
        Some(&json!("deprecate"))
    );
    assert_eq!(deprecate.pointer("/request/track"), Some(&json!("stable")));
}

#[test]
fn rego_input_supports_raw_claims() {
    let _guard = test_setup();
    let claims = json!({
        "iss": GITLAB_ISS,
        "sub": "project_path:infraweave/tf-module-s3bucket:ref_type:branch:ref:main",
        "project_path": "infraweave/tf-module-s3bucket"
    });
    let identity = IdentityProvider::Raw.extract(&claims).unwrap();

    let input = publish_rego_input(
        &IdentityProvider::Raw,
        &identity,
        &PublishRequest::publish("module", "s3bucket", Some("stable")),
    );

    assert_eq!(
        input.pointer("/identity/provider").and_then(Value::as_str),
        Some("raw")
    );
    assert_eq!(
        input.pointer("/identity/issuer").and_then(Value::as_str),
        Some(GITLAB_ISS)
    );
    assert_eq!(
        input
            .pointer("/identity/claims/project_path")
            .and_then(Value::as_str),
        Some("infraweave/tf-module-s3bucket")
    );
}

#[test]
fn aws_iam_raw_configured_role_arn_can_publish() {
    let _guard = test_setup();
    use_aws_iam_raw_policy_with_admin_arns(&["arn:aws:iam::123456789012:role/AdminRole"]);
    let claims = json!({
        "iss": OTHER_ISS,
        "aws_iam_arn": "arn:aws:sts::123456789012:assumed-role/AdminRole/alice@example.com",
    });
    assert!(publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn aws_iam_raw_other_role_arn_cannot_publish() {
    let _guard = test_setup();
    use_aws_iam_raw_policy_with_admin_arns(&["arn:aws:iam::123456789012:role/AdminRole"]);
    let claims = json!({
        "iss": OTHER_ISS,
        "aws_iam_arn": "arn:aws:sts::123456789012:assumed-role/OtherRole/alice@example.com",
    });
    assert!(!publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn aws_iam_raw_configured_role_id_can_publish() {
    let _guard = test_setup();
    use_aws_iam_raw_policy_with_admin_ids(&["AROAEXAMPLE123456"]);
    let claims = json!({
        "iss": OTHER_ISS,
        "aws_iam_user_id": "AROAEXAMPLE123456:alice@example.com",
    });
    assert!(publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn aws_iam_raw_other_role_id_cannot_publish() {
    let _guard = test_setup();
    use_aws_iam_raw_policy_with_admin_ids(&["AROAEXAMPLE123456"]);
    let claims = json!({
        "iss": OTHER_ISS,
        "aws_iam_user_id": "AROADIFFERENT123:alice@example.com",
    });
    assert!(!publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn jwt_user_raw_configured_email_can_publish() {
    let _guard = test_setup();
    use_jwt_user_raw_policy_with("admin_jwt_emails", &["alice@example.com"]);
    let claims = json!({
        "iss": OTHER_ISS,
        "sub": "user-123",
        "email": "Alice@Example.com",
    });
    assert!(publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn jwt_user_raw_other_email_cannot_publish() {
    let _guard = test_setup();
    use_jwt_user_raw_policy_with("admin_jwt_emails", &["alice@example.com"]);
    let claims = json!({
        "iss": OTHER_ISS,
        "sub": "user-456",
        "email": "bob@example.com",
    });
    assert!(!publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn jwt_user_raw_identity_center_user_id_can_publish() {
    let _guard = test_setup();
    use_jwt_user_raw_policy_with("admin_jwt_emails", &["alice@example.com"]);
    let claims = json!({
        "iss": COGNITO_ISS,
        "sub": "user-123",
        "cognito:username": "IdentityCenter_alice@example.com",
        "identities": [{
            "providerName": "IdentityCenter",
            "userId": "Alice@Example.com",
        }],
    });
    assert!(publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn jwt_user_raw_cognito_username_can_publish() {
    let _guard = test_setup();
    use_jwt_user_raw_policy_with("admin_jwt_usernames", &["IdentityCenter_alice@example.com"]);
    let claims = json!({
        "iss": COGNITO_ISS,
        "sub": "user-123",
        "cognito:username": "IdentityCenter_alice@example.com",
    });
    assert!(publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn jwt_user_raw_access_token_username_can_publish() {
    let _guard = test_setup();
    use_jwt_user_raw_policy_with("admin_jwt_usernames", &["IdentityCenter_alice@example.com"]);
    let claims = json!({
        "iss": COGNITO_ISS,
        "sub": "user-123",
        "token_use": "access",
        "client_id": "human-client-id",
        "username": "IdentityCenter_alice@example.com",
        "scope": "openid iw/read iw/publish",
    });
    assert!(publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));

    let other = json!({
        "iss": COGNITO_ISS,
        "sub": "user-456",
        "token_use": "access",
        "username": "IdentityCenter_bob@example.com",
    });
    assert!(!publish_allowed(
        &other,
        "module",
        "s3bucket",
        Some("stable")
    ));

    // `username` only counts in access tokens.
    let id_token = json!({
        "iss": COGNITO_ISS,
        "sub": "user-789",
        "token_use": "id",
        "username": "IdentityCenter_alice@example.com",
    });
    assert!(!publish_allowed(
        &id_token,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn jwt_user_raw_subject_fallback_can_publish() {
    let _guard = test_setup();
    use_jwt_user_raw_policy_with("admin_jwt_subjects", &["user-123"]);
    let claims = json!({
        "iss": OTHER_ISS,
        "sub": "user-123",
    });
    assert!(publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

#[test]
fn jwt_user_raw_other_subject_fallback_cannot_publish() {
    let _guard = test_setup();
    use_jwt_user_raw_policy_with("admin_jwt_subjects", &["user-123"]);
    let claims = json!({
        "iss": OTHER_ISS,
        "sub": "user-456",
    });
    assert!(!publish_allowed(
        &claims,
        "module",
        "s3bucket",
        Some("stable")
    ));
}

fn m2m_claims(reference: &str, grants: Value) -> Value {
    json!({
        "iss": COGNITO_ISS,
        "sub": M2M_BRIDGE_CLIENT_ID,
        "client_id": M2M_BRIDGE_CLIENT_ID,
        "token_use": "access",
        "scope": "iw/publish iw/read",
        "infraweave:principal": "github:example-org/tf-module-aa",
        "infraweave:grants": grants,
        "infraweave:ref": reference,
        "infraweave:workflow_ref": "example-org/infraweave-workflows/.github/workflows/publish.yml@refs/heads/main",
        "custom:allowed_projects": "111111111111",
    })
}

fn module_aa_grants() -> Value {
    json!({ "module": ["module_aa"], "stack": ["stack_aa"] })
}

#[test]
fn m2m_bridge_raw_main_ref_can_publish_granted_module_to_release_track() {
    let _guard = test_setup();
    install_policy(M2M_BRIDGE_RAW_REGO.to_string());
    let claims = m2m_claims("refs/heads/main", module_aa_grants());

    assert!(publish_allowed(
        &claims,
        "module",
        "module_aa",
        Some("stable")
    ));
    assert!(publish_allowed(&claims, "stack", "stack_aa", Some("rc")));
    // Same track split as github_oidc.rego: the trusted ref gets release
    // tracks, everything else gets `dev`.
    assert!(!publish_allowed(
        &claims,
        "module",
        "module_aa",
        Some("dev")
    ));
}

#[test]
fn m2m_bridge_raw_denies_resources_not_in_grants() {
    let _guard = test_setup();
    install_policy(M2M_BRIDGE_RAW_REGO.to_string());
    let claims = m2m_claims("refs/heads/main", module_aa_grants());

    assert!(!publish_allowed(
        &claims,
        "module",
        "module_bb",
        Some("dev")
    ));
    // A stack grant does not cover a module of the same name.
    assert!(!publish_allowed(&claims, "module", "stack_aa", Some("dev")));
    assert!(!publish_allowed(&claims, "provider", "module_aa", None));
}

#[test]
fn m2m_bridge_raw_non_main_ref_is_limited_to_dev() {
    let _guard = test_setup();
    install_policy(M2M_BRIDGE_RAW_REGO.to_string());
    let claims = m2m_claims("refs/heads/feature", module_aa_grants());

    assert!(publish_allowed(&claims, "module", "module_aa", Some("dev")));
    assert!(!publish_allowed(
        &claims,
        "module",
        "module_aa",
        Some("stable")
    ));
    assert!(!publish_allowed(&claims, "module", "module_aa", None));
}

#[test]
fn m2m_bridge_raw_exempts_provider_and_policy_from_track_gating() {
    let _guard = test_setup();
    install_policy(M2M_BRIDGE_RAW_REGO.to_string());
    let claims = m2m_claims(
        "refs/heads/feature",
        json!({ "provider": ["aws"], "policy": ["guardrail"] }),
    );

    assert!(publish_allowed(&claims, "provider", "aws", None));
    assert!(publish_allowed(&claims, "policy", "guardrail", None));
    assert!(!publish_allowed(&claims, "policy", "baseline", None));
}

#[test]
fn m2m_bridge_raw_accepts_json_encoded_grants() {
    let _guard = test_setup();
    install_policy(M2M_BRIDGE_RAW_REGO.to_string());
    let claims = m2m_claims(
        "refs/heads/main",
        json!(serde_json::to_string(&module_aa_grants()).unwrap()),
    );

    assert!(publish_allowed(
        &claims,
        "module",
        "module_aa",
        Some("stable")
    ));
    assert!(!publish_allowed(
        &claims,
        "module",
        "module_bb",
        Some("stable")
    ));
}

#[test]
fn m2m_bridge_raw_pins_issuer_client_and_token_use() {
    let _guard = test_setup();
    install_policy(M2M_BRIDGE_RAW_REGO.to_string());

    let mut other_issuer = m2m_claims("refs/heads/main", module_aa_grants());
    other_issuer["iss"] = json!("https://cognito-idp.us-west-2.amazonaws.com/us-west-2_other");
    assert!(!publish_allowed(
        &other_issuer,
        "module",
        "module_aa",
        Some("dev")
    ));

    let mut other_client = m2m_claims("refs/heads/main", module_aa_grants());
    other_client["client_id"] = json!("someotherclient");
    assert!(!publish_allowed(
        &other_client,
        "module",
        "module_aa",
        Some("dev")
    ));

    let mut id_token = m2m_claims("refs/heads/main", module_aa_grants());
    id_token["token_use"] = json!("id");
    assert!(!publish_allowed(
        &id_token,
        "module",
        "module_aa",
        Some("dev")
    ));

    let mut no_grants = m2m_claims("refs/heads/main", module_aa_grants());
    no_grants
        .as_object_mut()
        .unwrap()
        .remove("infraweave:grants");
    assert!(!publish_allowed(
        &no_grants,
        "module",
        "module_aa",
        Some("dev")
    ));
}
