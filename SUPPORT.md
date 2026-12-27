# Support

Thanks for using InfraWeave. This page explains where to ask for help and
what to include so problems can be reproduced.

## Before you open an issue

1. Read the documentation and the README for the component you are using,
   such as the CLI, operator, reconciler or a cloud environment folder.
2. Search the existing issues to see whether your problem is already
   reported.
3. Try to reproduce the problem with the smallest configuration you can,
   ideally in a test account or environment rather than production.

## Opening an issue

Include the following where relevant:

- The InfraWeave version or commit, and the component involved.
- Your cloud provider and region, and whether you used a direct or hosted
  environment.
- The command, manifest or configuration you used, with account IDs,
  credentials, tokens and other secrets removed.
- What you expected to happen and what happened instead.
- Relevant logs and error messages, again with secrets removed.

Please do not post cloud credentials, access tokens, private keys or
customer data in an issue.

## Security problems

Do not open a public issue for a security vulnerability. Follow
[SECURITY.md](./SECURITY.md) instead.

## Contributing a fix

If you already have a fix, a pull request is welcome. Please follow
[CONTRIBUTING.md](./CONTRIBUTING.md), keep the change focused, and explain
how you tested it, including the cloud environment if your change touches
provider specific code.
