"""
TestManager - Base class for InfraWeave module integration tests.

Modes:
    - incremental: Draft PR / local dev - fast iteration, keep infra
    - full: Ready PR - upgrade test → fresh deploy → test → destroy
    - destroy_subject: Destroy subject only
    - destroy_all: Destroy subject and dependencies

Environment Variables:
    RUN_ID             - Unique identifier for test run (default: hostname prefix)
    TESTMANAGER_MODE   - Mode: "incremental", "full", "destroy_subject", or "destroy_all" (default: "full")
    ALLOWED_DESTRUCTIVE_RESOURCES - Comma-separated list of resource addresses (or glob patterns)
                      allowed to be destroyed/replaced during upgrade.
                      Exact: "aws_iam_role.this,module.x.aws_secret.v[0]"
                      Glob:  "aws_iam_role.*" or "*" (allow all)
    SKIP_UPGRADE_TEST  - Skip upgrade testing (set by CI from PR title containing
                         "[skip-upgrade-test]", or set manually: "true"/"1"/"yes")
Changes JSON:
    Resource changes JSON is written under $GITHUB_WORKSPACE/changes (changes/ in
    the cwd outside CI), for reuse in a later CI step/job (e.g. via
    actions/upload-artifact):
        changes/<test_file>/resource_changes.json  - one per test file
        changes/resource_changes.json              - overwritten by every test

Usage:
    from infraweave import TestManager
    from infraweave import S3Bucket, VPCLookUp

    class S3BucketTest(TestManager):
        subject_module = S3Bucket
        region = "us-west-2"

        def setup_dependencies(self):
            self.vpc = self.dependency(VPCLookUp)

        def setup_subject(self):
            self.bucket = self.subject(
                vpc_id=self.vpc.outputs.id,
                bucket_name=f"test-bucket-{self.run_id}",
            )

        def test_bucket_exists(self):
            s3.head_bucket(Bucket=self.bucket.outputs.bucket_name)

    if __name__ == "__main__":
        S3BucketTest().run()

Multiple Configurations:
    test_id is the class name lowercased.

    Class Name              → test_id          → Namespace
    S3BucketTest            → "s3buckettest"   → tests/s3bucket-s3buckettest
    S3BucketDefaultTest     → "s3bucketdefault" → tests/s3bucket-s3bucketdefault
    S3BucketVersionedTest   → "s3bucketversioned" → tests/s3bucket-s3bucketversioned

    class S3BucketDefaultTest(TestManager):
        subject_module = S3Bucket
        region = "us-west-2"

        def setup_subject(self):
            self.bucket = self.subject(bucket_name=f"test-default-{self.run_id}")

    class S3BucketVersionedTest(TestManager):
        subject_module = S3Bucket
        region = "us-west-2"

        def setup_subject(self):
            self.bucket = self.subject(
                bucket_name=f"test-versioned-{self.run_id}",
                versioning=True,
            )
"""

import functools
import inspect
import os
import sys
import socket
import warnings
from abc import ABC, abstractmethod
from typing import Type
from infraweave import Deployment, Stack

# Force all print statements to flush immediately (important for CI log visibility)
print = functools.partial(print, flush=True)

# Fixed name so downstream consumers can read the changed resources without knowing the test
RESOURCE_CHANGES_FILE_NAME = "resource_changes.json"


def _default_run_id() -> str:
    """Generate a default run ID from hostname."""
    hostname = socket.gethostname()
    # Take first 6 chars, lowercase, alphanumeric only
    return "".join(c for c in hostname.lower() if c.isalnum())[:6]


class TestManager(ABC):
    """
    Base class for module integration tests with smart lifecycle management.

    Modes (via TESTMANAGER_MODE env var, default: full):
        - incremental: Reuse deps, apply current, test, keep infra (draft PR)
        - full: Fresh deploy → test → upgrade → test → destroy (ready PR)
        - destroy_subject: Destroy subject only (keep dependencies)
        - destroy_all: Destroy subject and dependencies

    Subclass and implement:
        - setup_dependencies(): Shared infra (optional, reused across runs)
        - setup_subject(): The module under test
        - test_*(): Validation methods (auto-discovered)

    Available in tests:
        - self.run_id: Unique test run identifier
        - self.region: Region
        - self.mode: Current test mode
        - self.test_id: Test ID (auto-derived from class name, always set)
        - self.dependency(): Create and apply dependency (outputs available immediately)
        - self.subject(): Create subject deployment (recreated on full mode)

    Upgrade Testing:
        - By default, tests upgrade from latest stable → current version
        - Uses the same setup_subject() config for both stable and current
        - New variables not in stable are automatically filtered out during
          stable deployment, then included when upgrading to current
        - Skips automatically if no stable version exists yet
        - Skip via SKIP_UPGRADE_TEST=true or [skip-upgrade-test] in PR title
        - For breaking config changes (e.g., renamed/removed variables),
          maintain backward compat in the module or skip upgrade test

    Class Attributes:
        - subject_module: (Required) Module class being tested - determines namespace
        - stable_track: Track to use for upgrade testing (default: "stable")
        - region: AWS region to deploy to (required)

    Example:
        class S3BucketTest(TestManager):
            subject_module = S3Bucket  # Required!
            region = "us-west-2"       # Required!
            stable_track = "alpha"     # Optional, defaults to "stable"

    Example - Multiple Configurations (need a unique class name):
        class S3BucketDefaultTest(TestManager):
            subject_module = S3Bucket
            region = "us-west-2"

            def setup_subject(self):
                self.bucket = self.subject(bucket_name=f"test-default-{self.run_id}")

            def test_bucket_exists(self):
                s3.head_bucket(Bucket=self.bucket_name)

        class S3BucketVersionedTest(TestManager):
            subject_module = S3Bucket
            region = "us-west-2"

            def setup_subject(self):
                self.bucket = self.subject(
                    bucket_name=f"test-versioned-{self.run_id}",
                    versioning=True
                )

            def test_bucket_exists(self):
                s3.head_bucket(Bucket=self.bucket_name)
    """

    # Required: Override in subclass to specify the module being tested
    # This determines the namespace (tests/{module_name})
    subject_module: Type = None

    # Required: Override in subclass to specify the region
    region: str = None

    # Optional (deprecated): Backwards-compatible alias for predecessor_track.
    stable_track: str | None = None
    # Optional: Prefer TRACK_PRECEDENCE env var instead of overriding track_precedence in subclass.
    track_precedence: list[str] = ["stable", "alpha"]
    # Optional: Prefer PREDECESSOR_TRACK env var instead of overriding predecessor_track in subclass.
    predecessor_track: str = "stable"

    def __init_subclass__(cls, **kwargs):
        """Auto-register a test_ function for pytest discovery."""
        super().__init_subclass__(**kwargs)

        # Skip if abstract
        if ABC in cls.__bases__:
            return

        # Validate subject_module is set (catch errors early at class definition time)
        if cls.subject_module is None:
            import warnings

            warnings.warn(
                f"\n\n"
                f"  ⚠️  {cls.__name__} is missing required 'subject_module' attribute!\n"
                f"\n"
                f"  Add this to your test class:\n"
                f"\n"
                f"      class {cls.__name__}(TestManager):\n"
                f"          subject_module = YourModule  # ← Add this line\n"
                f'          region = "us-west-2"         # ← And this line\n'
                f"\n",
                stacklevel=2,
            )

        # Validate region is set (catch errors early at class definition time)
        if cls.region is None:
            import warnings

            warnings.warn(
                f"\n\n"
                f"  ⚠️  {cls.__name__} is missing required 'region' attribute!\n"
                f"\n"
                f"  Add this to your test class:\n"
                f"\n"
                f"      class {cls.__name__}(TestManager):\n"
                f"          subject_module = YourModule\n"
                f'          region = "us-west-2"  # ← Add this line\n'
                f"\n",
                stacklevel=2,
            )

        # Create test function and inject into the subclass's module
        def make_test(test_cls):
            def test_func():
                test_cls().run()

            return test_func

        # Get the module where the subclass is defined
        import inspect

        module = inspect.getmodule(cls)
        if module:
            func_name = f"test_{cls.__name__.lower().replace('test', '')}"
            setattr(module, func_name, make_test(cls))

        # Setup predecessor track
        cls.track_precedence = (
            [
                track.strip().lower()
                for track in os.environ.get("TRACK_PRECEDENCE").split(",")
                if track.strip()
            ]
            if os.environ.get("TRACK_PRECEDENCE")
            else cls.track_precedence
        )
        # Normalize track_precedence
        cls.track_precedence = [track.strip().lower() for track in cls.track_precedence if track.strip()]
        cls.predecessor_track = (
            os.environ.get("PREDECESSOR_TRACK") or cls.stable_track or cls.predecessor_track
        )
        # Normalize predecessor_track
        cls.predecessor_track = cls.predecessor_track.strip().lower()
        # If stable was used but not written in subclass
        cls.stable_track = cls.predecessor_track

    def __init__(self, region: str = None):
        # Use provided region or fall back to class attribute
        self.region = region or self.__class__.region

        # Validate subject_module is set
        if self.subject_module is None:
            raise TypeError(
                f"\n\n"
                f"  {self.__class__.__name__} is missing required 'subject_module' attribute!\n"
                f"\n"
                f"  Add this to your test class:\n"
                f"\n"
                f"      class {self.__class__.__name__}(TestManager):\n"
                f"          subject_module = YourModule  # ← Add this line\n"
                f'          region = "us-west-2"         # ← And this line\n'
                f"\n"
            )

        # Validate region is set
        if self.region is None:
            raise TypeError(
                f"\n\n"
                f"  {self.__class__.__name__} is missing required 'region' attribute!\n"
                f"\n"
                f"  Add this to your test class:\n"
                f"\n"
                f"      class {self.__class__.__name__}(TestManager):\n"
                f"          subject_module = YourModule\n"
                f'          region = "us-west-2"  # ← Add this line\n'
                f"\n"
            )

        # Environment config
        self.run_id = os.environ.get("RUN_ID") or _default_run_id()
        self.run_id = self.run_id[:6]  # Max 6 chars
        self.mode = self._detect_mode()
        self._allowed_destructive_resources = (
            self._parse_allowed_destructive_resources()
        )
        self._ci_platform = self._detect_ci_platform()
        self._cleanup_mode = False  # Set to True during cleanup to skip apply

        # Track deployments
        self._force_apply_dependencies = False  # Set when an ancestor is re-applied
        self._dependencies: list[Deployment] = []
        self._subject: Deployment = None  # Single subject under test
        self._subject_config: dict = None  # Store config for re-creation during upgrade
        self._module_counters: dict[str, int] = (
            {}
        )  # Track module usage for unique names

        # Derive test_id from class name (lowercased)
        self.test_id = self.__class__.__name__.lower()

        module_name = self.subject_module.__name__.lower()
        self._namespace = f"tests/{module_name}-{self.test_id}"
        self._subject_module_validated: bool = (
            False  # Track if subject() was called with correct module
        )

    def _create_deployment(
        self, name: str, namespace: str, module_instance, region: str
    ) -> Deployment:
        """Create a Deployment, passing stack= or module= based on the instance type."""
        is_stack = isinstance(getattr(module_instance, "module", None), Stack)
        reference_url = self._get_reference_url() or "python"
        if is_stack:
            return Deployment(
                name=name, namespace=namespace, stack=module_instance, region=region, reference=reference_url
            )
        else:
            return Deployment(
                name=name, namespace=namespace, module=module_instance, region=region, reference=reference_url
            )

    def _compute_subject_name(self) -> str:
        """Compute the deployment name for the subject under test.

        Pattern is always: test-{module}-{run_id}
        Uniqueness across configs is handled by the namespace, not the name.
        """
        module_name = self.subject_module.__name__.lower()
        return f"test-{module_name}-{self.run_id}"

    @staticmethod
    def _set_deployment_version(
        deployment: Deployment, is_stack: bool, track: str, version: str
    ) -> None:
        """Set the version on a deployment, dispatching to module or stack method."""
        if is_stack:
            deployment.set_stack_version(track, version)
        else:
            deployment.set_module_version(track, version)

    def _set_subject_version(self, track: str, version: str) -> None:
        """Set the version on the subject deployment, dispatching to the correct method."""
        self._set_deployment_version(
            self._subject, self._subject_is_stack, track, version
        )

    def _detect_ci_platform(self) -> str | None:
        """Detect which CI platform we're running on."""
        if os.environ.get("GITHUB_ACTIONS"):
            return "github"
        if os.environ.get("GITLAB_CI"):
            return "gitlab"
        return None

    def _get_pr_title(self) -> str | None:
        """Get the PR/MR title from CI environment variables.

        Supports:
            - GitHub Actions: reads from GITHUB_PR_TITLE env var
              (must be set in workflow: GITHUB_PR_TITLE: ${{ github.event.pull_request.title }})
            - GitLab CI: reads CI_MERGE_REQUEST_TITLE (available natively)

        Returns:
            PR title string, or None if not in a PR context.
        """
        if self._ci_platform == "github":
            return os.environ.get("GITHUB_PR_TITLE")
        elif self._ci_platform == "gitlab":
            return os.environ.get("CI_MERGE_REQUEST_TITLE")
        return None

    def _get_reference_url(self) -> str | None:
        """Get a reference URL, either from explicit env var or constructed from CI env.

        Priority:
            1. REF_URL env var
            2. Constructed from platform-specific env vars

        GitHub Actions construction:
            Requires GITHUB_SERVER_URL, GITHUB_REPOSITORY, and/or GITHUB_REF. GITHUB_REF can be refs/pull/<number>/merge.

        GitLab CI construction:
            Requires CI_PROJECT_URL and/or CI_MERGE_REQUEST_IID.

        Returns:
            Reference URL string, or None if it can't be created.
        """
        ref_url = os.environ.get("REF_URL")
        if ref_url:
            return ref_url

        if self._ci_platform == "github":
            server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
            repo = os.environ.get("GITHUB_REPOSITORY", "")
            ref_url = f"{server}/{repo}"
            github_ref = os.environ.get("GITHUB_REF", "")
            if github_ref.startswith("refs/pull/"):
                pr_number = github_ref.split("/")[2]
                ref_url = f"{ref_url}/pull/{pr_number}"
            return ref_url
        elif self._ci_platform == "gitlab":
            ref_url = os.environ.get("CI_PROJECT_URL")
            if not ref_url:
                return None
            mr_iid = os.environ.get("CI_MERGE_REQUEST_IID")
            if mr_iid:
                ref_url = f"{ref_url}/-/merge_requests/{mr_iid}"
            return ref_url
        return None

    def _group_start(self, title: str) -> None:
        """Start a collapsible group in CI logs (GitHub/GitLab)."""
        if self._ci_platform == "github":
            print(f"::group::{title}")
        elif self._ci_platform == "gitlab":
            # GitLab uses ANSI escape sequences for collapsible sections
            import time

            ts = int(time.time())
            # Create a valid section ID (alphanumeric and underscores only)
            section_id = "".join(c if c.isalnum() else "_" for c in title.lower())[:20]
            self._gitlab_section_id = section_id
            print(
                f"\033[0Ksection_start:{ts}:{section_id}[collapsed=true]\r\033[0K{title}"
            )
        else:
            # Not in CI - just print the title
            print(f"\n{title}")

    def _group_end(self) -> None:
        """End a collapsible group in CI logs (GitHub/GitLab)."""
        if self._ci_platform == "github":
            print("::endgroup::")
        elif self._ci_platform == "gitlab":
            import time

            ts = int(time.time())
            section_id = getattr(self, "_gitlab_section_id", "section")
            print(f"\033[0Ksection_end:{ts}:{section_id}\r\033[0K")

    def _detect_mode(self) -> str:
        """Get test mode from TESTMANAGER_MODE env var (default: full)."""
        return os.environ.get("TESTMANAGER_MODE", "full")

    def _parse_allowed_destructive_resources(self) -> set[str]:
        """
        Parse ALLOWED_DESTRUCTIVE_RESOURCES env var into a set of resource addresses.

        Format: Comma-separated list of Terraform resource addresses or glob patterns.

        Exact addresses (most common):
            "aws_iam_role.this"                                           - single resource
            "aws_iam_role.this,aws_s3_bucket.logs"                        - multiple resources
            "module.submodule.aws_secretsmanager_secret_version.v[0]"     - indexed resource
            'module.submodule.aws_lb_target_group_attachment.this["key"]' - keyed resource

        Glob patterns (for wildcards):
            "aws_iam_role.*"                            - any aws_iam_role resource
            "module.submodule.*"                        - any resource in the submodule module
            "module.*.aws_lb_target_group_attachment.*" - any target group attachment
            "*"                                         - allow ALL destructive changes

        Shell usage (use single quotes to preserve brackets and quotes):
            ALLOWED_DESTRUCTIVE_RESOURCES='aws_iam_role.this'
            ALLOWED_DESTRUCTIVE_RESOURCES='aws_iam_role.this,aws_s3_bucket.logs'
            ALLOWED_DESTRUCTIVE_RESOURCES='module.submodule.aws_lb_target_group_attachment.this["key1"],module.submodule.aws_lb_target_group_attachment.this["key2"]'
            ALLOWED_DESTRUCTIVE_RESOURCES='*'
        """
        value = os.environ.get("ALLOWED_DESTRUCTIVE_RESOURCES", "").strip()
        if not value:
            return set()
        return {addr.strip() for addr in value.split(",") if addr.strip()}

    # =========================================================================
    # Abstract methods - implement these
    # =========================================================================

    def setup_dependencies(self):
        """
        Deploy shared dependencies (VPC, KMS, etc.).

        Override to add dependencies. These are:
        - Deployed once and reused across runs
        - Never destroyed (unless TESTMANAGER_MODE=destroy_all)

        Example:
            def setup_dependencies(self):
                self.vpc = self.dependency(VPCLookUp)
                self.kms = self.dependency(KMSKey)
        """
        pass

    @abstractmethod
    def setup_subject(self):
        """
        Deploy the module under test.

        Use self.subject() to create the deployment.

        Example:
            def setup_subject(self):
                self.bucket = self.subject(S3Bucket, variables={
                    "vpc_id": self.vpc.outputs.id,
                    "bucket_name": f"test-bucket-{self.run_id}",
                })
        """
        pass

    def teardown(self):
        """
        Optional cleanup before destroy.

        Override to perform cleanup tasks like emptying S3 buckets,
        deleting data, etc.
        """
        pass

    def teardown_dependencies(self):
        """
        Optional cleanup before destroying dependencies.

        Override to perform cleanup tasks that must happen before
        dependencies can be destroyed, such as:
        - Emptying backup vaults
        - Deleting recovery points
        - Removing ENIs
        - Cleaning up resources created outside of Terraform

        Example:
            def teardown_dependencies(self):
                # Empty the backup vault before EKS can be destroyed
                backup = boto3.client("backup", region_name=self.region)
                vault_name = f"{self.cluster_name}-backup-vault"
                try:
                    recovery_points = backup.list_recovery_points_by_backup_vault(
                        BackupVaultName=vault_name
                    ).get("RecoveryPoints", [])
                    for rp in recovery_points:
                        backup.delete_recovery_point(
                            BackupVaultName=vault_name,
                            RecoveryPointArn=rp["RecoveryPointArn"]
                        )
                except Exception as e:
                    print(f"  [warn] Could not empty backup vault: {e}")
        """
        pass

    # =========================================================================
    # Deployment helpers
    # =========================================================================

    @staticmethod
    def _infer_track_from_version(version: str) -> str:
        """
        Infer the track from a semantic version string.

        Rules (matching Rust versioning.rs logic):
            - "1.2.3" → "stable" (no pre-release)
            - "0.0.36-dev+test.10" → "dev" (pre-release is "dev")
            - "0.0.1-alpha" → "alpha"
            - "0.0.1-beta" → "beta"
            - "0.0.1-rc.1" → "rc" (pre-release before any dots)

        Args:
            version: Semantic version string

        Returns:
            Track name (e.g. "stable", "dev", "alpha", "beta", "rc")
        """
        # Check for pre-release part (after hyphen, before plus)
        if "-" not in version:
            return "stable"

        # Extract pre-release part: between first hyphen and optional plus
        after_hyphen = version.split("-", 1)[1]
        pre_release = after_hyphen.split("+")[0]

        # Take the first segment before any dots (e.g., "dev" from "dev+test.10" or "rc" from "rc.1")
        track = pre_release.split(".")[0]
        return track if track else "stable"

    def dependency(
        self,
        module: Type,
        override_stable_track: str = None,
        override_predecessor_track: str = None,
        override_exact_version: str = None,
        **variables,
    ) -> Deployment:
        """
        Create and apply a dependency deployment (reused across runs).

        Uses the latest version from the specified track (defaults to predecessor_track).
        Dependencies are only destroyed when TESTMANAGER_MODE=destroy_all.
        Dependencies are applied immediately so their outputs are available for
        subsequent dependencies.

        Args:
            module: Module class (e.g. VPCLookUp)
            override_stable_track (deprecated): Version track to use. Use override_predecessor_track instead.
            override_predecessor_track: Version track to use (default: class's predecessor_track).
                                        Ignored if override_exact_version is provided (track is inferred).
            override_exact_version: Exact version to use (e.g. "0.0.0-dev+abcde12345").
                                    Track is auto-inferred from version string.
            **variables: Variables to set (e.g. vpc_id="vpc-123", name="my-name")

        Returns:
            Deployment object (already applied, outputs available)

        Examples:
            self.vpc = self.dependency(VPC, cidr="10.0.0.0/16")
            self.vpc = self.dependency(VPC, override_predecessor_track="beta", cidr="10.0.0.0/16")
            self.vpc = self.dependency(VPC, override_exact_version="1.2.3", cidr="10.0.0.0/16")  # track=stable
            self.vpc = self.dependency(VPC, override_exact_version="0.0.1-dev+abc", cidr="10.0.0.0/16")  # track=dev
            # vpc.outputs is available immediately:
            self.subnet = self.dependency(Subnet, vpc_id=self.vpc.outputs.id)
        """
        if override_stable_track is not None:
            warnings.warn(
                "The 'override_stable_track' argument is deprecated and will be removed in a future version. "
                "Please use 'override_predecessor_track' instead.",
                DeprecationWarning,
                stacklevel=2,
            )
            if override_predecessor_track is None:
                override_predecessor_track = override_stable_track
            else:
                raise ValueError(
                    "Cannot pass both 'override_predecessor_track' and deprecated 'override_stable_track'."
                )

        module_name = module.__name__.lower()

        # Auto-generate unique name with counter
        key = f"dep-{module_name}"
        self._module_counters[key] = self._module_counters.get(key, 0) + 1
        count = self._module_counters[key]
        suffix = f"-{count}" if count > 1 else ""
        deployment_name = f"dep-{module_name}{suffix}-{self.run_id}"

        # Determine module version: exact version or latest from track
        if override_exact_version:
            # Infer track from version string
            use_track = self._infer_track_from_version(override_exact_version)
            module_instance = module(version=override_exact_version, track=use_track)
        else:
            # Use specified track or fall back to class default
            use_track = override_predecessor_track or self.predecessor_track
            module_instance = module.get_latest_version(track=use_track)

        deployment = self._create_deployment(
            name=deployment_name,
            namespace=self._namespace,
            module_instance=module_instance,
            region=self.region,
        )

        deployment.set_variables(**variables)

        self._dependencies.append(deployment)
        dep_index = len(self._dependencies)

        # In cleanup mode, sync instead of apply (just get existing outputs)
        if self._cleanup_mode:
            synced = deployment.sync()
            if not synced:
                print(f"  -> [{dep_index}] {deployment.name}: not found")
                print(
                    f"\n  ⚠️  Dependency '{deployment.name}' was not found in "
                    f"namespace {self._namespace} ({self.region}).\n"
                    f"\n"
                    f"      It should still exist at this point — a missing dependency\n"
                    f"      means it was already removed, deleted manually, or never\n"
                    f"      deployed. If resources that depend on it still remain, it was\n"
                    f"      destroyed in the wrong order (before the things using it).\n"
                    f"\n"
                    f"      Its outputs are now unavailable, so any chained dependency or\n"
                    f"      teardown hook referencing them will fail with a 'NoneType'\n"
                    f"      AttributeError.\n"
                    f"\n"
                    f"      To recover, re-run the original test to set it up again, or\n"
                    f"      guard the access. If everything is already gone, there's\n"
                    f"      nothing left to clean up - you can just close the PR.\n"
                )
                return deployment

            if deployment.outputs is not None and deployment.is_successful():
                print(
                    f"  -> [{dep_index}] {deployment.name}: synced (already deployed)"
                )
                return deployment

            # Deployment exists but failed or outputs are missing
            # Re-apply to recover outputs needed for teardown
            print(
                f"  -> [{dep_index}] {deployment.name}: synced but not successful, re-applying..."
            )
            self._group_start(f"Re-apply dependency: {deployment.name}")
            try:
                result = deployment.apply()
                self._print_output(result)
                print(f"  -> [{dep_index}] {deployment.name}: recovered")
            except Exception as e:
                print(f"  -> [{dep_index}] {deployment.name}: re-apply failed: {e}")
                print(f"     (will attempt destroy anyway)")
            self._group_end()
            return deployment

        # Check if already deployed successfully (skip apply if so)
        needs_apply = self._force_apply_dependencies
        if (
            deployment.sync()
            and deployment.outputs is not None
            and deployment.is_successful()
        ):
            # Pin to the already-deployed version so dependencies never
            # accidentally upgrade when a newer "latest" is published.
            # An explicit override_exact_version always wins: the caller's
            # variables are written for that version, not the deployed one.
            deployed_v = deployment.deployed_version
            deployed_t = deployment.deployed_track
            if not override_exact_version and deployed_v and deployed_t:
                print(
                    f"  -> [{dep_index}] {deployment.name}: pinning to deployed version ({deployed_t} v{deployed_v})"
                )
                try:
                    self._set_deployment_version(
                        deployment, deployment.is_stack, deployed_t, deployed_v
                    )
                except Exception:
                    pass  # Version no longer exists — will compare with original

            if deployment.has_pending_changes():
                print(
                    f"  -> [{dep_index}] {deployment.name}: variables changed, re-applying..."
                )
                needs_apply = True
            elif self._force_apply_dependencies:
                print(
                    f"  -> [{dep_index}] {deployment.name}: ancestor changed, re-applying..."
                )
            else:
                print(
                    f"  -> [{dep_index}] {deployment.name}: already deployed (skipping apply)"
                )
                return deployment
        else:
            needs_apply = True

        # Apply immediately so outputs are available for subsequent dependencies
        self._group_start(f"Apply dependency [{dep_index}]: {deployment.name}")
        result = deployment.apply()
        self._print_output(result)
        self._group_end()
        print(f"  -> [{dep_index}] {deployment.name}: done")

        # An ancestor was (re-)applied — force all subsequent dependencies to re-apply
        self._force_apply_dependencies = True

        return deployment

    def subject(self, module: Type = None, **variables) -> Deployment:
        """
        Create the subject under test deployment.

        Uses MODULE_VERSION/MODULE_TRACK from environment.
        Will be recreated on full mode, kept on incremental.

        Note: Only one subject is allowed per test.

        Args:
            module: Module class (optional, defaults to subject_module)
            **variables: Variables to set (e.g. bucket_name="my-bucket", name="test")

        Returns:
            Deployment object

        Examples:
            # Simple - uses subject_module from class
            self.bucket = self.subject(bucket_name="test", force_destroy=True)

            # Explicit module (must match subject_module)
            self.bucket = self.subject(S3Bucket, bucket_name="test", force_destroy=True)
        """
        # Default to class subject_module if not specified
        if module is None:
            module = self.subject_module

        # Validate only one subject
        if self._subject_module_validated:
            raise ValueError(
                f"Only one subject is allowed per test. Already called subject() once."
            )

        # Validate module matches class attribute
        if module != self.subject_module:
            raise ValueError(
                f"subject() module must match class subject_module. "
                f"Expected {self.subject_module.__name__}, got {module.__name__}."
            )

        self._subject_module_validated = True

        deployment_name = self._compute_subject_name()

        version = os.environ.get("MODULE_VERSION", "0.0.0")
        track = os.environ.get("MODULE_TRACK", "dev")

        module_instance = module(version=version, track=track)
        deployment = self._create_deployment(
            name=deployment_name,
            namespace=self._namespace,
            module_instance=module_instance,
            region=self.region,
        )
        self._subject_is_stack = deployment.is_stack

        # Store config for re-creation during upgrade test.
        # module_instance is kept so its variable_names can be used to validate
        # variables against the current version's schema (see _apply_subject_version).
        self._subject_config = {
            "module": module,
            "module_instance": module_instance,
            "variables": variables,
            "name": deployment_name,
            "namespace": self._namespace,
        }

        deployment.set_variables(**variables)

        self._subject = deployment
        return deployment

    def _print_output(self, result) -> None:
        """Print the full output from a deployment result."""
        try:
            output = result.get_output()
            if output:
                print(output)
        except Exception:
            pass

    def _changes_dir(self) -> str:
        """
        Root directory the changes JSON is written to.

        Inside the CI workspace so a later step can upload it with a
        repo-relative path (actions/upload-artifact cannot pick up files
        outside the workspace by default).
        """
        return os.path.join(os.environ.get("GITHUB_WORKSPACE") or os.getcwd(), "changes")

    def _test_file_name(self) -> str:
        """Name (without extension) of the file this test class is defined in."""
        try:
            source_file = inspect.getfile(self.__class__)
        except (TypeError, OSError):
            return self.test_id
        return os.path.splitext(os.path.basename(source_file))[0] or self.test_id

    def _report_changes(self, plan_result) -> None:
        """
        Write changes json so a later CI step/job can reuse it
        (e.g. via actions/upload-artifact).

        Two copies are written, both verbatim:
            <changes_dir>/<test_file>/resource_changes.json - one per test file
            <changes_dir>/resource_changes.json             - overwritten by every test,
                                                              for the common case of a
                                                              single test per run
        """
        try:
            changes = plan_result.get_changes()
        except Exception:
            return

        changes_dir = self._changes_dir()
        changes_paths = [
            os.path.join(changes_dir, self._test_file_name(), RESOURCE_CHANGES_FILE_NAME),
            os.path.join(changes_dir, RESOURCE_CHANGES_FILE_NAME),
        ]
        for changes_path in changes_paths:
            os.makedirs(os.path.dirname(changes_path), exist_ok=True)
            with open(changes_path, "w") as f:
                f.write(changes)
            print(f"  -> Changes JSON written to {changes_path}")

    # =========================================================================
    # Test discovery
    # =========================================================================

    def _get_test_methods(self) -> list:
        """Find all methods starting with 'test_'."""
        tests = []
        for name in dir(self):
            if name.startswith("test_") and callable(getattr(self, name)):
                tests.append(getattr(self, name))
        return tests

    def _validate_subject(self):
        """Validate that subject() was called in setup_subject()."""
        if not self._subject_module_validated:
            raise ValueError(
                f"{self.__class__.__name__}.setup_subject() must call self.subject() "
                f"to create the module under test."
            )

    # =========================================================================
    # Lifecycle
    # =========================================================================

    def run(self):
        """Execute the test lifecycle based on mode."""
        self._print_header()

        if self.mode in ("destroy_subject", "destroy_all"):
            self._run_cleanup()
        elif self.mode == "incremental":
            self._run_incremental()
        elif self.mode == "full":
            self._run_full()
        else:
            print(f"Unknown mode: {self.mode}")
            sys.exit(1)

    def _run_incremental(self):
        """
        Incremental mode: Fast iteration for draft PRs.

        - Reuse existing dependencies
        - Apply current version
        - Run tests
        - Keep infrastructure for next run
        """
        version = os.environ.get("MODULE_VERSION", "0.0.0")
        track = os.environ.get("MODULE_TRACK", "dev")

        # --- Step 1: Dependencies ---
        print("=" * 60)
        print("  STEP 1: Deploy Dependencies")
        print("=" * 60)
        print("  Deploying shared infrastructure (reused across runs).")
        print("  These are NOT destroyed after tests complete.\n")
        self.setup_dependencies()
        print("\n  ✓ Dependencies ready\n")

        # --- Step 2: Deploy Subject ---
        print("=" * 60)
        print("  STEP 2: Deploy Subject")
        print("=" * 60)
        print(f"  Deploying the module under test ({track} v{version}).")
        print("  In incremental mode, existing deployment is updated in-place.\n")
        self.setup_subject()
        self._validate_subject()
        self._apply_subject()
        print("  ✓ Subject deployed\n")

        # --- Step 3: Run Tests ---
        print("=" * 60)
        print("  STEP 3: Run Tests")
        print("=" * 60)
        print("  Validating the deployment works as expected.\n")
        passed = self._run_tests()

        # --- Summary ---
        print("\n" + "=" * 60)
        print("  INCREMENTAL MODE COMPLETE")
        print("=" * 60)
        print(f"  ✓ {passed} test(s) passed")
        print(f"  ✓ Infrastructure kept for next run")
        print(f"\n  To clean up: TESTMANAGER_MODE=destroy_all")
        print("=" * 60 + "\n")

    def _run_full(self):
        """
        Full mode: Complete test for ready PRs.

        1. Deploy dependencies (reuse if exists)
        2. Upgrade test: stable → current → test (validates existing users)
        3. Fresh deploy: destroy → current → test (validates new users)
        4. Destroy subject (keep dependencies)
        """
        version = os.environ.get("MODULE_VERSION", "0.0.0")
        track = os.environ.get("MODULE_TRACK", "dev")

        # Track results for summary
        results = {
            "phase1_ran": False,
            "phase1_stable_version": None,
            "phase1_current_version": None,
            "phase1_tests_passed": 0,
            "phase1_skipped_reason": None,
            "phase2_ran": False,
            "phase2_version": None,
            "phase2_tests_passed": 0,
        }

        try:
            # --- Setup Dependencies ---
            print("=" * 60)
            print("  SETUP: Deploy Dependencies")
            print("=" * 60)
            print("  Deploying shared infrastructure (reused across runs).")
            print("  Dependencies are NOT destroyed after tests.\n")
            self.setup_dependencies()
            print("\n  ✓ Dependencies ready\n")

            # --- Phase 1: Upgrade Test ---
            should_upgrade, upgrade_reason, track_to_use = (
                self._should_run_upgrade_test()
            )
            if should_upgrade:
                print("\n" + "=" * 60)
                print("  PHASE 1: Upgrade Test")
                print("=" * 60)
                print(f"  Validates: Existing users can safely upgrade")
                print(f"")
                print(f"  This test simulates an existing deployment upgrading to")
                print(f"  the new version. We deploy the latest {track_to_use} version")
                print(f"  first, then upgrade to {track} v{version}.")
                print(f"")
                print(f"  Steps:")
                print(f"    1. Deploy {track_to_use} version (simulate existing user)")
                print(f"    2. Plan upgrade to current version")
                print(f"    3. Check for breaking changes")
                print(f"    4. Apply upgrade")
                print(f"    5. Run tests")
                print("=" * 60 + "\n")

                # Run teardown before destroying (e.g., empty S3 buckets)
                try:
                    self.teardown()
                except Exception as e:
                    print(f"  [warn] Teardown error: {e}")

                self._destroy_subject_if_exists()
                results["phase1_ran"] = True
                results["phase1_current_version"] = version
                results["phase1_tests_passed"] = self._run_upgrade_test(track_to_use)
                if self._subject:
                    results["phase1_predecessor_track"] = track_to_use
                    results["phase1_predecessor_version"] = getattr(
                        self, "_predecessor_version", "unknown"
                    )
                print("\n  ✓ Phase 1 complete: Upgrade path validated\n")
            else:
                print("\n" + "=" * 60)
                print("  PHASE 1: Upgrade Test - SKIPPED")
                print("=" * 60)
                print(f"  Reason: {upgrade_reason}")
                print(f"")
                print(
                    f"  This is expected for first releases or when no predecessor version exists"
                )
                print("=" * 60 + "\n")
                results["phase1_skipped_reason"] = upgrade_reason

            # --- Phase 2: Fresh Deploy ---
            print("\n" + "=" * 60)
            print("  PHASE 2: Fresh Deploy")
            print("=" * 60)
            print(f"  Validates: New users get a working deployment")
            print(f"")
            print(f"  This test simulates a brand new deployment. We destroy")
            print(f"  any existing subject and deploy {track} v{version} fresh.")
            print(f"")
            print(f"  Steps:")
            print(f"    1. Destroy existing subject (clean slate)")
            print(f"    2. Deploy current version")
            print(f"    3. Run tests")
            print("=" * 60 + "\n")

            # Run teardown before destroying (e.g., empty S3 buckets)
            try:
                self.teardown()
            except Exception as e:
                print(f"  [warn] Teardown error: {e}")

            self._destroy_subject_if_exists()
            self.setup_subject()
            self._validate_subject()
            self._apply_subject()
            results["phase2_ran"] = True
            results["phase2_version"] = os.environ.get("MODULE_VERSION", "0.0.0")
            # self._check_idempotency() # TODO
            results["phase2_tests_passed"] = self._run_tests()
            print("\n  ✓ Phase 2 complete: Fresh deployment validated\n")

            # Print summary
            self._print_test_summary(results)

            # Final cleanup - destroy subject (keep dependencies)
            print("\n[Teardown] Running teardown...")
            try:
                self.teardown()
            except Exception as e:
                print(f"  [warn] Teardown error: {e}")

            # Destroy subject - fail if this fails (resources leaked)
            failed = self._destroy_subject()
            if failed:
                raise RuntimeError(
                    f"Failed to destroy subject '{failed}' after tests passed.\n"
                    f"Resources may be leaked. Run cleanup manually."
                )

        except Exception:
            # On any failure, still try to cleanup
            print("\n[Teardown] Running teardown (after failure)...")
            try:
                self.teardown()
            except Exception as e:
                print(f"  [warn] Teardown error: {e}")

            # Try to destroy subject (best effort, don't mask original error)
            try:
                self._destroy_subject()
            except Exception as e:
                print(f"  [warn] Destroy error: {e}")

            raise

    def _should_run_upgrade_test(self) -> tuple[bool, str, str | None]:
        """Determine if upgrade test should run.

        Checks (in order):
            1. SKIP_UPGRADE_TEST env var (set manually or by CI)
            2. PR title contains [skip-upgrade-test] (auto-detected from CI env)
            3. Whether a stable version exists

        Returns:
            Tuple of (should_run, reason, track_to_use).
            If should_run is False, reason explains why and track_to_use is None.
        """
        # Check explicit env var
        if os.environ.get("SKIP_UPGRADE_TEST", "").lower() in ("true", "1", "yes"):
            return (False, "SKIP_UPGRADE_TEST is set (breaking change)", None)

        # Auto-detect from PR title in CI
        pr_title = self._get_pr_title()
        if pr_title and "[skip-upgrade-test]" in pr_title.lower():
            return (False, "PR title contains [skip-upgrade-test]", None)

        if self.predecessor_track not in self.track_precedence:
            return (
                False,
                f"Predecessor track '{self.predecessor_track}' not in precedence list '{self.track_precedence}'",
                None,
            )

        start_track = self.track_precedence.index(self.predecessor_track)
        for check_track in self.track_precedence[start_track:]:
            try:
                latest = self.subject_module.get_latest_version(track=check_track)
                return (True, f"Found {check_track} v{latest.version}", check_track)
            except Exception:
                print(f"No predecessor version found in {check_track}")
        return (False, f"No predecessor version exists (first release)", None)

    def _run_upgrade_test(self, track_to_use: str | None = None) -> int:
        """
        Run the upgrade test: predecessor → current.

        1. Setup subject with current config
        2. Deploy predecessor version (auto-filtering variables not in predecessor)
        3. Plan upgrade to current version (restoring all variables)
        4. Check for destructive changes (fail if not allowed)
        5. Apply upgrade to current version
        6. Run tests

        Returns:
            Number of tests passed

        Note: We don't destroy between phases - we test in-place upgrade.
              Variables not in the predecessor schema are automatically stripped
              during predecessor deploy and restored for the upgrade.
        """
        # Step 1: Setup subject
        print("-" * 60)
        print("  Step 1/5: Setup subject configuration")
        print("-" * 60)
        print("  Using current setup_subject() config for predecessor version.\n")
        self._subject = None
        self._subject_config = None
        self._subject_module_validated = False
        self.setup_subject()
        self._validate_subject()
        print("  ✓ Subject configured\n")

        # Step 2: Deploy predecessor version
        print("-" * 60)
        print("  Step 2/5: Deploy predecessor version")
        print("-" * 60)
        print(f"  Simulating an existing user's deployment ({track_to_use} track).\n")
        predecessor_version = self._apply_subject_version(track_to_use)
        self._predecessor_version = predecessor_version
        print(f"\n  ✓ Predecessor v{predecessor_version} deployed\n")

        # Step 3-4: Plan and apply upgrade
        print("-" * 60)
        print("  Step 3/5: Plan upgrade & check for breaking changes")
        print("-" * 60)
        print("  Checking what changes will occur during upgrade.\n")
        self._plan_and_apply_upgrade()
        print("\n  ✓ Upgrade applied\n")

        # Step 5: Run tests
        print("-" * 60)
        print("  Step 5/5: Run tests on upgraded deployment")
        print("-" * 60)
        print("  Verifying the upgraded deployment still works.\n")
        return self._run_tests()

    def _plan_and_apply_upgrade(self):
        """
        Plan the upgrade, check for destructive changes, and apply if safe.

        Behavior:
        - No breaking changes: Apply upgrade
        - Breaking changes (all allowed): Apply upgrade with warning
        - Breaking changes (some not allowed): Fail with error listing unallowed resources
        """
        # Set version to current and restore all variables
        version = os.environ.get("MODULE_VERSION")
        track = os.environ.get("MODULE_TRACK")
        self._set_subject_version(track, version)
        version_info = f"{track} v{version}"

        # Restore full variables (stable deploy may have filtered some out)
        all_variables = self._subject_config.get("variables", {})
        self._subject.set_variables(**all_variables)

        # Run plan
        self._group_start(f"Plan upgrade: {self._subject.name} ({version_info})")
        plan_result = self._subject.plan()
        self._print_output(plan_result)
        self._group_end()
        self._report_changes(plan_result)

        # Log ALLOWED_DESTRUCTIVE_RESOURCES if set
        if self._allowed_destructive_resources:
            print(
                f"\n  ALLOWED_DESTRUCTIVE_RESOURCES is set with {len(self._allowed_destructive_resources)} pattern(s):"
            )
            for pattern in sorted(self._allowed_destructive_resources):
                print(f"    - {pattern}")

        # Check for destructive changes
        if plan_result.has_destructive_changes():
            destructive = plan_result.get_destructive_changes()

            # Check which are allowed vs not allowed
            allowed, not_allowed = self._categorize_destructive_changes(destructive)

            print(f"\n  ⚠️  BREAKING CHANGE DETECTED!")
            print(
                f"  Found {len(destructive)} resource(s) to be destroyed or replaced:\n"
            )

            for address, action in destructive:
                if address in allowed:
                    print(f"    ⏭ {action}: {address}")
                    print(f"       └─ skipped: matched ALLOWED_DESTRUCTIVE_RESOURCES")
                else:
                    print(f"    ✗ {action}: {address}")

            if not_allowed:
                print(
                    f"\n  {len(not_allowed)} resource(s) are not in ALLOWED_DESTRUCTIVE_RESOURCES."
                )
                print("\n  To allow these breaking changes, set:")
                escaped = ",".join(sorted(not_allowed))
                print(f"    ALLOWED_DESTRUCTIVE_RESOURCES='{escaped}'")
                print("\n  Don't forget to:")
                print("    • Document migration steps in CHANGELOG")
                print("    • Bump the major version number\n")
                raise RuntimeError(
                    f"Upgrade would destroy/replace {len(not_allowed)} unallowed resource(s). "
                    f"Add them to ALLOWED_DESTRUCTIVE_RESOURCES if intentional."
                )
            else:
                print(
                    f"\n  -> All {len(allowed)} destructive change(s) are explicitly allowed via ALLOWED_DESTRUCTIVE_RESOURCES"
                )
                print("  -> Proceeding with upgrade...")
        else:
            print("  -> No destructive changes detected")
            if self._allowed_destructive_resources:
                print(
                    "     (ALLOWED_DESTRUCTIVE_RESOURCES was set but no destructive changes found in plan)"
                )

        print("  -> Applying upgrade...")

        # Apply the upgrade
        self._group_start(f"Apply upgrade: {self._subject.name} ({version_info})")
        result = self._subject.apply()
        self._print_output(result)
        self._group_end()
        print(f"  -> {self._subject.name} ({version_info}): done")

    def _categorize_destructive_changes(
        self, destructive: list[tuple[str, str]]
    ) -> tuple[set[str], set[str]]:
        """
        Categorize destructive changes into allowed and not allowed.

        Returns (allowed_addresses, not_allowed_addresses).

        Matching strategy:
        1. Exact set lookup for literal addresses (O(1), handles [] and " correctly)
        2. Glob matching (fnmatch) only for patterns containing * or ?

        Examples:
            Exact:  "aws_s3_bucket.this"                                matches "aws_s3_bucket.this"
            Exact:  "module.x.aws_secret.v[0]"                          matches "module.x.aws_secret.v[0]"
            Exact:  'module.submodule.aws_lb_tg.this["key1"]'           matches 'module.submodule.aws_lb_tg.this["key1"]'
            Glob:   "aws_iam_role.*"                                    matches "aws_iam_role.this", "aws_iam_role.admin"
            Glob:   "module.submodule.*"                                matches any resource in module.submodule
            Glob:   "*"                                                 matches everything
        """
        import fnmatch

        allowed = set()
        not_allowed = set()

        # Separate exact addresses from glob patterns (containing * or ?)
        glob_patterns = {
            p for p in self._allowed_destructive_resources if "*" in p or "?" in p
        }
        exact_addresses = self._allowed_destructive_resources - glob_patterns

        for address, _action in destructive:
            if address in exact_addresses:
                allowed.add(address)
            elif any(fnmatch.fnmatch(address, p) for p in glob_patterns):
                allowed.add(address)
            else:
                not_allowed.add(address)

        return allowed, not_allowed

    def _run_cleanup(self):
        """
        Cleanup mode: Destroy deployments.

        Creates deployment objects with correct names, syncs to get outputs,
        then destroys. Uses _compute_subject_name() for consistent naming.

        Exits with error code if any destroy fails.
        """
        subject_name = self._compute_subject_name()

        # Track failed deployment name (if any)
        failed_deployment: str | None = None

        # Set cleanup mode so dependency() syncs instead of applying
        self._cleanup_mode = True

        # --- Step 1: Sync Dependencies ---
        print("=" * 60)
        print("  STEP 1: Sync Dependencies")
        print("=" * 60)
        print("  Syncing existing dependencies to get outputs.")
        print("  (Needed for teardown hooks that may reference outputs.)\n")
        self.setup_dependencies()
        print("\n  ✓ Dependencies synced\n")

        # Construct subject directly - we know the naming pattern
        # Try predecessor_track first, fall back to dev, then use env version
        try:
            module_instance = self.subject_module.get_latest_version(
                track=self.predecessor_track
            )
        except Exception:
            try:
                module_instance = self.subject_module.get_latest_version(track="dev")
            except Exception:
                version = os.environ.get("MODULE_VERSION", "0.0.0")
                track = os.environ.get("MODULE_TRACK", "dev")
                module_instance = self.subject_module(version=version, track=track)

        self._subject = self._create_deployment(
            name=subject_name,
            namespace=self._namespace,
            module_instance=module_instance,
            region=self.region,
        )

        # --- Step 2: Run Teardown ---
        print("=" * 60)
        print("  STEP 2: Run Teardown Hooks")
        print("=" * 60)
        print("  Running cleanup tasks before destroy (e.g., empty S3 buckets,")
        print("  delete backup recovery points, remove ENIs).\n")
        try:
            self.teardown()
            print("  ✓ Teardown complete\n")
        except Exception as e:
            print(f"  [warn] Teardown error: {e}")
            print("  (Continuing with destroy anyway...)\n")

        # --- Step 3: Destroy Subject ---
        print("=" * 60)
        print("  STEP 3: Destroy Subject")
        print("=" * 60)
        print(f"  Destroying the test subject: {subject_name}\n")
        failed_deployment = self._destroy_subject()

        # --- Step 4: Destroy Dependencies (if destroy_all) ---
        if failed_deployment:
            print("\n" + "=" * 60)
            print("  STEP 4: Destroy Dependencies - SKIPPED")
            print("=" * 60)
            print("  Skipping because subject destroy failed.")
            print("  Fix the subject issue first.\n")
        elif self.mode == "destroy_all":
            print("\n" + "=" * 60)
            print("  STEP 4: Destroy Dependencies")
            print("=" * 60)
            print("  Destroying shared infrastructure in reverse order.\n")

            # Run teardown_dependencies first
            print("  Running teardown_dependencies hooks...")
            try:
                self.teardown_dependencies()
                print("  ✓ Teardown dependencies complete\n")
            except Exception as e:
                print(f"  [warn] Teardown dependencies error: {e}")
                print("  (Continuing with destroy anyway...)\n")

            failed_deployment = self._destroy_dependencies()
        else:
            print("\n" + "=" * 60)
            print("  STEP 4: Destroy Dependencies - SKIPPED")
            print("=" * 60)
            print("  Mode is 'destroy_subject' - keeping dependencies for reuse.")
            print("  Use TESTMANAGER_MODE=destroy_all to destroy everything.\n")

        # Report final status
        self._print_cleanup_summary(failed_deployment)

    def _print_cleanup_summary(self, failed_deployment: str | None):
        """Print cleanup summary and exit with appropriate code."""
        module_name = self.subject_module.__name__

        print("\n")
        print("#" * 60)
        print("#" + " " * 58 + "#")

        if failed_deployment:
            print("#" + "          CLEANUP - FAILED".center(58) + "#")
            print("#" + " " * 58 + "#")
            print("#" * 60)
            print(f"")
            print(f"  Module:  {module_name}")
            print(f"  Run ID:  {self.run_id}")
            print(f"  Region:  {self.region}")
            print(f"  Mode:    {self.mode}")
            print(f"")
            print("=" * 60)
            print(f"")
            print(f"  RESULT:  ✗ CLEANUP FAILED")
            print(f"")
            print(f"  Failed to destroy: {failed_deployment}")
            print(f"")
            print(f"  Next steps:")
            print(f"    1. Check the logs above for error details")
            print(f"    2. Fix the issue (e.g., delete orphaned resources)")
            print(f"    3. Re-run: TESTMANAGER_MODE={self.mode}")
            print(f"")
            print("#" * 60)
            print()
            sys.exit(1)
        else:
            print("#" + "          CLEANUP - SUMMARY".center(58) + "#")
            print("#" + " " * 58 + "#")
            print("#" * 60)
            print(f"")
            print(f"  Module:  {module_name}")
            print(f"  Run ID:  {self.run_id}")
            print(f"  Region:  {self.region}")
            print(f"  Mode:    {self.mode}")
            print(f"")
            print("=" * 60)
            print(f"")
            print(f"  RESULT:  ✓ CLEANUP SUCCESSFUL")
            print(f"")
            print(f"  What was destroyed:")
            print(f"    ✓ Test subject")
            if self.mode == "destroy_all":
                print(f"    ✓ All dependencies")
            else:
                print(f"    ⊘ Dependencies kept (use TESTMANAGER_MODE=destroy_all)")
            print(f"")
            print("#" * 60)
            print()

    # =========================================================================
    # Apply helpers
    # =========================================================================

    def _apply_subject(self):
        """Apply the subject under test."""
        print(f"[Subject] Applying {self._subject.name}...")
        self._group_start(f"Apply: {self._subject.name}")
        result = self._subject.apply()
        self._print_output(result)
        self._group_end()
        print(f"  -> {self._subject.name}: done\n")

    def _apply_subject_version(self, track_to_use: str | None = None) -> str:
        """Apply subject from a track or env.

        For track versions, automatically filters out variables that don't exist
        in the track version's schema. This handles the common case where new
        required variables are added in the current version — they get stripped
        when deploying track version, then included when upgrading to current.

        A variable that isn't recognized by either the predecessor track's schema
        or the current version's schema is not "new in current version" - it's an
        unknown/misspelled variable, so it's reported as an error instead of being
        silently dropped. This is checked before anything is deployed - including
        the predecessor/stable version - so a bad variable name fails fast instead
        of surfacing only after infra has already been torn down or redeployed.

        Args:
            track_to_use: Optional track to use when applying a subject (upgrade test)

        Returns:
            Version string that was applied (e.g., "1.2.3")

        Raises:
            ValueError: If a provided variable doesn't exist in the predecessor
                track's schema nor in the current version's schema.
        """
        module_cls = self._subject_config["module"]

        if track_to_use:
            # Get latest version from track_to_use
            latest = module_cls.get_latest_version(track=track_to_use)

            # Validate variable names against the union of both schemas before
            # doing anything else - before pinning the subject to the predecessor
            # version, clearing/setting variables, or applying.
            track_var_names = set(latest.variable_names)
            all_variables = self._subject_config.get("variables", {})
            current_var_names = set(
                self._subject_config["module_instance"].variable_names
            )
            unknown = set(all_variables.keys()) - (track_var_names | current_var_names)
            if unknown:
                raise ValueError(
                    f"Unknown variable(s) passed to subject(): {sorted(unknown)}. "
                    f"Not found in {track_to_use} v{latest.version}'s schema "
                    f"({sorted(track_var_names)}) nor in the current version's "
                    f"schema ({sorted(current_var_names)})."
                )

            self._set_subject_version(track_to_use, latest.version)
            version_info = f"{track_to_use} v{latest.version}"
            applied_version = latest.version

            # Filter variables: only pass variables that track_to_use knows about
            filtered_variables = {
                k: v for k, v in all_variables.items() if k in track_var_names
            }
            skipped = set(all_variables.keys()) - track_var_names
            if skipped:
                print(
                    f"  -> Filtering {len(skipped)} variable(s) not in {track_to_use} v{latest.version}:"
                )
                for var_name in sorted(skipped):
                    print(f"     - {var_name} (new in current version)")

            # Clear existing variables first (set_variables merges, so stale keys would persist)
            self._subject.clear_variables()
            self._subject.set_variables(**filtered_variables)
        else:
            # Use current (from env) — restore all variables
            version = os.environ.get("MODULE_VERSION")
            track = os.environ.get("MODULE_TRACK")
            self._set_subject_version(track, version)
            version_info = f"current v{version}"
            applied_version = version

            # Restore full variables for current version
            all_variables = self._subject_config.get("variables", {})
            self._subject.set_variables(**all_variables)

        self._group_start(f"Apply: {self._subject.name} ({version_info})")
        result = self._subject.apply()
        self._print_output(result)
        self._group_end()
        print(f"  -> {self._subject.name} ({version_info}): done")

        return applied_version

    # =========================================================================
    # Destroy helpers
    # =========================================================================

    def _destroy_subject_if_exists(self):
        """Destroy existing subject for fresh deploy.

        Raises:
            RuntimeError: If the subject exists but destroy fails.
        """
        subject_name = self._compute_subject_name()

        print(f"[Destroy] Checking if {subject_name} exists...")
        self._group_start(f"Destroying existing subject: {subject_name}")

        # Get a module version for the Deployment object
        # Try predecessor_track first, fall back to dev track, or use env version
        try:
            module_instance = self.subject_module.get_latest_version(
                track=self.predecessor_track
            )
        except Exception:
            # No stable version - try dev track or use current version from env
            try:
                module_instance = self.subject_module.get_latest_version(track="dev")
            except Exception:
                # Use version from environment (for destroy, version doesn't matter much)
                version = os.environ.get("MODULE_VERSION", "0.0.0")
                track = os.environ.get("MODULE_TRACK", "dev")
                module_instance = self.subject_module(version=version, track=track)

        subject_dep = self._create_deployment(
            name=subject_name,
            namespace=self._namespace,
            module_instance=module_instance,
            region=self.region,
        )

        # Check if deployment exists
        if not subject_dep.sync():
            self._group_end()
            print(f"  -> {subject_name}: not found (nothing to destroy)")
            # Clear any existing subject/config
            self._subject = None
            self._subject_config = None
            self._subject_module_validated = False
            return

        # Deployment exists - destroy it
        print(f"  -> {subject_name}: exists, destroying...")
        try:
            result = subject_dep.destroy()
            self._print_output(result)
        except Exception as e:
            self._group_end()
            raise RuntimeError(
                f"Failed to destroy existing subject '{subject_name}': {e}\n"
                f"You may need to run teardown() manually or fix the issue before retrying."
            ) from e

        self._group_end()
        print(f"  -> {subject_name}: destroyed")

        # Clear any existing subject/config
        self._subject = None
        self._subject_config = None
        self._subject_module_validated = False

    def _destroy_subject(self) -> str | None:
        """Destroy the subject deployment.

        Returns:
            Name of subject if destroy failed, None if successful or no subject.
        """
        if not self._subject:
            return None
        self._group_start(f"Destroying subject: {self._subject.name}")
        failed = None

        # Check if deployment exists before destroying
        if not self._subject.sync():
            print(f"  -> {self._subject.name}: already destroyed (not found)")
            self._group_end()
            return None

        try:
            result = self._subject.destroy()
            self._print_output(result)
            print(f"  -> {self._subject.name}: destroyed")
        except Exception as e:
            print(f"  [fail] {self._subject.name}: {e}")
            failed = self._subject.name
        self._group_end()
        return failed

    def _destroy_dependencies(self) -> str | None:
        """Destroy all dependency deployments in reverse order.

        Stops immediately on first failure since dependencies form a chain -
        if EKS fails to destroy, VPC will also fail (subnets still in use).

        Returns:
            Name of the deployment that failed, or None if all succeeded.
        """
        if not self._dependencies:
            return None

        self._group_start(f"Destroying {len(self._dependencies)} dependency(ies)")

        for dep in reversed(self._dependencies):
            print(f"  -> {dep.name}")

            # Check if deployment exists before destroying
            if not dep.sync():
                print(f"     ✓ already destroyed (not found)")
                continue

            try:
                dep.destroy()
                print(f"     ✓ destroyed")
            except Exception as e:
                print(f"     ✗ FAILED: {e}")
                print(
                    f"\n  Halting - remaining dependencies likely depend on {dep.name}"
                )
                self._group_end()
                return dep.name

        self._group_end()
        return None

    # =========================================================================
    # Validation helpers
    # =========================================================================

    def _check_idempotency(self):
        """Verify 2nd apply produces no changes."""
        print("[Idempotency] Checking for no-op on 2nd apply...")
        # TODO: Use plan() to check for any changes
        print(f"  {self._subject.name}: idempotent")

    # =========================================================================
    # Test runner
    # =========================================================================

    def _run_tests(self) -> int:
        """Discover and run all test methods.

        Returns:
            Number of tests passed
        """
        tests = self._get_test_methods()
        print(f"\n[Test] Running {len(tests)} test(s)...\n")

        failed = []
        passed = 0
        for test in tests:
            test_name = test.__name__
            try:
                test()
                print(f"  [pass] {test_name}")
                passed += 1
            except AssertionError as e:
                print(f"  [fail] {test_name}: {e}")
                failed.append((test_name, e))
            except Exception as e:
                print(f"  [fail] {test_name}: {e}")
                failed.append((test_name, e))

        if failed:
            print(f"\n[Test] {len(failed)} test(s) failed!")
            for name, err in failed:
                print(f"  - {name}: {err}")
            sys.exit(1)
        else:
            print(f"\n[Test] All {len(tests)} test(s) passed!")

        return passed

    def _print_header(self):
        """Print test run header."""
        module_name = self.subject_module.__name__
        version = os.environ.get("MODULE_VERSION", "0.0.0")
        track = os.environ.get("MODULE_TRACK", "dev")

        print(f"\n{'=' * 60}")
        print(f"  TestManager - {module_name} ({self.test_id})")
        print(f"{'=' * 60}")
        print(f"  Module:  {module_name} ({track} v{version})")
        print(f"  Test ID: {self.test_id}")
        print(f"  Run ID:  {self.run_id}")
        print(f"  Region:  {self.region}")
        print(f"  Mode:    {self.mode}")
        print(f"-" * 60)

        # Explain what the mode does
        if self.mode == "incremental":
            print(f"  Intent:  Fast iteration for draft PRs")
            print(f"           - Reuse existing dependencies")
            print(f"           - Apply current version")
            print(f"           - Run tests")
            print(f"           - Keep infrastructure for next run")
        elif self.mode == "full":
            print(f"  Intent:  Complete test suite for ready PRs")
            print(f"           Phase 1: Upgrade test (predecessor → current)")
            print(f"           Phase 2: Fresh deploy (destroy → current)")
            print(f"           Then:    Cleanup (destroy subject)")
        elif self.mode == "destroy_subject":
            print(f"  Intent:  Destroy test subject only")
            print(f"           - Keep dependencies for reuse")
        elif self.mode == "destroy_all":
            print(f"  Intent:  Destroy all test resources")
            print(f"           - Destroy subject first")
            print(f"           - Then destroy dependencies")

        if self._allowed_destructive_resources:
            print(f"-" * 60)
            resources = ", ".join(sorted(self._allowed_destructive_resources))
            print(f"  Allowed destructive changes: {resources}")
        print(f"{'=' * 60}\n")

    def _print_test_summary(self, results: dict):
        """Print a summary of all test phases."""
        module_name = self.subject_module.__name__
        track = os.environ.get("MODULE_TRACK", "dev")

        print("\n")
        print("#" * 60)
        print("#" + " " * 58 + "#")
        print("#" + "          FULL TEST SUITE - SUMMARY".center(58) + "#")
        print("#" + " " * 58 + "#")
        print("#" * 60)
        print(f"")
        print(f"  Module:  {module_name}")
        print(f"  Track:   {track}")
        print(f"  Run ID:  {self.run_id}")
        print(f"  Region:  {self.region}")
        print(f"")
        print("=" * 60)

        total_tests = 0

        # Phase 1: Upgrade Test
        print(f"")
        print(f"  PHASE 1: Upgrade Test")
        print(f"  " + "-" * 40)
        if results["phase1_ran"]:
            predecessor_t = results.get("phase1_predecessor_track", "?")
            predecessor_v = results.get("phase1_predecessor_version", "?")
            current_v = results.get("phase1_current_version", "?")
            tests = results.get("phase1_tests_passed", 0)
            total_tests += tests
            print(f"  Status:    ✓ PASSED")
            print(
                f"  Versions:  {predecessor_t} v{predecessor_v} → {track} v{current_v}"
            )
            print(f"  Tests:     {tests} passed")
            print(f"  Validates: Existing users can upgrade without breaking")
        else:
            skip_reason = results.get("phase1_skipped_reason", "Unknown reason")
            print(f"  Status:    ⊘ SKIPPED")
            print(f"  Reason:    {skip_reason}")

        # Phase 2: Fresh Deploy
        print(f"")
        print(f"  PHASE 2: Fresh Deploy")
        print(f"  " + "-" * 40)
        if results["phase2_ran"]:
            version = results.get("phase2_version", "?")
            tests = results.get("phase2_tests_passed", 0)
            total_tests += tests
            print(f"  Status:    ✓ PASSED")
            print(f"  Version:   {track} v{version}")
            print(f"  Tests:     {tests} passed")
            print(f"  Validates: New users get a working deployment")
        else:
            print(f"  Status:    ⊘ SKIPPED")

        print(f"")
        print("=" * 60)
        print(f"")
        print(f"  RESULT:  ✓ ALL TESTS PASSED")
        print(f"  Total:   {total_tests} test(s) across all phases")
        print(f"")
        print(f"  What was validated:")
        if results["phase1_ran"]:
            print(f"    ✓ Existing deployments can upgrade safely")
        print(f"    ✓ Fresh deployments work correctly")
        print(f"")
        print("#" * 60)
        print()
