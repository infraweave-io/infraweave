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
two workload accounts, the central module and a workload module in each. One install serves all
of a run's tests and takes about a minute.

- `iam::` tests follow the internal-api Lambda's credential chain through the real roles and
  check what they allow, for example that a session for workload account A can't read B's
  deployments or launch runners in B.

It needs Docker, OpenTofu on the PATH and DNS for `localhost.floci.io`, floci's name that
resolves every subdomain to 127.0.0.1 (S3 Control puts the account id in front of the host).
The Terraform roots are in [`tests/e2e/terraform/aws`](tests/e2e/terraform/aws); see
[`tests/e2e/harness.rs`](tests/e2e/harness.rs) for how they are applied. In CI they run in
`e2e-test.yml`; on Azure they skip.

## 🔋 What is included?

Tests include:

- Pushing different versioned modules
- Downloading modules
- Setting up a kubernetes cluster

Tests does not yet include:

- Running the terraform_runner (is currently mocked)
