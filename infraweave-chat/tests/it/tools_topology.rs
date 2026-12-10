use crate::support::fixtures::{
    dependency, deployment, one_project, resource_graph, PROJECTS, PROJECT_ID,
};
use crate::support::scenario::Scenario;
use crate::support::script::{result_sent_on_call, text_response, tool_call};
use serde_json::{json, Value};

const DELETED: &str = "/api/v1/deployments/history/123456789012/us-west-2?type=deleted&limit=100";
const PLANS: &str = "/api/v1/deployments/history/123456789012/us-west-2?type=plans&limit=100";
const DELETED_PAGE_2: &str =
    "/api/v1/deployments/history/123456789012/us-west-2?type=deleted&limit=100&next_token=t1";
const DELETED_PAGE_3: &str =
    "/api/v1/deployments/history/123456789012/us-west-2?type=deleted&limit=100&next_token=t2";
const DELETED_PAGE_4: &str =
    "/api/v1/deployments/history/123456789012/us-west-2?type=deleted&limit=100&next_token=t3";
const DELETED_PAGE_5: &str =
    "/api/v1/deployments/history/123456789012/us-west-2?type=deleted&limit=100&next_token=t4";
const DEPLOYMENT: &str = "/api/v1/deployment/123456789012/us-west-2/prod/payments-api";
const GRAPH: &str =
    "/api/v1/deployment_graph/123456789012/us-west-2/prod/payments-api?job_id=job-77&type=STATE";

fn scenario(message: &str) -> Scenario {
    Scenario::new(message)
        .with_session_defaults(PROJECT_ID, "us-west-2", "prod", "stable")
        .with_api_route(PROJECTS, one_project(&["us-west-2"]))
}

fn record(deployment_id: &str, version: &str, status: &str, epoch: u64) -> Value {
    let mut d = deployment("job-x", version, status);
    d["deployment_id"] = json!(deployment_id);
    d["epoch"] = json!(epoch);
    d
}

/// A deployment with one upstream dependency, as `debug_deployment` would see it.
fn payments_with_upstream(job_id: &str) -> Value {
    let mut d = deployment(job_id, "2.3.1", "successful");
    d["dependencies"] = json!([dependency("vpc/main", "aws/prod")]);
    d
}

fn history(input: Value) -> Vec<infraweave_chat::llm::LlmResponse> {
    vec![
        tool_call("call-1", "get_deployment_history", input),
        text_response("Done."),
    ]
}

fn graph(input: Value) -> Vec<infraweave_chat::llm::LlmResponse> {
    vec![
        tool_call("call-1", "get_deployment_graph", input),
        text_response("Done."),
    ]
}

#[tokio::test]
async fn history_lists_deleted_deployments_and_plan_runs_newest_first_with_dates() {
    let result = scenario("what was deleted or planned recently?")
        .with_api_route(
            DELETED,
            json!([
                record("old-api", "1.0.0", "successful", 1_755_000_000_000),
                record("newer-api", "1.1.0", "successful", 1_757_000_000_000),
            ]),
        )
        .with_api_route(
            PLANS,
            json!([record(
                "payments-api",
                "2.4.0",
                "successful",
                1_756_000_000_000
            )]),
        )
        .with_script(history(json!({})))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error);
    for expected in ["old-api", "newer-api", "payments-api", "1.1.0", "2.4.0"] {
        assert!(
            content.contains(expected),
            "missing `{expected}` in {content}"
        );
    }
    assert!(
        content.find("newer-api").unwrap() < content.find("old-api").unwrap(),
        "newest first within a section: {content}"
    );
    assert!(
        content.contains("2025-09-04 15:33:20Z"),
        "epochs become dates: {content}"
    );
    assert!(content.contains("2025-08-24 01:46:40Z"), "{content}");
    assert!(content.to_lowercase().contains("deleted"), "{content}");
    assert!(content.to_lowercase().contains("plan"), "{content}");
}

#[tokio::test]
async fn history_with_a_kind_fetches_only_that_kind() {
    // PLANS is not registered: the strict stub would panic if it were requested.
    let result = scenario("what was deleted recently?")
        .with_api_route(
            DELETED,
            json!([record("old-api", "1.0.0", "successful", 1_755_000_000_000)]),
        )
        .with_script(history(json!({ "kind": "deleted" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    assert!(result.requested_paths.contains(&DELETED.to_string()));
}

#[tokio::test]
async fn history_filters_to_one_deployment() {
    let result = scenario("was payments-api ever deleted?")
        .with_api_route(
            DELETED,
            json!([
                record("payments-api", "2.3.0", "successful", 1_756_000_000_000),
                record("other-api", "1.0.0", "successful", 1_757_000_000_000),
            ]),
        )
        .with_script(history(
            json!({ "kind": "deleted", "deployment_id": "payments-api" }),
        ))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(content.contains("payments-api"));
    assert!(!content.contains("other-api"), "{content}");
}

#[tokio::test]
async fn history_passes_an_environment_filter_to_the_route() {
    let path = "/api/v1/deployments/history/123456789012/us-west-2?type=deleted&limit=100&environment=aws%2Fprod";
    let result = scenario("what was deleted in aws/prod?")
        .with_api_route(path, json!([]))
        .with_script(history(
            json!({ "kind": "deleted", "environment_id": "aws/prod" }),
        ))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    assert!(result.requested_paths.contains(&path.to_string()));
}

#[tokio::test]
async fn history_does_not_apply_the_session_environment_as_a_hidden_filter() {
    // The session default environment is `prod`. A request that names none must
    // not be narrowed to it: the registered route has no `environment` query.
    let result = scenario("what was deleted?")
        .with_api_route(DELETED, json!([]))
        .with_script(history(json!({ "kind": "deleted" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    assert!(result.requested_paths.contains(&DELETED.to_string()));
}

#[tokio::test]
async fn history_caps_each_section_and_says_so() {
    let many: Vec<Value> = (0..20)
        .map(|i| {
            record(
                &format!("dep-{i:02}"),
                "1.0.0",
                "successful",
                1_755_000_000_000 + i,
            )
        })
        .collect();
    let result = scenario("what was deleted?")
        .with_api_route(DELETED, Value::Array(many))
        .with_script(history(json!({ "kind": "deleted" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert_eq!(
        content.matches("environment_id: `").count(),
        15,
        "{content}"
    );
    assert!(
        content.contains("dep-19"),
        "the newest must survive: {content}"
    );
    assert!(
        !content.contains("dep-00"),
        "the oldest should be cut: {content}"
    );
    assert!(
        content.contains("of 20 scanned"),
        "the total should be reported: {content}"
    );
    assert!(
        !content.contains("not necessarily"),
        "a complete scan must not hedge: {content}"
    );
}

#[tokio::test]
async fn history_follows_the_next_token_to_the_end() {
    let result = scenario("what was deleted?")
        .with_api_route(
            DELETED,
            json!([record(
                "first-api",
                "1.0.0",
                "successful",
                1_755_000_000_000
            )]),
        )
        .with_next_token(DELETED, "t1")
        .with_api_route(
            DELETED_PAGE_2,
            json!([record(
                "second-api",
                "1.0.0",
                "successful",
                1_756_000_000_000
            )]),
        )
        .with_script(history(json!({ "kind": "deleted" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(
        content.contains("first-api") && content.contains("second-api"),
        "{content}"
    );
    assert!(
        content.find("second-api").unwrap() < content.find("first-api").unwrap(),
        "newest first across pages: {content}"
    );
    assert!(!content.contains("not necessarily"), "{content}");
}

#[tokio::test]
async fn history_filter_finds_a_deployment_that_is_only_on_a_later_page() {
    // The deleted index is ordered by key, not time, and the server applies its
    // page limit before filtering. A filter applied to page one alone would
    // wrongly answer "none".
    let result = scenario("was payments-api ever deleted?")
        .with_api_route(
            DELETED,
            json!([record(
                "other-api",
                "1.0.0",
                "successful",
                1_757_000_000_000
            )]),
        )
        .with_next_token(DELETED, "t1")
        .with_api_route(
            DELETED_PAGE_2,
            json!([record(
                "payments-api",
                "2.3.0",
                "successful",
                1_756_000_000_000
            )]),
        )
        .with_script(history(
            json!({ "kind": "deleted", "deployment_id": "payments-api" }),
        ))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    // The version only appears if page two was actually read: an incomplete
    // scan also names the deployment it was looking for.
    assert!(content.contains("2.3.0"), "{content}");
    assert!(content.contains("**successful**"), "{content}");
    assert!(!content.contains("not necessarily"), "{content}");
    assert!(content.contains("payments-api"), "{content}");
    assert!(!content.contains("No deployment history"), "{content}");
}

#[tokio::test]
async fn history_keeps_scanning_past_an_empty_page_that_has_a_token() {
    let result = scenario("what was deleted?")
        .with_api_route(DELETED, json!([]))
        .with_next_token(DELETED, "t1")
        .with_api_route(
            DELETED_PAGE_2,
            json!([record("late-api", "1.0.0", "successful", 1_756_000_000_000)]),
        )
        .with_script(history(json!({ "kind": "deleted" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(content.contains("late-api"), "{content}");
}

#[tokio::test]
async fn history_says_so_when_it_stops_scanning_before_the_end() {
    // Five pages are scanned; a sixth would hit an unregistered route and panic.
    let result = scenario("what was deleted?")
        .with_api_route(
            DELETED,
            json!([record("a-api", "1.0.0", "successful", 1_755_000_000_001)]),
        )
        .with_next_token(DELETED, "t1")
        .with_api_route(
            DELETED_PAGE_2,
            json!([record("b-api", "1.0.0", "successful", 1_755_000_000_002)]),
        )
        .with_next_token(DELETED_PAGE_2, "t2")
        .with_api_route(
            DELETED_PAGE_3,
            json!([record("c-api", "1.0.0", "successful", 1_755_000_000_003)]),
        )
        .with_next_token(DELETED_PAGE_3, "t3")
        .with_api_route(
            DELETED_PAGE_4,
            json!([record("d-api", "1.0.0", "successful", 1_755_000_000_004)]),
        )
        .with_next_token(DELETED_PAGE_4, "t4")
        .with_api_route(
            DELETED_PAGE_5,
            json!([record("e-api", "1.0.0", "successful", 1_755_000_000_005)]),
        )
        .with_next_token(DELETED_PAGE_5, "t5")
        .with_script(history(json!({ "kind": "deleted" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(content.contains("e-api"), "{content}");
    assert!(
        content.contains("not necessarily"),
        "must not claim completeness: {content}"
    );
}

#[tokio::test]
async fn history_does_not_say_none_when_the_scan_stopped_early() {
    let result = scenario("was ghost-api ever deleted?")
        .with_api_route(DELETED, json!([]))
        .with_next_token(DELETED, "t1")
        .with_api_route(DELETED_PAGE_2, json!([]))
        .with_next_token(DELETED_PAGE_2, "t2")
        .with_api_route(DELETED_PAGE_3, json!([]))
        .with_next_token(DELETED_PAGE_3, "t3")
        .with_api_route(DELETED_PAGE_4, json!([]))
        .with_next_token(DELETED_PAGE_4, "t4")
        .with_api_route(DELETED_PAGE_5, json!([]))
        .with_next_token(DELETED_PAGE_5, "t5")
        .with_script(history(
            json!({ "kind": "deleted", "deployment_id": "ghost-api" }),
        ))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(content.contains("ghost-api"), "{content}");
    assert!(
        content.contains("not necessarily") || content.contains("not found in the first"),
        "an incomplete scan must not read as a definitive none: {content}"
    );
}

#[tokio::test]
async fn history_reports_nothing_found_without_erroring() {
    let result = scenario("what was deleted?")
        .with_api_route(DELETED, json!([]))
        .with_api_route(PLANS, json!([]))
        .with_script(history(json!({})))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(content.contains("No deployment history"));
}

#[tokio::test]
async fn history_rejects_an_unknown_kind_before_any_history_request() {
    let result = scenario("show me the history")
        .with_script(history(json!({ "kind": "everything" })))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(is_error);
    assert!(content.contains("kind"));
    assert!(!result
        .requested_paths
        .iter()
        .any(|p| p.contains("/deployments/history")));
}

#[tokio::test]
async fn history_validates_the_region_before_the_main_request() {
    let result = scenario("what was deleted in europe?")
        .with_script(history(json!({ "region": "eu" })))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(is_error);
    assert!(content.contains("invalid region"));
    assert_eq!(result.requested_paths, vec![PROJECTS.to_string()]);
}

#[tokio::test]
async fn graph_shows_upstream_deployments_and_resource_dependencies() {
    let result = scenario("what does payments-api depend on?")
        .with_api_route(DEPLOYMENT, payments_with_upstream("job-77"))
        .with_api_route(GRAPH, resource_graph())
        .with_script(graph(json!({ "deployment_id": "payments-api" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error);
    assert!(
        content.contains("vpc/main"),
        "upstream deployment: {content}"
    );
    assert!(content.contains("aws/prod"), "{content}");
    // Edge source is the dependency, target the dependent.
    let dependent = content
        .find("aws_s3_bucket_policy.logs")
        .expect("dependent resource");
    let dependency = content
        .rfind("aws_s3_bucket.logs")
        .expect("dependency resource");
    assert!(
        dependent < dependency,
        "dependent should read first: {content}"
    );
    assert!(
        !content.contains("bucket_name"),
        "variable and local edges are noise: {content}"
    );
}

#[tokio::test]
async fn graph_never_forwards_state_values() {
    let result = scenario("what does payments-api depend on?")
        .with_api_route(DEPLOYMENT, payments_with_upstream("job-77"))
        .with_api_route(GRAPH, resource_graph())
        .with_script(graph(json!({ "deployment_id": "payments-api" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error);
    // Positive check first: an error result would also lack the secret.
    assert!(
        content.contains("aws_s3_bucket.logs"),
        "the graph must be rendered: {content}"
    );
    assert!(
        !content.contains("hunter2"),
        "state value reached the model: {content}"
    );
    assert!(!content.contains("acme-prod-logs"), "{content}");
}

#[tokio::test]
async fn graph_says_what_it_cannot_tell_about_downstream_dependents() {
    let result = scenario("what depends on payments-api?")
        .with_api_route(DEPLOYMENT, payments_with_upstream("job-77"))
        .with_api_route(GRAPH, resource_graph())
        .with_script(graph(json!({ "deployment_id": "payments-api" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(content.to_lowercase().contains("downstream"), "{content}");
}

#[tokio::test]
async fn graph_still_reports_upstream_deployments_when_the_resource_graph_fails() {
    // The graph route 500s when a job has no stored state yet. The upstream
    // list comes from the deployment record and is still worth returning.
    let result = scenario("what does payments-api depend on?")
        .with_api_route(DEPLOYMENT, payments_with_upstream("job-77"))
        .allow_unmatched_requests()
        .with_script(graph(json!({ "deployment_id": "payments-api" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(!is_error);
    assert!(content.contains("vpc/main"), "{content}");
    assert!(content.contains("unavailable"), "{content}");
}

#[tokio::test]
async fn graph_skips_the_resource_graph_for_a_deployment_with_no_job() {
    // GRAPH is not registered: the strict stub would panic if it were requested.
    let result = scenario("what does payments-api depend on?")
        .with_api_route(DEPLOYMENT, payments_with_upstream(""))
        .with_script(graph(json!({ "deployment_id": "payments-api" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(content.contains("vpc/main"));
}

#[tokio::test]
async fn graph_caps_the_resource_edges_it_lists() {
    let mut big = resource_graph();
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    for i in 0..60 {
        nodes.push(json!({
            "id": format!("aws_thing.r{i:02}"),
            "data": { "label": format!("r{i:02}"), "type": "resource" },
            "position": { "x": 0, "y": 0 }
        }));
        if i > 0 {
            edges.push(json!({
                "id": format!("e_{i}"),
                "source": format!("aws_thing.r{:02}", i - 1),
                "target": format!("aws_thing.r{i:02}")
            }));
        }
    }
    big["nodes"] = Value::Array(nodes);
    big["edges"] = Value::Array(edges);
    let result = scenario("what does payments-api depend on?")
        .with_api_route(DEPLOYMENT, payments_with_upstream("job-77"))
        .with_api_route(GRAPH, big)
        .with_script(graph(json!({ "deployment_id": "payments-api" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert_eq!(content.matches(" depends on ").count(), 40, "{content}");
    assert!(
        content.contains("of 59 edges"),
        "the total edge count should be reported: {content}"
    );
}

#[tokio::test]
async fn graph_reports_a_missing_deployment_without_erroring() {
    let result = scenario("what does ghost-api depend on?")
        .allow_unmatched_requests()
        .with_script(graph(json!({ "deployment_id": "ghost-api" })))
        .run()
        .await;

    assert!(
        result.tool_errors().is_empty(),
        "{:?}",
        result.tool_result_blocks()
    );
    let (content, _) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(content.contains("ghost-api"));
    assert!(content.contains("No deployment"));
}

#[tokio::test]
async fn graph_requires_a_deployment_id() {
    let result = scenario("what does it depend on?")
        .with_script(graph(json!({})))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(is_error);
    assert!(content.contains("deployment_id"));
}

#[tokio::test]
async fn graph_validates_the_region_before_the_main_request() {
    let result = scenario("what does payments-api depend on in europe?")
        .with_script(graph(
            json!({ "deployment_id": "payments-api", "region": "eu" }),
        ))
        .run()
        .await;

    let (content, is_error) = result_sent_on_call(&result.calls, 1, "call-1");
    assert!(is_error);
    assert!(content.contains("invalid region"));
    assert_eq!(result.requested_paths, vec![PROJECTS.to_string()]);
}
