# Clouds

How InfraWeave is laid out in a cloud, and how to change cloud specific code. Who may call what is in [Communication](../communication.md).

| Page | Read when |
|---|---|
| [AWS](aws.md) | You change something that runs on AWS, or its Terraform |
| [Azure](azure.md) | You change something that runs on Azure |

## The design

- **Central** holds the API, the catalog (modules, stacks, providers, policies) and the records of all deployments.
- **A project** is where a deployment's resources are created: an AWS account or an Azure subscription.
- **The runner starts in the project** and creates the resources from there. It keeps its records in central.
- **Access is limited to one project at a time.** A request about one project can't reach another project's records.

| Used for | AWS | Azure |
|---|---|---|
| API | Lambda behind API Gateway | Functions |
| Records and catalog | DynamoDB | Cosmos DB |
| Files and OpenTofu state | S3 | Blob Storage |
| Runner | ECS task on Fargate | Container Instances |

## Where cloud specific code goes

| You need | Put it in |
|---|---|
| Something the shared layer, runner or reconciler asks the cloud for | The `CloudProvider` trait in `defs/src/cloudprovider.rs`, implemented by each [provider](../providers.md) |
| Something only internal-api asks the cloud for | `aws_handlers.rs` and `azure_handlers.rs` in `internal-api/src/`, listed in `per_cloud_handlers!` in `handlers.rs` |
| Logic that is the same in every cloud | The [shared layer](../shared-layer.md) |

## When you add a feature

1. Describe what it does without naming a cloud service, and put that in the shared layer.
2. Implement the cloud specific part for AWS first.
3. If you leave Azure out, return an error that says so, as `aws_only_handlers!` does. Don't return an empty result, and don't only write to the log.
4. Open an issue for the part you left out.
