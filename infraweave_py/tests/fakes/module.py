"""Fake stand-in for a dynamically generated Module subclass (e.g. S3Bucket).

`_create_deployment()` in testmanager.py decides module= vs stack= by checking
`isinstance(instance.module, Stack)`; leaving `.module` as None here routes it
to `Deployment(module=...)`, matching a real Module wrapper.
"""

from .base import FakeVersionedResource


class FakeModule(FakeVersionedResource):
    CURRENT_VARS = ["bucket_name", "enable_acl"]
    OLD_VARS = ["bucket_name"]

    def __init__(self, version, track):
        super().__init__(version, track)
        self.module = None
