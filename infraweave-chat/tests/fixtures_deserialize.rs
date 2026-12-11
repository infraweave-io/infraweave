//! Every fixture must deserialize into the `env_defs` type the tool binds it to.
//! A fixture that drifts from the real shape fails here, by name, instead of
//! turning a success-path scenario into a quiet tool error.

mod support;

use env_defs::{
    Dependency, DeploymentResp, EventData, InfraChangeRecord, PolicyResp, ProjectData,
    ProviderResp, SanitizedResourceChange,
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use support::fixtures;

fn parses<T: DeserializeOwned>(name: &str, value: Value) {
    if let Err(e) = serde_json::from_value::<T>(value) {
        panic!("fixture `{name}` does not deserialize: {e}");
    }
}

#[test]
fn project_fixture_matches_project_data() {
    parses::<Vec<ProjectData>>("one_project", fixtures::one_project(&["us-west-2"]));
}

#[test]
fn deployment_fixture_matches_deployment_resp() {
    parses::<DeploymentResp>(
        "deployment",
        fixtures::deployment("job-77", "2.3.1", "failed"),
    );
}

#[test]
fn event_fixture_matches_event_data() {
    parses::<Vec<EventData>>(
        "event",
        Value::Array(vec![fixtures::event("job-77", "failed", 1)]),
    );
}

#[test]
fn change_record_fixture_matches_infra_change_record() {
    parses::<InfraChangeRecord>(
        "change_record",
        fixtures::change_record("job-77", "apply", "2.3.1", 1, "1 to add"),
    );
}

#[test]
fn resource_change_fixture_matches_sanitized_resource_change() {
    parses::<SanitizedResourceChange>(
        "resource_change",
        fixtures::resource_change("aws_s3_bucket.logs", "create"),
    );
}

#[test]
fn dependency_fixture_matches_dependency() {
    parses::<Dependency>("dependency", fixtures::dependency("vpc/main", "aws/prod"));
}

/// `graph::OutputGraph` is serialize-only, so build the real thing and compare
/// what it serializes to against the fixture.
#[test]
fn graph_fixture_matches_what_output_graph_serializes() {
    use graph::{
        OutputEdge, OutputGraph, OutputNode, OutputNodeData, OutputNodePosition, OutputNodeStyle,
    };
    use serde_json::json;

    let origin = || OutputNodePosition { x: 0, y: 0 };
    let data = |label: &str, node_type: &str, values: Option<Value>| OutputNodeData {
        label: label.to_string(),
        node_type: node_type.to_string(),
        action: None,
        count: None,
        hcl: None,
        values,
    };
    let resource = |id: &str, node_type: &str, values: Option<Value>| OutputNode::Resource {
        id: id.to_string(),
        parent_id: None,
        data: data(
            if node_type == "var" {
                "bucket_name"
            } else {
                id
            },
            node_type,
            values,
        ),
        position: origin(),
    };
    let real = OutputGraph {
        nodes: vec![
            OutputNode::Group {
                id: "module.network".to_string(),
                data: data("network", "module", None),
                position: origin(),
                style: OutputNodeStyle {
                    background_color: "#fff".to_string(),
                    border: "1px solid".to_string(),
                    z_index: 0,
                },
                parent_id: None,
            },
            resource(
                "aws_s3_bucket.logs",
                "resource",
                Some(json!({ "bucket": "acme-prod-logs", "secret": "hunter2" })),
            ),
            resource("aws_s3_bucket_policy.logs", "resource", None),
            resource("var.bucket_name", "var", None),
        ],
        edges: vec![
            OutputEdge {
                id: "e_1".to_string(),
                source: "aws_s3_bucket.logs".to_string(),
                target: "aws_s3_bucket_policy.logs".to_string(),
                attributes: None,
            },
            OutputEdge {
                id: "e_2".to_string(),
                source: "var.bucket_name".to_string(),
                target: "aws_s3_bucket.logs".to_string(),
                attributes: Some(vec!["bucket".to_string()]),
            },
        ],
    };

    assert_eq!(
        serde_json::to_value(&real).unwrap(),
        fixtures::resource_graph()
    );
}

#[test]
fn policy_fixture_matches_policy_resp() {
    parses::<PolicyResp>(
        "policy",
        fixtures::policy(
            "require-encryption",
            "1.2.0",
            "must be encrypted",
            serde_json::json!({}),
        ),
    );
}

#[test]
fn provider_fixture_matches_provider_resp() {
    parses::<ProviderResp>(
        "provider",
        fixtures::provider("aws", "5.60.0", "AWS provider"),
    );
}

#[test]
fn module_fixtures_match_module_resp() {
    parses::<env_defs::ModuleResp>(
        "module_resp",
        fixtures::module_resp("vpc", "7.0.0", false, None),
    );
    parses::<env_defs::ModuleResp>(
        "module_resp (stack)",
        fixtures::module_resp("webstack", "0.0.34", false, Some(&[("vpc", "5.0.0")])),
    );
}
