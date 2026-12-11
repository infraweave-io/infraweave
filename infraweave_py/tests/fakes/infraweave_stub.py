"""Marker types used to stand in for the compiled `infraweave` extension.

testmanager.py does `from infraweave import Deployment, Stack` and later
checks `isinstance(module_instance.module, Stack)` in `_create_deployment()`
to decide whether to build `Deployment(module=...)` or `Deployment(stack=...)`.
To make that isinstance check behave correctly for fakes/stack.py, both the
injected `infraweave` module (see conftest.py) and the fakes must share this
exact `StackMarker` class.
"""


class StackMarker:
    """Stand-in for infraweave.Stack, used only for isinstance checks."""
