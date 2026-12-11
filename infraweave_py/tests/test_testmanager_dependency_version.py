"""Regression tests for TestManager.dependency() version pinning in incremental mode."""

from unittest.mock import MagicMock

from fakes.module import FakeModule


def _mark_already_deployed(deployment, deployed_version, deployed_track):
    deployment.sync.return_value = True
    deployment.outputs = MagicMock(name="outputs")
    deployment.is_successful.return_value = True
    deployment.deployed_version = deployed_version
    deployment.deployed_track = deployed_track
    deployment.has_pending_changes.return_value = True


def test_exact_version_override_is_not_replaced_by_deployed_version(
    build_manager, monkeypatch
):
    manager = build_manager(FakeModule)
    pin = MagicMock(name="_set_deployment_version")
    monkeypatch.setattr(manager, "_set_deployment_version", pin)

    deployment = manager._create_deployment(
        name="x", namespace="ns", module_instance=FakeModule("1.0.0", "stable"), region="r"
    )
    _mark_already_deployed(deployment, "0.0.0-dev+old", "dev")

    manager.dependency(FakeModule, override_exact_version="0.0.0-dev+new", bucket_name="b")

    # Re-pinning to the deployed version would apply the caller's variables
    # against a schema they weren't written for.
    pin.assert_not_called()
    deployment.apply.assert_called_once()


def test_latest_track_dependency_is_pinned_to_deployed_version(
    build_manager, monkeypatch
):
    manager = build_manager(FakeModule)
    pin = MagicMock(name="_set_deployment_version")
    monkeypatch.setattr(manager, "_set_deployment_version", pin)

    deployment = manager._create_deployment(
        name="x", namespace="ns", module_instance=FakeModule("1.0.0", "stable"), region="r"
    )
    _mark_already_deployed(deployment, "0.9.0", "stable")

    manager.dependency(FakeModule, bucket_name="b")

    pin.assert_called_once_with(deployment, deployment.is_stack, "stable", "0.9.0")
