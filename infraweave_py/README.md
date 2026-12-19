# InfraWeave-Py

This package is a minimal python wrapper to interface with InfraWeave to set up you modules and stacks

> Note: this is a preview version

Read the [docs here](https://infraweave-io.github.io/infraweave/infraweave.html)

## Integration testing against a local backend

There's an integration test that builds the wheel and runs it against a local
backend (DynamoDB + S3 in a container, seeded with a sample provider and module,
`aws_direct` mode). It needs Docker, Rust and [uv](https://docs.astral.sh/uv/),
which downloads Python and pytest. From the workspace root:

```bash
make python-sdk-integration-test
```

It runs on Python 3.11, the oldest supported version. To use another:

```bash
make python-sdk-integration-test PY=3.14
```

The Rust harness ([../integration-tests/tests/it/python_sdk.rs](../integration-tests/tests/it/python_sdk.rs))
starts and seeds the backend, then runs [tests/](tests/) via pytest with the
wheel installed. CI runs the same test on every supported Python version, with
the Linux wheel it built for release.

## Module Testing

For integration tests, use `TestManager` - it handles deployment lifecycle, upgrade testing, and cleanup automatically:

```python
from infraweave import TestManager, S3Bucket, VPCLookUp

class S3BucketTest(TestManager):
    subject_module = S3Bucket
    region = "us-west-2"

    def setup_dependencies(self):
        self.vpc = self.dependency(VPCLookUp, vpc_name="my-vpc")

    def setup_subject(self):
        self.bucket = self.subject(bucket_name=f"test-{self.run_id}")

    def test_bucket_exists(self):
        # Auto-discovered test methods
        pass

if __name__ == "__main__":
    S3BucketTest().run()
```

See the [Testing Guide](docs/testing.md) for full documentation.
