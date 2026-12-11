"""Shared base for fake Module/Stack-like resources used in TestManager tests.

Mirrors the interface TestManager relies on for a subject_module class (e.g. a
dynamically generated S3Bucket or WebsiteRunner wrapper): it can be
instantiated with (version, track), exposes `.variable_names` for the schema
of that version, and has a `get_latest_version(track)` classmethod for
looking up a predecessor/stable version.

Subclasses set CURRENT_VARS (schema of the version under test) and OLD_VARS
(schema of the predecessor/stable version being upgraded from), and set
`self.module` in `__init__` to whatever `_create_deployment()` needs to see to
route to `Deployment(module=...)` vs `Deployment(stack=...)` (see
fakes/module.py and fakes/stack.py).
"""


class FakeVersionedResource:
    CURRENT_VARS: list[str] = []
    OLD_VARS: list[str] = []
    OLD_VERSION = "1.0.0"

    def __init__(self, version, track):
        self.version = version
        self.track = track
        self.variable_names = list(self.CURRENT_VARS)

    @classmethod
    def get_latest_version(cls, track):
        # Goes through the real __init__ (via cls(...), not __new__) so
        # subclasses' module-routing setup runs the same way it would for a
        # freshly constructed instance.
        old = cls(version=cls.OLD_VERSION, track=track)
        old.variable_names = list(cls.OLD_VARS)
        return old
