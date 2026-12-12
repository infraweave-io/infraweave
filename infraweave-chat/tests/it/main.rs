// The chat eval suite builds into a single test binary to cut link time.
// nextest still runs every test in its own process. See tests/README.md.
// Test files belong in tests/it/ and must be declared here; a file directly
// under tests/ builds as its own binary.
mod support;

mod agent_history;
mod agent_history_normalization;
mod agent_invariants;
mod agent_parallel_tools;
mod fake_llm_records;
mod fixtures_deserialize;
mod scenario_runner;
mod stub_api_serves;
mod tool_grounding;
mod tools_catalog;
mod tools_changes;
mod tools_fleet;
mod tools_jobs;
mod tools_topology;
mod triage_order;
