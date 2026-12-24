# Communication

Who may call what.

## Rules

- **Clients (CLI, TUI, Python, MCP) talk to internal-api over HTTP.** They don't call cloud services through a cloud SDK. One path means one place for authorization and business rules, and users need no direct access to the cloud services behind InfraWeave.
- Cloud credentials are used in clients only to authenticate requests to internal-api.
- **Components running in the cloud (internal-api, runner, reconciler) may use cloud services directly**, through the [shared layer](shared-layer.md) and its [providers](providers.md).

## Known gaps

- Direct mode in the CLI and Python, used when no API endpoint is configured, is legacy and being removed. Don't extend it.
  - `is_http_mode_enabled()` branches in `env_common/src/logic/`, `cli/src/` and `infraweave_py/src/`
  - `GenericCloudHandler` use in `cli/src/plan.rs`, `run.rs`, `utils.rs`, `tui/app.rs` and `infraweave_py/src/`
- The CLI publishes through the shared layer (for example `publish_module`) instead of calling `http_client`.
- `cli` pulls in AWS and Azure SDKs through `env_common` and `http_client`.

## TODO

- Decide whether the [operator](operator.md) and [GitOps](gitops.md) should use the API. They call the cloud directly today. See [issue 228](https://github.com/infraweave-io/infraweave/issues/228).
