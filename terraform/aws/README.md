# InfraWeave AWS infrastructure

Terraform modules that install InfraWeave on AWS:

- [`central`](central): the central account (API, reconciler, catalog tables and buckets, the
  roles the API and the reconciler assume per project).
- [`workload`](workload): each workload account (ECS cluster and runner task, the roles the
  central API and the reconciler chain into).

They were copied from
[terraform-aws-infraweave-central](https://github.com/infraweave-io/terraform-aws-infraweave-central)
at `b93b8afb` and
[terraform-aws-infraweave-workload](https://github.com/infraweave-io/terraform-aws-infraweave-workload)
at `26f169d0`, both on branch `feat/prepare-for-new-api`, which matches this repository's code.
Their `main` branches do not.

The end-to-end tests install both into floci and check what their IAM roles and policies
allow; see [`integration-tests/README.md`](../../integration-tests/README.md#-end-to-end-tests).
