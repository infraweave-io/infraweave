//! Catalog listings that span pages and deprecated items, and the cross-project
//! fleet tools (`find_deployments`, `find_module_usage`).

use crate::support::fixtures::{fleet_row, module_resp, PROJECTS, PROJECT_ID};
use crate::support::scenario::Scenario;
use crate::support::script::{result_sent_on_call, text_response, tool_call};
use serde_json::{json, Value};

const OTHER_PROJECT: &str = "222222222222";
const FLEET_USW2: &str = "/api/v1/fleet/deployments/us-west-2";
const FLEET_EUC1: &str = "/api/v1/fleet/deployments/eu-central-1";

fn two_projects() -> Value {
    json!([
        { "project_id": PROJECT_ID, "name": "platform", "description": "", "regions": ["us-west-2"], "repositories": [] },
        { "project_id": OTHER_PROJECT, "name": "team-b", "description": "", "regions": ["us-west-2", "eu-central-1"], "repositories": [] },
    ])
}

fn scenario(message: &str) -> Scenario {
    Scenario::new(message)
        .with_session_defaults(PROJECT_ID, "us-west-2", "prod", "stable")
        .with_api_route(PROJECTS, two_projects())
}

fn call(tool: &str, input: Value) -> Vec<infraweave_chat::llm::LlmResponse> {
    vec![tool_call("call-1", tool, input), text_response("Done.")]
}

#[tokio::test]
async fn list_stacks_reads_every_page() {
    let result = scenario("which stacks exist?")
        .with_api_route(
            "/api/v1/stacks",
            json!([module_resp("appstack", "2.8.7", false, Some(&[]))]),
        )
        .with_next_token("/api/v1/stacks", "t1")
        .with_api_route(
            "/api/v1/stacks?next_token=t1",
            json!([module_resp("webstack", "0.0.34", false, Some(&[]))]),
        )
        .with_script(call("list_stacks", json!({})))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    assert!(content.contains("appstack"), "{content}");
    assert!(
        content.contains("webstack"),
        "second page dropped: {content}"
    );
}

#[tokio::test]
async fn list_modules_can_include_deprecated_and_marks_them() {
    let result = scenario("list modules including archived ones")
        .with_api_route(
            "/api/v1/modules?include_deprecated=true",
            json!([module_resp("legacybucket", "0.10.0", true, None)]),
        )
        .with_script(call("list_modules", json!({ "include_deprecated": true })))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    assert!(content.contains("`legacybucket`"), "{content}");
    assert!(content.contains("deprecated"), "{content}");
}

#[tokio::test]
async fn describe_module_says_to_include_deprecated_when_no_version_is_left() {
    let result = scenario("describe legacybucket")
        .with_api_route("/api/v1/modules/versions/stable/legacybucket", json!([]))
        .with_script(call("describe_module", json!({ "module": "legacybucket" })))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(is_error);
    assert!(content.contains("include_deprecated"), "{content}");
}

#[tokio::test]
async fn describe_module_with_include_deprecated_picks_the_deprecated_latest() {
    let result = scenario("describe the archived legacybucket module")
        .with_api_route(
            "/api/v1/modules/versions/stable/legacybucket?include_deprecated=true",
            json!([
                module_resp("legacybucket", "0.9.2", true, None),
                module_resp("legacybucket", "0.10.0", true, None),
            ]),
        )
        .with_script(call(
            "describe_module",
            json!({ "module": "legacybucket", "include_deprecated": true }),
        ))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    assert!(content.contains("v0.10.0"), "{content}");
    assert!(content.contains("Deprecated"), "{content}");
}

#[tokio::test]
async fn find_deployments_searches_every_configured_region() {
    let result = scenario("which project is deployment legacybucket-a in?")
        .with_api_route(
            FLEET_USW2,
            json!([fleet_row(
                PROJECT_ID,
                "us-west-2",
                "other",
                "s3bucket",
                "module",
                "1.0.0",
                "successful"
            )]),
        )
        .with_api_route(
            FLEET_EUC1,
            json!([fleet_row(
                OTHER_PROJECT,
                "eu-central-1",
                "legacybucket-a",
                "legacybucket",
                "module",
                "0.9.2",
                "successful"
            )]),
        )
        .with_script(call(
            "find_deployments",
            json!({ "deployment_id": "legacybucket-a" }),
        ))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    assert!(content.contains("Found 1 deployment"), "{content}");
    assert!(content.contains(OTHER_PROJECT), "{content}");
    assert!(content.contains("eu-central-1"), "{content}");
    assert!(!content.contains("`other`"), "{content}");
    assert!(result.requested_paths.contains(&FLEET_USW2.to_string()));
    assert!(result.requested_paths.contains(&FLEET_EUC1.to_string()));
}

#[tokio::test]
async fn find_deployments_by_module_uses_the_module_route_and_follows_pages() {
    const MODULE_PAGE_1: &str = "/api/v1/deployments/module/us-west-2/legacybucket";
    const MODULE_PAGE_2: &str = "/api/v1/deployments/module/us-west-2/legacybucket?next_token=t1";
    let result = scenario("where is legacybucket deployed in us-west-2?")
        // An empty page with a token: the server filters after reading.
        .with_api_route(MODULE_PAGE_1, json!([]))
        .with_next_token(MODULE_PAGE_1, "t1")
        .with_api_route(
            MODULE_PAGE_2,
            json!([fleet_row(
                OTHER_PROJECT,
                "us-west-2",
                "legacybucket-b",
                "legacybucket",
                "module",
                "0.9.2",
                "failed_plan"
            )]),
        )
        .with_script(call(
            "find_deployments",
            json!({ "module": "legacybucket", "region": "us-west-2" }),
        ))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    assert!(content.contains("legacybucket-b"), "{content}");
}

#[tokio::test]
async fn find_deployments_rejects_a_region_alias() {
    let result = scenario("legacybucket in us?")
        .with_script(call("find_deployments", json!({ "region": "us" })))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(is_error);
    assert!(content.contains("us-west-2"), "{content}");
}

#[tokio::test]
async fn find_module_usage_counts_direct_and_stack_uses_below_a_version() {
    let result = scenario("who still runs vpc below 7.0.0?")
        .with_api_route(
            FLEET_USW2,
            json!([
                fleet_row(
                    PROJECT_ID,
                    "us-west-2",
                    "direct-old",
                    "vpc",
                    "module",
                    "4.2.0-alpha",
                    "successful"
                ),
                fleet_row(
                    PROJECT_ID,
                    "us-west-2",
                    "direct-new",
                    "vpc",
                    "module",
                    "7.10.2",
                    "successful"
                ),
                fleet_row(
                    OTHER_PROJECT,
                    "us-west-2",
                    "web-dev",
                    "webstack",
                    "stack",
                    "0.0.34",
                    "successful"
                ),
                fleet_row(
                    OTHER_PROJECT,
                    "us-west-2",
                    "web-test",
                    "webstack",
                    "stack",
                    "0.0.34",
                    "successful"
                ),
                fleet_row(
                    OTHER_PROJECT,
                    "us-west-2",
                    "obs",
                    "datastack",
                    "stack",
                    "3.2.2",
                    "successful"
                ),
                fleet_row(
                    OTHER_PROJECT,
                    "us-west-2",
                    "bucket",
                    "s3bucket",
                    "module",
                    "1.0.0",
                    "successful"
                ),
            ]),
        )
        .with_api_route(
            "/api/v1/stack/stable/webstack/0.0.34",
            module_resp(
                "webstack",
                "0.0.34",
                false,
                Some(&[("s3bucket", "1.0.0"), ("vpc", "5.0.0")]),
            ),
        )
        .with_api_route(
            "/api/v1/stack/stable/datastack/3.2.2",
            module_resp("datastack", "3.2.2", false, Some(&[("vpc", "7.8.0")])),
        )
        .with_script(call(
            "find_module_usage",
            json!({ "module": "vpc", "below_version": "7.0.0", "region": "us-west-2" }),
        ))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    for expected in [
        "direct-old",
        "web-dev",
        "web-test",
        "via stack `webstack` v0.0.34",
        "v5.0.0: 0 direct, 2 via a stack",
        "v4.2.0-alpha: 1 direct, 0 via a stack",
    ] {
        assert!(
            content.contains(expected),
            "missing `{expected}` in {content}"
        );
    }
    for unexpected in ["direct-new", "`obs`", "bucket"] {
        assert!(
            !content.contains(unexpected),
            "unexpected `{unexpected}` in {content}"
        );
    }
    // Each distinct stack version is fetched once, however many deployments share it.
    let webstack_fetches = result
        .requested_paths
        .iter()
        .filter(|p| p.as_str() == "/api/v1/stack/stable/webstack/0.0.34")
        .count();
    assert_eq!(webstack_fetches, 1);
}

#[tokio::test]
async fn find_module_usage_says_which_stack_versions_it_could_not_read() {
    let result = scenario("who uses vpc?")
        .allow_unmatched_requests()
        .with_api_route(
            FLEET_USW2,
            json!([fleet_row(
                OTHER_PROJECT,
                "us-west-2",
                "app",
                "appstack",
                "stack",
                "1.37.6-alpha",
                "successful"
            )]),
        )
        .with_script(call(
            "find_module_usage",
            json!({ "module": "vpc", "region": "us-west-2" }),
        ))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    assert!(content.contains("Could not read"), "{content}");
    assert!(content.contains("`appstack` v1.37.6-alpha"), "{content}");
}

#[tokio::test]
async fn find_module_usage_rejects_a_bound_that_is_not_semver() {
    let result = scenario("vpc older than seven")
        .with_script(call(
            "find_module_usage",
            json!({ "module": "vpc", "below_version": "seven" }),
        ))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(is_error);
    assert!(content.contains("not a semver"), "{content}");
}

fn dev_build(version: &str, timestamp: &str, vpc: &str) -> Value {
    let mut s = module_resp("webstack", version, false, Some(&[("vpc", vpc)]));
    s["track"] = json!("dev");
    s["timestamp"] = json!(timestamp);
    s
}

#[tokio::test]
async fn describe_stack_without_a_version_takes_the_newest_dev_build_and_says_so() {
    let result = scenario("what's in the latest webstack dev build?")
        .with_api_route(
            "/api/v1/stacks/versions/dev/webstack",
            // Ordering by commit hash would pick `ffff`, the oldest.
            json!([
                dev_build("0.0.0-dev+ffff", "2026-08-31T10:00:00Z", "7.0.0-alpha"),
                dev_build("0.0.0-dev+0000", "2026-12-08T10:00:00Z", "5.0.0-alpha"),
                dev_build("0.0.0-dev+aaaa", "2026-10-12T10:00:00Z", "5.0.0-alpha"),
            ]),
        )
        .with_script(call(
            "describe_stack",
            json!({ "stack": "webstack", "track": "dev" }),
        ))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    assert!(content.contains("v0.0.0-dev+0000"), "{content}");
    assert!(content.contains("`vpc` v5.0.0-alpha"), "{content}");
    assert!(content.contains("of 3 builds"), "{content}");
    assert!(content.contains("Pass `version`"), "{content}");
}

#[tokio::test]
async fn describe_stack_with_a_version_has_no_build_note() {
    let result = scenario("describe webstack 0.0.0-dev+ffff")
        .with_api_route(
            "/api/v1/stack/dev/webstack/0.0.0-dev+ffff",
            dev_build("0.0.0-dev+ffff", "2026-08-31T10:00:00Z", "7.0.0-alpha"),
        )
        .with_script(call(
            "describe_stack",
            json!({ "stack": "webstack", "track": "dev", "version": "0.0.0-dev+ffff" }),
        ))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    assert!(content.contains("`vpc` v7.0.0-alpha"), "{content}");
    assert!(!content.contains("Pass `version`"), "{content}");
}

#[tokio::test]
async fn find_deployments_shows_drift_stored_as_a_number() {
    let mut drifted = fleet_row(
        PROJECT_ID,
        "us-west-2",
        "drifty",
        "s3bucket",
        "module",
        "1.0.0",
        "successful",
    );
    drifted["has_drifted"] = json!(1);
    let result = scenario("anything drifting in us-west-2?")
        .with_api_route(FLEET_USW2, json!([drifted]))
        .with_script(call("find_deployments", json!({ "region": "us-west-2" })))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    assert!(content.contains("drift detected"), "{content}");
}

#[tokio::test]
async fn find_deployments_reads_every_page_of_projects_for_regions() {
    const PROJECTS_PAGE_2: &str = "/api/v1/projects?next_token=p1";
    let result = Scenario::new("search everywhere")
        .with_session_defaults(PROJECT_ID, "us-west-2", "prod", "stable")
        // The first page is empty after the token filter; the region is on page two.
        .with_api_route(PROJECTS, json!([]))
        .with_next_token(PROJECTS, "p1")
        .with_api_route(
            PROJECTS_PAGE_2,
            json!([{ "project_id": OTHER_PROJECT, "name": "team-b", "description": "", "regions": ["eu-central-1"], "repositories": [] }]),
        )
        .with_api_route(
            FLEET_EUC1,
            json!([fleet_row(OTHER_PROJECT, "eu-central-1", "found", "s3bucket", "module", "1.0.0", "successful")]),
        )
        .with_script(call("find_deployments", json!({})))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    assert!(content.contains("`found`"), "{content}");
}

#[tokio::test]
async fn find_module_usage_counts_a_module_pinned_twice_by_a_stack_once() {
    let result = scenario("who uses vpc?")
        .with_api_route(
            FLEET_USW2,
            json!([fleet_row(
                OTHER_PROJECT,
                "us-west-2",
                "web-dev",
                "webstack",
                "stack",
                "0.0.34",
                "successful"
            )]),
        )
        .with_api_route(
            "/api/v1/stack/stable/webstack/0.0.34",
            module_resp(
                "webstack",
                "0.0.34",
                false,
                Some(&[("vpc", "5.0.0"), ("vpc", "5.0.0"), ("vpc", "6.0.0")]),
            ),
        )
        .with_script(call(
            "find_module_usage",
            json!({ "module": "vpc", "region": "us-west-2" }),
        ))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    // Distinct versions stay distinct; the repeated 5.0.0 claim is one use.
    assert!(content.contains("2 deployment(s)"), "{content}");
    assert!(
        content.contains("v5.0.0: 0 direct, 1 via a stack"),
        "{content}"
    );
    assert!(
        content.contains("v6.0.0: 0 direct, 1 via a stack"),
        "{content}"
    );
}

#[tokio::test]
async fn describe_stack_says_when_the_version_list_was_cut_off() {
    const BASE: &str = "/api/v1/stacks/versions/dev/webstack";
    let mut scenario = scenario("latest webstack dev build?");
    // Twenty pages that each promise more: the tool stops at its cap.
    for page in 0..20 {
        let path: &'static str = if page == 0 {
            BASE
        } else {
            Box::leak(format!("{BASE}?next_token=t{page}").into_boxed_str())
        };
        let token: &'static str = Box::leak(format!("t{}", page + 1).into_boxed_str());
        let version = format!("0.0.0-dev+{page:04}");
        scenario = scenario
            .with_api_route(
                path,
                json!([dev_build(&version, "2026-08-31T10:00:00Z", "5.0.0")]),
            )
            .with_next_token(path, token);
    }
    let result = scenario
        .with_script(call(
            "describe_stack",
            json!({ "stack": "webstack", "track": "dev" }),
        ))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error, "{content}");
    assert!(content.contains("stopped after 20 pages"), "{content}");
    assert!(content.contains("Pass `version`"), "{content}");
}
