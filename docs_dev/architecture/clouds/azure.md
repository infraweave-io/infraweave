# Azure

One central subscription and one subscription per project. The design is the same as on [AWS](aws.md), with the services listed in [Clouds](index.md). Implementation: `internal-api/src/azure_handlers.rs`, [`env_azure_direct/`](../../../env_azure_direct/README.md).

Azure is not finished. This page says how to build it, not what already works. What is left is in the milestone [Azure on par with AWS](https://github.com/infraweave-io/infraweave/milestone/7).

## Where to build

- Build on internal-api and `env_azure_direct`.
- Don't extend `env_azure`. It is the old [API proxy](../communication.md#the-three-ways), and calls a function installed by the repositories [terraform-azure-infraweave-central](https://github.com/infraweave-io/terraform-azure-infraweave-central) and [terraform-azure-infraweave-workload](https://github.com/infraweave-io/terraform-azure-infraweave-workload).

## Start from what AWS does

1. Find the function in `aws_handlers.rs` or `env_aws_direct`, and what the caller expects back.
2. Write the Azure version with the same name, input and result, so callers don't need to know which cloud they run on.
3. Keep what the AWS version protects, not only what it returns. If it is limited to one project, the Azure version must be too.

## Design choices

- **Sign in with a managed identity** in anything that runs in Azure. Developer credentials are for a developer's machine.
- **Start the runner in the project's subscription**, not in central.
- **Limit access by project in Azure itself**, with role assignments per subscription, and not only in the API's own checks.
- **Let App Service authentication check the user's token.** internal-api takes the user from the header it sets, and removes internal headers sent by the client. Do the same for any new header the API trusts.
- **One container group per run.** Its name is the job id.
