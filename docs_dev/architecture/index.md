# Architecture

InfraWeave's components and how they fit together. Cloud implementation details live with what implements or deploys them, for example the READMEs under [`terraform/`](../../terraform/aws/central/README.md).

```mermaid
flowchart LR
    subgraph clients["Clients"]
        cli["CLI / TUI"]
        python["Python"]
        mcp["MCP"]
    end
    subgraph cloud["Running in the cloud"]
        api["internal-api"]
        runner["Runner"]
        reconciler["Reconciler"]
    end
    cli -->|HTTP| api
    python -->|HTTP| api
    mcp -->|HTTP| api
    api --> shared["Shared layer"]
    runner --> shared
    reconciler --> shared
    shared --> providers["Providers"]
    providers --> services[("Cloud services")]
```

## Across components

| Page | Read when |
|---|---|
| [Communication](communication.md) | A component calls another, or a cloud service |
| [Deployment flow](deployment-flow.md) | You change what happens from claim to result |
| [Authentication and authorization](auth.md) | You change who may do what, or how they prove it |
| [Clouds](clouds/index.md) | You change what runs on AWS or Azure, or which services it uses |

## Components

| Page | Read when you change |
|---|---|
| [CLI and TUI](cli/index.md) | `cli/` |
| [Python](python.md) | `infraweave_py/` |
| [MCP](mcp.md) | `infraweave-mcp/`, `infraweave-tools/` |
| [internal-api](internal-api.md) | `internal-api/` |
| [Runner](runner.md) | `terraform_runner/` |
| [Reconciler](reconciler.md) | `reconciler/` |
| [Operator](operator.md) | `operator/` |
| [GitOps](gitops.md) | `gitops/` |
| [HTTP client](http-client.md) | `http_client/` |
| [Shared layer](shared-layer.md) | `env_common/` |
| [Providers](providers.md) | `env_aws_direct/`, `env_azure_direct/`, `env_azure/` |

## TODO

- Add pages for the remaining crates as tasks touch them, for example `defs`, `utils` and `infraweave-chat`.
