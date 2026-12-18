"""Serves function_app.handler at /api/api, the route the Azure Functions
host gave it, so the test image needs only Python."""
import logging
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from function_app import handler
from http_func import HttpRequest

ROUTE = "/api/api"


class RequestHandler(BaseHTTPRequestHandler):
    def _dispatch(self):
        if self.path.split("?", 1)[0] != ROUTE:
            self.send_error(404)
            return
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        response = handler(HttpRequest(self.command, body))
        self.send_response(response.status_code)
        self.send_header("Content-Type", response.mimetype)
        self.send_header("Content-Length", str(len(response.body)))
        self.end_headers()
        self.wfile.write(response.body)

    do_GET = _dispatch
    do_POST = _dispatch

    def log_message(self, format, *args):
        logging.info("%s - %s", self.address_string(), format % args)


def main():
    logging.basicConfig(level=logging.INFO)
    port = int(os.environ.get("PORT", "80"))
    logging.info("Test API listening on 0.0.0.0:%d%s", port, ROUTE)
    ThreadingHTTPServer(("0.0.0.0", port), RequestHandler).serve_forever()


if __name__ == "__main__":
    main()
