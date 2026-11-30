use infraweave_chat::system_prompt::SYSTEM_PROMPT;

/// Tools the prompt must sequence explicitly: without guidance the model has no
/// way to know when to prefer one investigation tool over another.
const INVESTIGATION_TOOLS: [&str; 11] = [
    "debug_deployment",
    "get_deployment_logs",
    "get_job_status",
    "list_change_records",
    "describe_change_record",
    "get_deployment_history",
    "get_deployment_graph",
    "list_policies",
    "describe_policy",
    "list_providers",
    "list_deployments",
];

#[test]
fn the_triage_order_names_the_investigation_tools() {
    for tool in INVESTIGATION_TOOLS {
        assert!(
            SYSTEM_PROMPT.contains(&format!("`{tool}`")),
            "system prompt should tell the model when to use `{tool}`"
        );
    }
}

#[test]
fn every_tool_the_prompt_names_exists_in_the_registry() {
    let registered: Vec<&str> = infraweave_tools::registry()
        .iter()
        .map(|t| t.def().name)
        .collect();
    let prefixes = ["list_", "get_", "describe_", "debug_", "diff_"];
    let mut named = 0;
    for word in SYSTEM_PROMPT.split('`').skip(1).step_by(2) {
        if prefixes.iter().any(|p| word.starts_with(p)) && !word.contains(' ') {
            named += 1;
            assert!(
                registered.contains(&word),
                "the prompt names `{word}`, which is not a registered tool"
            );
        }
    }
    assert!(
        named >= INVESTIGATION_TOOLS.len(),
        "found only {named} tool names"
    );
}

#[test]
fn the_prompt_warns_against_calling_every_tool() {
    assert!(
        SYSTEM_PROMPT.contains("Do not call every tool"),
        "an 18-tool registry needs an explicit restraint instruction"
    );
}

#[test]
fn the_prompt_steers_when_did_this_last_work_to_change_records() {
    // get_deployment_history is deleted deployments and plan runs, not a
    // timeline, so the prompt must not send the model there for this question.
    let at = SYSTEM_PROMPT
        .find("last work")
        .expect("the prompt should address 'when did this last work'");
    let nearest_tool = INVESTIGATION_TOOLS
        .iter()
        .filter_map(|t| {
            SYSTEM_PROMPT[..at]
                .rfind(&format!("`{t}`"))
                .map(|pos| (pos, *t))
        })
        .max()
        .map(|(_, t)| t);
    assert_eq!(nearest_tool, Some("list_change_records"));

    let start = SYSTEM_PROMPT
        .find("- `get_deployment_history`")
        .expect("the prompt should say what get_deployment_history is for");
    let bullet = SYSTEM_PROMPT[start..].split("\n- ").next().unwrap();
    assert!(!bullet.contains("last work"), "{bullet}");
}
