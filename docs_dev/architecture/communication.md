# Communication

Who may call what.

## Rules

- **Clients (CLI, TUI, Python, MCP) talk to internal-api over HTTP.** They don't call cloud services through a cloud SDK. One path means one place for authorization and business rules, and users need no direct access to the cloud services behind InfraWeave.
- Cloud credentials are used in clients only to authenticate requests to internal-api.
- **Components running in the cloud (internal-api, runner, reconciler) may use cloud services directly**, through the [shared layer](shared-layer.md) and its [providers](providers.md).

## The three ways

| Way | Used by | How it works | Code |
|---|---|---|---|
| **HTTP mode** | All clients | Calls internal-api over HTTP | [`http_client`](http-client.md) |
| **Direct** | Components inside the cloud | Calls the cloud services through their SDK | `env_aws_direct`, `env_azure_direct` |
| **API proxy** | The old way, for everything | Sends database queries and other operations to a function in the cloud, which runs them | `env_azure`. The AWS version, `env_aws`, is removed |

We are replacing the API proxy with the other two: HTTP mode for clients, and direct inside the cloud. The work on the clients is tracked in [issue 228](https://github.com/infraweave-io/infraweave/issues/228).

When you make a change:

- **In a client**, use HTTP mode. If the API lacks something, add a route to internal-api and a function to `http_client`. See [how to add a route on AWS](clouds/aws.md#add-an-api-route).
- **Inside the cloud**, use direct, through the shared layer.
- **Don't extend the API proxy**, and don't add new uses of it.
- Put checks and business rules behind the API, not in the client.

## Known gaps

- Clients don't use HTTP mode when no API endpoint is configured. They then use direct on AWS and the API proxy on Azure. This is to be removed, and is found in:
  - `is_http_mode_enabled()` branches in `env_common/src/logic/`, `cli/src/` and `infraweave_py/src/`
  - `GenericCloudHandler` use in `cli/src/plan.rs`, `run.rs`, `utils.rs`, `tui/app.rs` and `infraweave_py/src/`
- The CLI publishes through the shared layer (for example `publish_module`) instead of calling `http_client`.
- `cli` pulls in AWS and Azure SDKs through `env_common` and `http_client`.

## TODO

- Decide whether the [operator](operator.md) and [GitOps](gitops.md) should use the API. They call the cloud directly today. See [issue 228](https://github.com/infraweave-io/infraweave/issues/228).
