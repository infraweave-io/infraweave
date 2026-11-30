mod support;

use infraweave_chat::llm::LlmResponse;
use serde_json::{json, Value};
use support::fixtures::{policy, provider, PROJECT_ID};
use support::scenario::Scenario;
use support::script::{result_sent_on_call, text_response, tool_call};

const POLICIES: &str = "/api/v1/policies/prod";
const POLICY: &str = "/api/v1/policy/prod/require-encryption/1.2.0";
const PROVIDERS: &str = "/api/v1/providers";

fn scenario(message: &str) -> Scenario {
    Scenario::new(message).with_session_defaults(PROJECT_ID, "us-west-2", "prod", "stable")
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
async fn list_policies_names_each_policy_with_its_version_and_description() {
    let result = scenario("what policies apply in prod?")
        .with_api_route(
            POLICIES,
            json!([
                encryption(json!({})),
                policy("allowed-regions", "2.0.1", "", json!({})),
            ]),
        )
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
    ] {
        assert!(
            content.contains(expected),
            "missing `{expected}` in {content}"
        );
    }
}

#[tokio::test]
async fn list_policies_reports_none_without_erroring() {
    let result = scenario("what policies apply in prod?")
        .with_api_route(POLICIES, json!([]))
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
    assert!(content.contains("prod"));
}

#[tokio::test]
async fn list_policies_caps_the_list_and_says_how_many_were_left_out() {
    let many: Vec<Value> = (0..60)
        .map(|i| policy(&format!("policy-{i:02}"), "1.0.0", "", json!({})))
        .collect();
    let result = scenario("what policies apply in prod?")
        .with_api_route(POLICIES, Value::Array(many))
        .with_script(script("list_policies", json!({})))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert_eq!(content.matches("- **policy-").count(), 50, "{content}");
    assert!(
        content.contains("60"),
        "the total should be reported: {content}"
    );
}

#[tokio::test]
async fn namespaced_environment_ids_are_encoded_into_the_single_policy_path_segment() {
    // The policy routes take `{environment}` as one segment, so `aws/prod`
    // would not route unless its slash is percent-encoded.
    let list = "/api/v1/policies/aws%2Fprod";
    let one = "/api/v1/policy/aws%2Fprod/require-encryption/1.2.0";
    let result = scenario("what policies apply in aws/prod?")
        .with_api_route(list, json!([encryption(json!({}))]))
        .with_api_route(one, encryption(json!({})))
        .with_script(vec![
            tool_call(
                "call-1",
                "list_policies",
                json!({ "environment_id": "aws/prod" }),
            ),
            tool_call(
                "call-2",
                "describe_policy",
                json!({
                    "environment_id": "aws/prod",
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
    assert!(result.requested_paths.contains(&list.to_string()));
    assert!(result.requested_paths.contains(&one.to_string()));
}

#[tokio::test]
async fn list_policies_asks_for_an_environment_when_there_is_no_default() {
    let result = Scenario::new("what policies apply?")
        .with_script(script("list_policies", json!({})))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(is_error);
    assert!(content.contains("missing required argument"), "{content}");
    assert!(content.contains("environment"), "{content}");
    assert!(result.requested_paths.is_empty());
}

#[tokio::test]
async fn describe_policy_includes_the_description_reference_and_rule_data() {
    let result = scenario("what does require-encryption do?")
        .with_api_route(POLICY, encryption(json!({ "min_key_bits": 256 })))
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
}

#[tokio::test]
async fn describe_policy_truncates_very_large_rule_data() {
    let big = json!({ "blob": "x".repeat(10_000), "tail": "TAIL-MARKER" });
    let result = scenario("what does require-encryption do?")
        .with_api_route(POLICY, encryption(big))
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
        content.contains("60"),
        "the total should be reported: {content}"
    );
}
