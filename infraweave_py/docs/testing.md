# InfraWeave Module Testing

## Overview

`TestManager` is the base class for module integration tests. It handles deployment lifecycle, test discovery, and cleanup automatically.

## Test Modes

| Mode | Trigger | Behavior |
|------|---------|----------|
| **incremental** | `TESTMANAGER_MODE=incremental` | Fast iteration: reuse deps, apply, test, keep infra |
| **full** | `TESTMANAGER_MODE=full` (default) | Complete test: upgrade test → fresh deploy → test → destroy |
| **destroy_subject** | `TESTMANAGER_MODE=destroy_subject` | Destroy subject only |
| **destroy_all** | `TESTMANAGER_MODE=destroy_all` | Destroy subject and dependencies |

## Quick Start

```python
from infraweave import TestManager, S3Bucket, VPCLookUp

class S3BucketTest(TestManager):
    subject_module = S3Bucket  # Required: module under test
    region = "us-west-2"       # Required: deployment region
    stable_track = "stable"    # Optional: track for upgrade testing (default: "stable")

    def setup_dependencies(self):
        """Deploy shared infrastructure (reused across runs)."""
        self.vpc = self.dependency(VPCLookUp, vpc_name="my-vpc")

    def setup_subject(self):
        """Deploy the module under test."""
        self.bucket = self.subject(
            bucket_name=f"test-bucket-{self.run_id}",
            vpc_id=self.vpc.outputs.id,
        )

    def test_bucket_exists(self):
        """Test methods are auto-discovered (prefix: test_)."""
        s3 = boto3.client("s3", region_name=self.region)
        s3.head_bucket(Bucket=self.bucket.outputs.bucket_name)

if __name__ == "__main__":
    S3BucketTest().run()
```

## Key Methods

### Required

| Method | Purpose |
|--------|---------|
| `setup_subject()` | Create the module under test using `self.subject()` |

### Optional

| Method | Purpose |
|--------|---------|
| `setup_dependencies()` | Deploy shared infra using `self.dependency()` |

| `teardown()` | Pre-destroy cleanup for subject |
| `teardown_dependencies()` | Pre-destroy cleanup for dependencies |

## Helpers

| Method | Use In | Purpose |
|--------|--------|---------|
| `self.dependency(Module, **vars)` | `setup_dependencies()` | Deploy shared infra; outputs available immediately |
| `self.subject(**vars)` | `setup_subject()` | Deploy the module under test |

```python
def setup_dependencies(self):
    self.vpc = self.dependency(VPC,
        cidr="10.0.0.0/16",
        tags=self.tags,
    )
    self.eks = self.dependency(EKS,
        vpc_id=self.vpc.outputs.vpc_id,
        cluster_version="1.33",
    )

def setup_subject(self):
    self.bucket = self.subject(
        bucket_name="test",
        vpc_id=self.vpc.outputs.vpc_id,
    )
```

## Environment Variables

| Variable | Description |
|----------|-------------|
| `RUN_ID` | Unique test identifier (default: hostname prefix, max 6 chars) |
| `TESTMANAGER_MODE` | Mode: `incremental`, `full`, `destroy_subject`, or `destroy_all` (default: `full`) |
| `MODULE_VERSION` | Version of subject module |
| `MODULE_TRACK` | Track of subject module (e.g., `dev`, `stable`) |
| `SKIP_UPGRADE_TEST` | Skip upgrade testing: `true`/`1`/`yes`. Auto-detected from PR title `[skip-upgrade-test]` in GitHub/GitLab CI |
| `ALLOWED_DESTRUCTIVE_RESOURCES` | Comma-separated resource addresses allowed to be destroyed during upgrade (supports wildcards: `aws_iam_role.*`) |

> **Note:** CI workflows set `TESTMANAGER_MODE=incremental` automatically for draft PRs.

## Upgrade Testing

Full mode automatically tests upgrading from stable → current version:

1. Deploy stable version (using same `setup_subject()` config, with new variables auto-filtered)
2. Plan upgrade (checks for destructive changes)
3. Apply upgrade (with all variables, including new ones)
4. Run tests

The same `setup_subject()` configuration is used for both the stable and current versions. Variables that don't exist in the stable version are **automatically filtered out** during the stable deployment, then included when upgrading to current. This means you can add new required variables without any special handling in your test.

### New Variables

When you add a new required variable (e.g., `cluster_name`), just add it to `setup_subject()` as normal. The upgrade test will:
- **Deploy stable** without `cluster_name` (auto-filtered since stable doesn't have it)
- **Upgrade to current** with `cluster_name` included

No conditional logic needed in your test code.

### Breaking Changes

If a variable is renamed or removed, prefer maintaining backward compatibility in the module (e.g., keep the old variable as a deprecated alias with `coalesce()`) so that upgrade tests continue to pass.

When backward compatibility isn't possible (major version bump), skip the upgrade test by adding `[skip-upgrade-test]` to your PR title. This is detected automatically in GitHub Actions and GitLab CI.

You can also skip manually:

```bash
SKIP_UPGRADE_TEST=true python tests/test_create_destroy.py
```

## Cleanup

```bash
# Destroy subject only
TESTMANAGER_MODE=destroy_subject python tests/test_create_destroy.py

# Destroy subject and dependencies
TESTMANAGER_MODE=destroy_all python tests/test_create_destroy.py
```
