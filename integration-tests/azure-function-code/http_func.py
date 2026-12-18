"""The subset of azure.functions that function_app.py uses.

The test API used to run on the Azure Functions host, whose images are
amd64-only. server.py serves it with the standard library instead; these
types keep the handlers' signatures unchanged.
"""
import json


class HttpRequest:
    def __init__(self, method: str, body: bytes):
        self.method = method
        self._body = body

    def get_body(self) -> bytes:
        return self._body

    def get_json(self):
        # Like azure.functions: an empty or malformed body raises ValueError.
        try:
            return json.loads(self._body)
        except (json.JSONDecodeError, UnicodeDecodeError) as e:
            raise ValueError("HTTP request does not contain valid JSON data") from e


class HttpResponse:
    def __init__(self, body=b"", status_code: int = 200, mimetype: str = "text/plain"):
        self.body = body.encode("utf-8") if isinstance(body, str) else body
        self.status_code = status_code
        self.mimetype = mimetype
