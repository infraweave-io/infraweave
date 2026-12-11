"""Regression tests for TestManager._apply_subject_version() variable validation."""

from unittest.mock import MagicMock

import pytest

from fakes.module import FakeModule
from fakes.stack import FakeStack

# Parametrize over both Module- and Stack-shaped subjects: the variable
# validation logic in _apply_subject_version() doesn't care which one it is.
SUBJECT_CLASSES = [FakeModule, FakeStack]


@pytest.mark.parametrize("subject_cls", SUBJECT_CLASSES)
def test_unknown_variable_raises_before_predecessor_is_deployed(
    build_manager, monkeypatch, subject_cls
):
    manager = build_manager(subject_cls)
    manager.subject(**{subject_cls.CURRENT_VARS[0]: "value", "typo_var": "oops"})

    # Spy on the predecessor version-pin/deploy steps that happen after the
    # schema lookup, to prove the check fires before any of them run.
    monkeypatch.setattr(
        manager, "_set_subject_version", MagicMock(name="_set_subject_version")
    )

    with pytest.raises(ValueError, match="typo_var"):
        manager._apply_subject_version(track_to_use="stable")

    manager._set_subject_version.assert_not_called()
    manager._subject.clear_variables.assert_not_called()
    manager._subject.apply.assert_not_called()


@pytest.mark.parametrize("subject_cls", SUBJECT_CLASSES)
def test_variable_missing_from_predecessor_but_known_to_current_is_filtered(
    build_manager, subject_cls
):
    # enable_acl/instance_type is CURRENT_VARS[1]: present in the current
    # version's schema but absent from OLD_VARS (the predecessor track).
    new_var = subject_cls.CURRENT_VARS[1]
    shared_var = subject_cls.OLD_VARS[0]

    manager = build_manager(subject_cls)
    manager.subject(**{shared_var: "value", new_var: True})

    manager._apply_subject_version(track_to_use="stable")

    # Legitimately new in current - filtered out (not passed to the
    # predecessor deploy) rather than raising. The last call is the
    # predecessor deploy made by _apply_subject_version (the first call
    # comes from subject() itself).
    manager._subject.set_variables.assert_called_with(**{shared_var: "value"})


@pytest.mark.parametrize("subject_cls", SUBJECT_CLASSES)
def test_variable_known_to_both_versions_passes_through(build_manager, subject_cls):
    shared_var = subject_cls.OLD_VARS[0]

    manager = build_manager(subject_cls)
    manager.subject(**{shared_var: "value"})

    manager._apply_subject_version(track_to_use="stable")

    # No filtering happens; the last call is still the predecessor deploy
    # made by _apply_subject_version.
    manager._subject.set_variables.assert_called_with(**{shared_var: "value"})


def test_variable_missing_from_current_but_known_to_predecessor_is_kept(
    build_manager,
):
    """A variable removed in the current version but still present in the
    predecessor's schema is valid (e.g. deploying the old version as-is) and
    must not be rejected just because it's absent from the current schema.
    """

    class ModuleWithRemovedVar(FakeModule):
        CURRENT_VARS = ["bucket_name"]
        OLD_VARS = ["bucket_name", "legacy_flag"]

    manager = build_manager(ModuleWithRemovedVar)
    manager.subject(bucket_name="test-bucket", legacy_flag=True)

    manager._apply_subject_version(track_to_use="stable")

    manager._subject.set_variables.assert_called_with(
        bucket_name="test-bucket", legacy_flag=True
    )
