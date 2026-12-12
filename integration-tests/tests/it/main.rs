// All integration tests build into a single test binary to cut link time.
// nextest still runs every test in its own process. Filters in
// .config/nextest.toml and the CI shards match on the module path
// (for example `test(/^operator::/)`), so a module rename moves its tests
// between groups and shards.
// Test files belong in tests/it/ and must be declared here; a file directly
// under tests/ builds as its own binary.
mod cli_http;
mod infra;
mod module;
mod operator;
mod provider;
mod python_sdk;
mod runner;
mod runner_oci;
mod stack;
mod telemetry;
mod telemetry_shutdown;
mod utils;
