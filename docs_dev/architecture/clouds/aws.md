# AWS

One central account and one workload account per project, all in the same AWS Organization. Implementation: [`terraform/aws/`](../../../terraform/aws/README.md), [`env_aws_direct/`](../../../env_aws_direct/README.md).

```mermaid
flowchart LR
    client["CLI / Python / MCP"] -->|HTTPS| gw
    subgraph central["Central account"]
        gw["API Gateway"] --> api["internal-api (Lambda)"]
        api --> data[("DynamoDB and S3")]
    end
    subgraph workload["Workload account (project)"]
        runner["Runner (ECS task)"] --> resources["The deployment's resources"]
        runner --> logs["CloudWatch Logs"]
    end
    api -->|starts| runner
    api -->|reads| logs
    runner -->|"catalog, state, status"| data
```

Put records, files and state in central. A workload account only has what is needed to run: the ECS cluster, the runner's task definition and logs, and the roles central uses to reach them.

## Reach a project's records

Wrap the work in `with_workload_account`. It assumes the central workload role with the session tag `WorkloadAccount`, and IAM uses the tag to limit the session to that project's records. A mistake in a query then can't reach another project.

Wrap publishing in `with_publish_scope`, which limits the session to what is being published.

## Reach into a workload account

Assume a role in that account that does one thing. There is one for starting the runner and one for reading logs. The role that starts the runner trusts only a session tagged with its own account. Follow the same pattern for a new role.

## Let the runner reach central

The runner uses its own task role. To give it something new in central:

1. Allow it in the resource policy of the table, bucket or key, limited to the Organization and to the runner's role.
2. Make sure the task role allows it too. Access across accounts needs both.
3. Limit records to the caller's own account. The catalog is read only.

## Add an API route

1. Add the route in `internal-api/src/http_router.rs`.
2. Give it a scope in `internal-api/src/route_scopes.rs`. A route that writes is denied to CI until it has one.
3. Add the route with the same scope in `terraform/aws/central/api-gateway/`. API Gateway only passes on routes it knows.

## Add a table or bucket

Create it in `terraform/aws/central/`, encrypted with the central key, and pass its name to the API and the runner as an environment variable. Include it in the scoped policies above from the start.

## Test it

Change the Terraform and the code that depends on it together. The [end-to-end tests](../../../integration-tests/README.md#-end-to-end-tests) install both, with IAM enforcement on. Add one that shows what is allowed, and one that shows what is refused.
