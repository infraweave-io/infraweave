# Providers

Cloud specific implementations used by the [shared layer](shared-layer.md). Implementation: [`env_aws_direct/`](../../env_aws_direct/README.md), [`env_azure_direct/`](../../env_azure_direct/README.md), [`env_azure/`](../../env_azure/README.md).

## Expected

- Follow the [library principles](../principles/libraries/index.md).

## Known gaps

- `env_azure` is to be removed, but `env_common/src/interface/cloud_handlers.rs` still uses it. Don't build on it.

## TODO

- What must a provider implement?
