# Integration Tests

The integration tests are using all modules combined with real external services (locally) such as Lambda, DynamoDB and S3-compatible storage for AWS, and CosmosDB for Azure.

## 🚀 How to run

Tests are run locally in docker containers. You start the tests for all cloud providers by running:

`make integration-test`

This will take a few minutes.

### 👀 What is happening?

For each test it will:

1. Start the services (lambda, S3, etc) in containers
1. Bootstrap tables and create buckets
1. Run the test
1. Tear down the services

### 🎯 Targeting

You can target a specific cloud provider by running

- AWS: `make aws-integration-tests`
- Azure: `make azure-integration-tests`
- End to end (AWS): `make e2e-tests`, see below

### 🔐 End-to-end tests

The tests in [`tests/e2e`](tests/e2e) are end-to-end tests: they test the installed platform
rather than InfraWeave's code against bare emulators, so they run on their own, not with the
integration tests above. `make e2e-tests` installs InfraWeave's own AWS infrastructure
([`terraform/aws`](../terraform/aws)) into floci with IAM enforcement on: an Organization with
two workload accounts, the central module (with its web API) and a workload module in each, and
a Cognito user pool standing in for the OIDC provider. The internal-api and reconciler Lambdas
are the images the release builds, built from this checkout. One install serves all of a run's
tests.

- `iam::` tests follow the internal-api Lambda's credential chain through the real roles and
  check what they allow, for example that a session for workload account A can't read B's
  deployments or launch runners in B. They also act as the roles in a workload account:
  - the runner task's role in A reaches the central tables and buckets through their resource
    policies: A's events, deployments, change records, state and lock but none of B's, and the
    catalog read-only;
  - it uses the central KMS key through the key policy, and can't list or create grants on it;
  - the same role in an account outside the Organization gets nothing.

  And as the reconciler's role in the central account: it gets a central workload session only
  tagged with one member account, which reaches that account's due deployments and runner
  launch role but none of B's; a reconciler role in a workload account, where it used to run,
  gets nothing.
- `http::` tests use HTTP mode as a signed-in user does: the CLI's code sends a Cognito ID token
  to API Gateway, whose JWT authorizer passes the request to the Lambda, which starts the runner
  in the workload account. They cover:
  - apply, plan, destroy, reapply and driftcheck (plain and remediating): where the runner
    starts and with what;
  - a second apply waiting for a running runner, and a dead runner not blocking the next apply;
  - reads (deployments, projects, events, job status, runner logs), scoped to the projects in
    the token;
  - runs recorded as the user the gateway verified, whatever the client sends;
  - the publish policy: who may publish, and the limits of a grant;
  - tokens: missing, forged or tampered tokens refused, and an expired token refreshed through
    `/api/v1/auth/token`.

  A user named `publisher`, allowed by the harness's publish policy, first publishes the module
  through the API. floci's ECS records runner tasks without starting them. Where a read needs
  something the runner leaves behind (its log), the test writes it as the runner would. Running
  the runner itself is covered by the `runner::` tests.
- `reconciler::` tests run the reconciler Lambda as its schedule would (the schedule itself is
  set a year apart so it doesn't race them): a deployment due in each workload account gets a
  refresh-only plan in its own account and is leased while it runs, one with `autoRemediate` an
  apply, and one whose runner still runs is skipped with its lease renewed. As in `http::`, the
  deployments are made through the web API and the runners only recorded; the test writes what a
  finished apply leaves behind (status, next drift check) as the runner would.
- `http_runner::` tests go on where `http::` stops: on a second install, whose ECS starts the
  runner image built from this checkout as a task in workload account A, as on Fargate (task role
  credentials, awslogs). The runner reaches the central tables, buckets and topic across accounts
  through their resource policies, runs OpenTofu, and the test reads what it did through the web
  API (status, events, log, change record) and checks the infrastructure in A, through apply and
  destroy. floci 2.7.0 refuses a DynamoDB item call on another account's table whatever its
  resource policy says, so the end-to-end tests use a floci build with that fixed, pinned as
  `FLOCI_E2E_IMAGE` in `harness.rs`, until a floci release has it. `INFRAWEAVE_FLOCI_IMAGE`
  (`image:tag`) names another, such as a local build.
  `INFRAWEAVE_RUNNER_BINARY` or `INFRAWEAVE_RUNNER_IMAGE` skip building the runner, as for the
  Lambda below.

It needs Docker, OpenTofu on the PATH, [`cross`](https://github.com/cross-rs/cross) and DNS for
`localhost.floci.io`, floci's name that resolves every subdomain to 127.0.0.1 (S3 Control puts the
account id in front of the host). The first run builds the Lambdas with `cross` (several minutes;
incremental afterwards). To skip that, set `INFRAWEAVE_INTERNAL_API_BINARY` and
`INFRAWEAVE_RECONCILER_BINARY` to a built `internal-api-aws-unified` and `reconciler` for the
Docker host (`*-unknown-linux-musl`), or `INFRAWEAVE_INTERNAL_API_IMAGE` and
`INFRAWEAVE_RECONCILER_IMAGE` to ready images. The Terraform roots are in
[`tests/e2e/terraform/aws`](tests/e2e/terraform/aws); see [`tests/e2e/harness.rs`](tests/e2e/harness.rs)
for how they are applied, with the AWS provider's waits shortened by
[`fasttime`](../terraform_runner/fasttime). In CI they run in `e2e-test.yml`, with the Lambda and runner
binaries from `binaries.yml`. On Azure they skip.

## 🔋 What is included?

Tests include:

- Pushing different versioned modules
- Downloading modules
- Setting up a kubernetes cluster

Tests does not yet include:

- Running the terraform_runner (is currently mocked)
