// The end-to-end tests: InfraWeave's own Terraform (terraform/aws) installed
// into floci, and tested through what it sets up. They build into a binary
// of their own, apart from the integration tests in tests/it, so
// `binary(e2e)` picks them out whatever their modules are called.
mod harness;
mod http;
mod http_runner;
mod iam;
mod reconciler;
