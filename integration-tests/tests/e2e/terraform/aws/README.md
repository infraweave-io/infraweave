# AWS harness

Terraform roots that install InfraWeave's own infrastructure (`terraform/aws/central` and
`terraform/aws/workload`) into floci with IAM enforcement on, for the end-to-end
tests. An Azure harness will sit beside it in `../azure`. `integration-tests/tests/e2e/harness.rs` applies them in two stages:

1. `org/`: an AWS Organization in the central account with two member accounts. floci
   assigns member account ids at creation, so they are only known after this stage.
2. `platform/`: the central module in the central account and the workload module in each
   member account, with the member account ids from stage 1. Also a Cognito user pool whose
   issuer and client the central module's web API trusts, the internal-api and reconciler
   Lambda images the harness built (the reconciler's schedule is a year apart, so it
   doesn't run during the tests), and a publish policy: the user `publisher` may publish anything, users named
   `s3-publisher-*` only the `s3bucket` module on the dev track.

State and `.terraform` live in the test run's state directory, not here. Credentials are
floci account ids: a 12-digit access key acts as that account's root and is not subject to
IAM enforcement, which is fine for installing but never for the requests under test.
