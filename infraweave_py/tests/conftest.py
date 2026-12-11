"""Shared fixtures for testing infraweave_py's pure-Python TestManager logic
without a maturin build or any real cloud/network access.
"""

import importlib.util
import sys
import types
from pathlib import Path
from unittest.mock import MagicMock

import pytest

from fakes.infraweave_stub import StackMarker


@pytest.fixture
def testmanager_module():
    """Load testmanager.py with the compiled `infraweave` extension stubbed out.

    testmanager.py does `from infraweave import Deployment, Stack`. The real
    infraweave package's __init__.py imports the compiled Rust extension
    (infraweave.infraweave), which requires a maturin build and isn't available
    in a plain Python test environment. We inject a fake `infraweave` module
    into sys.modules and load testmanager.py directly from its file path,
    bypassing the package's __init__.py entirely.

    `infraweave.Stack` is set to the same StackMarker class used by
    fakes/stack.py, so `isinstance(instance.module, Stack)` in
    testmanager.py's `_create_deployment()` correctly identifies fake stacks.
    """
    module_name = "infraweave"
    previous = sys.modules.get(module_name)

    deployment_instance = MagicMock(name="DeploymentInstance")

    def _record_is_stack(**kwargs):
        deployment_instance.is_stack = "stack" in kwargs
        return deployment_instance

    fake_infraweave = types.ModuleType(module_name)
    fake_infraweave.Deployment = MagicMock(
        name="Deployment", side_effect=_record_is_stack
    )
    fake_infraweave.Stack = StackMarker
    sys.modules[module_name] = fake_infraweave

    testmanager_path = (
        Path(__file__).resolve().parents[1] / "infraweave" / "testmanager.py"
    )
    spec = importlib.util.spec_from_file_location(
        "testmanager_under_test", testmanager_path
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)

    try:
        yield module
    finally:
        if previous is not None:
            sys.modules[module_name] = previous
        else:
            sys.modules.pop(module_name, None)


@pytest.fixture
def build_manager(testmanager_module):
    """Factory fixture: build_manager(SubjectModuleCls) -> TestManager instance.

    Creates a minimal concrete TestManager subclass wrapping the given fake
    module/stack class (see tests/fakes/), with setup_subject() left as a
    no-op so tests can drive subject()/_apply_subject_version() directly.
    """

    def _build(subject_module_cls, **class_kwargs):
        class _FakeManager(testmanager_module.TestManager):
            subject_module = subject_module_cls
            region = "us-east-1"

            def setup_subject(self):
                pass

        for key, value in class_kwargs.items():
            setattr(_FakeManager, key, value)

        # TestManager.__init_subclass__ auto-injects a pytest-discoverable
        # `test_<name>` function into the module where the subclass is
        # defined (this fixture's module), so it can run as a standalone
        # script outside pytest. Remove it here to avoid pytest collecting
        # and running a full TestManager lifecycle as a spurious extra test.
        injected_name = f"test_{_FakeManager.__name__.lower().replace('test', '')}"
        globals().pop(injected_name, None)

        return _FakeManager()

    return _build
