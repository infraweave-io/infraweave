# Runner

The job that runs Terraform for a deployment. Implementation: [`terraform_runner/`](../../terraform_runner/README.md).

## Expected

- May use cloud services directly, see [Communication](communication.md).

## TODO

- How does the runner report progress, results and errors?
- What happens when a run is interrupted?
- What may the runner access?
