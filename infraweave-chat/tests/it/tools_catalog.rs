use crate::support::fixtures::{policy, policy_named, provider, PROJECT_ID};
use crate::support::scenario::Scenario;
use crate::support::script::{result_sent_on_call, text_response, tool_call};
use infraweave_chat::llm::LlmResponse;
use serde_json::{json, Value};

const DEFAULT_POLICIES: &str = "/api/v1/policies/default";
const STABLE_POLICIES: &str = "/api/v1/policies/stable";
const DEFAULT_POLICY: &str = "/api/v1/policy/default/require-encryption/1.2.0";
const STABLE_POLICY: &str = "/api/v1/policy/stable/require-encryption/1.2.0";
const PROVIDERS: &str = "/api/v1/providers";

/// A session whose deployment environment is namespaced, like real ones. Policy
/// tools must not take their scope from it.
fn scenario(message: &str) -> Scenario {
    Scenario::new(message).with_session_defaults(PROJECT_ID, "us-west-2", "cli/prod", "stable")
}

fn script(tool: &str, input: Value) -> Vec<LlmResponse> {
    vec![tool_call("call-1", tool, input), text_response("Done.")]
}

fn encryption(data: Value) -> Value {
    policy(
        "require-encryption",
        "1.2.0",
        "All buckets must be encrypted",
        data,
    )
}

#[tokio::test]
async fn list_policies_reads_the_policy_environments_not_the_session_deployment_environment() {
    // Policies are scoped by a policy environment (`default`, `stable`), never by
    // a deployment environment like `cli/prod`. Asking for the latter matches
    // nothing and reads as "no policies".
    let result = scenario("what policies apply?")
        .with_api_route(
            DEFAULT_POLICIES,
            json!([
                encryption(json!({})),
                policy("allowed-regions", "2.0.1", "", json!({}))
            ]),
        )
        .with_api_route(STABLE_POLICIES, json!([]))
        .with_script(script("list_policies", json!({})))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error);
    for expected in [
        "require-encryption",
        "1.2.0",
        "must be encrypted",
        "allowed-regions",
        "2.0.1",
        "default",
    ] {
        assert!(
            content.contains(expected),
            "missing `{expected}` in {content}"
        );
    }
    assert_eq!(
        result.requested_paths,
        vec![DEFAULT_POLICIES.to_string(), STABLE_POLICIES.to_string()]
    );
}

#[tokio::test]
async fn list_policies_labels_each_policy_environment_that_has_policies() {
    let result = scenario("what policies apply?")
        .with_api_route(DEFAULT_POLICIES, json!([encryption(json!({}))]))
        .with_api_route(
            STABLE_POLICIES,
            json!([policy("allowed-regions", "2.0.1", "", json!({}))]),
        )
        .with_script(script("list_policies", json!({})))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    let default_at = content.find("`default`").expect("default section");
    let stable_at = content.find("`stable`").expect("stable section");
    let encryption_at = content.find("require-encryption").unwrap();
    let regions_at = content.find("allowed-regions").unwrap();
    assert!(
        default_at < encryption_at && encryption_at < stable_at && stable_at < regions_at,
        "each policy must sit under its own environment: {content}"
    );
}

#[tokio::test]
async fn list_policies_with_a_policy_environment_fetches_only_that_one() {
    // DEFAULT_POLICIES is not registered: the strict stub would panic if requested.
    let result = scenario("what policies does stable have?")
        .with_api_route(STABLE_POLICIES, json!([encryption(json!({}))]))
        .with_script(script(
            "list_policies",
            json!({ "policy_environment": "stable" }),
        ))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    assert_eq!(result.requested_paths, vec![STABLE_POLICIES.to_string()]);
}

#[tokio::test]
async fn list_policies_reports_none_without_erroring_and_names_where_it_looked() {
    let result = scenario("what policies apply?")
        .with_api_route(DEFAULT_POLICIES, json!([]))
        .with_api_route(STABLE_POLICIES, json!([]))
        .with_script(script("list_policies", json!({})))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(content.contains("No policies"));
    assert!(
        content.contains("default") && content.contains("stable"),
        "{content}"
    );
}

#[tokio::test]
async fn list_policies_caps_the_list_and_says_how_many_were_left_out() {
    let many: Vec<Value> = (0..60)
        .map(|i| policy(&format!("policy-{i:02}"), "1.0.0", "", json!({})))
        .collect();
    let result = scenario("what policies apply?")
        .with_api_route(DEFAULT_POLICIES, Value::Array(many))
        .with_api_route(STABLE_POLICIES, json!([]))
        .with_script(script("list_policies", json!({})))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert_eq!(content.matches("- `policy-").count(), 50, "{content}");
    assert!(
        content.contains("of 60"),
        "the total should be reported: {content}"
    );
}

#[tokio::test]
async fn list_policies_shows_the_id_that_describe_policy_needs_when_it_differs_from_the_name() {
    // The policy routes key on `metadata.name`, not on `spec.policyName`.
    let result = scenario("what policies apply?")
        .with_api_route(
            DEFAULT_POLICIES,
            json!([policy_named(
                "require-encryption",
                "Require Encryption",
                "1.2.0",
                "All buckets must be encrypted",
                json!({})
            )]),
        )
        .with_api_route(STABLE_POLICIES, json!([]))
        .with_script(script("list_policies", json!({})))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(
        content.contains("`require-encryption`"),
        "the id: {content}"
    );
    assert!(
        content.contains("Require Encryption"),
        "the name: {content}"
    );
}

#[tokio::test]
async fn policy_environments_are_encoded_into_the_single_path_segment() {
    // The policy routes take `{environment}` as one segment, so a slash in it
    // would not route unless percent-encoded.
    let list = "/api/v1/policies/team%2Fa";
    let one = "/api/v1/policy/team%2Fa/require-encryption/1.2.0";
    let result = scenario("what policies apply in team/a?")
        .with_api_route(list, json!([encryption(json!({}))]))
        .with_api_route(one, encryption(json!({})))
        .with_script(vec![
            tool_call(
                "call-1",
                "list_policies",
                json!({ "policy_environment": "team/a" }),
            ),
            tool_call(
                "call-2",
                "describe_policy",
                json!({
                    "policy_environment": "team/a",
                    "policy_name": "require-encryption",
                    "version": "1.2.0"
                }),
            ),
            text_response("Done."),
        ])
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    assert_eq!(
        result.requested_paths,
        vec![list.to_string(), one.to_string()]
    );
}

#[tokio::test]
async fn describe_policy_looks_a_policy_up_by_id_and_finds_it_in_either_environment() {
    // Published under `stable` only: the `default` lookup 404s, which is the
    // expected miss, so this scenario opts in to unmatched requests.
    let result = scenario("what does require-encryption do?")
        .with_api_route(STABLE_POLICY, encryption(json!({ "min_key_bits": 256 })))
        .allow_unmatched_requests()
        .with_script(script(
            "describe_policy",
            json!({ "policy_name": "require-encryption", "version": "1.2.0" }),
        ))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error);
    assert!(content.contains("must be encrypted"), "{content}");
    assert!(content.contains("example.invalid"), "{content}");
    assert!(content.contains("min_key_bits"), "{content}");
    assert!(
        content.contains("stable"),
        "say where it was found: {content}"
    );
    assert_eq!(
        result.requested_paths,
        vec![DEFAULT_POLICY.to_string(), STABLE_POLICY.to_string()]
    );
}

#[tokio::test]
async fn describe_policy_with_a_policy_environment_makes_one_lookup() {
    let result = scenario("what does require-encryption do in default?")
        .with_api_route(DEFAULT_POLICY, encryption(json!({})))
        .with_script(script(
            "describe_policy",
            json!({
                "policy_environment": "default",
                "policy_name": "require-encryption",
                "version": "1.2.0"
            }),
        ))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    assert_eq!(result.requested_paths, vec![DEFAULT_POLICY.to_string()]);
}

#[tokio::test]
async fn describe_policy_truncates_very_large_rule_data() {
    let big = json!({ "blob": "x".repeat(10_000), "tail": "TAIL-MARKER" });
    let result = scenario("what does require-encryption do?")
        .with_api_route(DEFAULT_POLICY, encryption(big))
        .with_script(script(
            "describe_policy",
            json!({
                "policy_environment": "default",
                "policy_name": "require-encryption",
                "version": "1.2.0"
            }),
        ))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(
        content.contains("truncated"),
        "{}",
        &content[..200.min(content.len())]
    );
    assert!(!content.contains("TAIL-MARKER"));
    assert!(content.len() < 8_000, "{} bytes", content.len());
}

#[tokio::test]
async fn describe_policy_reports_a_missing_policy_without_erroring() {
    let result = scenario("what does ghost-policy do?")
        .allow_unmatched_requests()
        .with_script(script(
            "describe_policy",
            json!({ "policy_name": "ghost-policy", "version": "9.9.9" }),
        ))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(content.contains("ghost-policy"));
    assert!(content.contains("No policy"));
}

#[tokio::test]
async fn describe_policy_requires_a_name_and_a_version() {
    let result = scenario("describe the policy")
        .with_script(vec![
            tool_call("call-1", "describe_policy", json!({ "version": "1.2.0" })),
            tool_call(
                "call-2",
                "describe_policy",
                json!({ "policy_name": "require-encryption" }),
            ),
            text_response("Which one?"),
        ])
        .run()
        .await;

    let (name_error, name_is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(
        name_is_error && name_error.contains("policy_name"),
        "{name_error}"
    );
    let (version_error, version_is_error) = result_sent_on_call(&result.calls, 2, "call-2");
    assert!(
        version_is_error && version_error.contains("version"),
        "{version_error}"
    );
    assert!(result.requested_paths.is_empty());
}

#[tokio::test]
async fn list_providers_reports_each_provider_with_its_version() {
    let result = Scenario::new("what providers are available?")
        .with_api_route(
            PROVIDERS,
            json!([
                provider("aws", "5.60.0", "AWS provider"),
                provider("kubernetes", "2.31.0", ""),
            ]),
        )
        .with_script(script("list_providers", json!({})))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error);
    for expected in ["aws", "5.60.0", "AWS provider", "kubernetes", "2.31.0"] {
        assert!(
            content.contains(expected),
            "missing `{expected}` in {content}"
        );
    }
    // Providers are global: no project or region lookup is involved.
    assert_eq!(result.requested_paths, vec![PROVIDERS.to_string()]);
}

#[tokio::test]
async fn list_providers_reports_none_without_erroring() {
    let result = Scenario::new("what providers are available?")
        .with_api_route(PROVIDERS, json!([]))
        .with_script(script("list_providers", json!({})))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(content.contains("No providers"));
}

#[tokio::test]
async fn list_providers_caps_the_list_and_says_how_many_were_left_out() {
    let many: Vec<Value> = (0..60)
        .map(|i| provider(&format!("prov-{i:02}"), "1.0.0", ""))
        .collect();
    let result = Scenario::new("what providers are available?")
        .with_api_route(PROVIDERS, Value::Array(many))
        .with_script(script("list_providers", json!({})))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert_eq!(content.matches("- **prov-").count(), 50, "{content}");
    assert!(
        content.contains("of 60"),
        "the total should be reported: {content}"
    );
}
