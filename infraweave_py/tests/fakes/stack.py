"""Fake stand-in for a dynamically generated Stack subclass (e.g. WebsiteRunner).

`_create_deployment()` in testmanager.py routes to `Deployment(stack=...)`
when `isinstance(instance.module, Stack)` is true, so `.module` is set to a
`StackMarker` instance here to match a real Stack wrapper's shape.
"""

from .base import FakeVersionedResource
from .infraweave_stub import StackMarker


class FakeStack(FakeVersionedResource):
    CURRENT_VARS = ["domain_name", "instance_type"]
    OLD_VARS = ["domain_name"]

    def __init__(self, version, track):
        super().__init__(version, track)
        self.module = StackMarker()
