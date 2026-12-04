"""Minimal OpenAI-compatible fake provider for the container smoke.

Serves GET /v1/models and POST /v1/chat/completions on 127.0.0.1:12440,
answering every completion with a fixed streamed-free body. Fast by design —
the smoke asserts a completed envelope, not model behavior.
"""

import json
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT = 12440
REPLY = "smoke-ok"


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/v1/models":
            body = json.dumps(
                {"object": "list", "data": [{"id": "smoke", "object": "model", "owned_by": "fake"}]}
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()

    def do_POST(self):
        length = int(self.headers.get("Content-Length", 0))
        self.rfile.read(length)
        body = json.dumps(
            {
                "id": "smoke-1",
                "object": "chat.completion",
                "created": int(time.time()),
                "model": "smoke",
                "choices": [
                    {
                        "index": 0,
                        "finish_reason": "stop",
                        "message": {"role": "assistant", "content": REPLY},
                    }
                ],
                "usage": {"prompt_tokens": 5, "completion_tokens": 1, "total_tokens": 6},
            }
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    HTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
