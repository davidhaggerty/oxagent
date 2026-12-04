#!/usr/bin/env python3
"""OpenAI-compatible stub chat-completions server for gateway e2e tests.

Serves `POST /v1/chat/completions` in whichever encoding the request asks
for: `"stream": true` gets SSE frames, otherwise one JSON chat.completion
body. Behavior is keyed by the request `model` name so each e2e scenario
selects its script by picking an agent profile; no request ordering needs to
be coordinated with the driver:

- `e2e-ok`            one content message, finish stop, usage block.
- `e2e-exec`          first call emits a `process_exec` tool call
                      (`touch e2e-approval-marker.txt`); the call after the
                      tool result returns final content.
- `e2e-question`      first call emits a `question` tool call; the call after
                      the tool result returns final content.
- `e2e-429-once`      the first request answers 429 + `Retry-After: 1`, every
                      later request behaves like `e2e-ok`.
- `e2e-429-always`    every request answers 429 + `Retry-After: 1` (the run
                      must terminate through the retry ladder).
- `e2e-decode-drop`   the first request gets a truncated body (SSE cut
                      mid-frame, or JSON cut mid-object) with a hard socket
                      close; later requests behave like `e2e-ok`.

Stdlib only; no auth. `GET /healthz` answers 200 for boot probing.
"""

import argparse
import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

EXEC_TOOL_CALL = {
    "id": "call_e2e_exec",
    "type": "function",
    "name": "process_exec",
    "arguments": json.dumps({"command": "touch e2e-approval-marker.txt"}),
}

QUESTION_TOOL_CALL = {
    "id": "call_e2e_question",
    "type": "function",
    "name": "question",
    "arguments": json.dumps({"question": "What is the answer?"}),
}


class StubState:
    def __init__(self):
        self.lock = threading.Lock()
        self.request_counts = {}

    def next_request_number(self, model):
        with self.lock:
            self.request_counts[model] = self.request_counts.get(model, 0) + 1
            return self.request_counts[model]


STATE = StubState()


def usage_block():
    return {
        "prompt_tokens": 12,
        "completion_tokens": 4,
        "total_tokens": 16,
    }


def request_has_tool_result(body):
    return any(message.get("role") == "tool" for message in body.get("messages", []))


def sse_chunk(model, delta=None, finish_reason=None, usage=None):
    frame = {
        "id": "chatcmpl-e2e",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": model,
        "choices": [
            {
                "index": 0,
                "delta": delta if delta is not None else {},
                "finish_reason": finish_reason,
            }
        ],
    }
    if usage is not None:
        frame["usage"] = usage
    return "data: " + json.dumps(frame) + "\n\n"


def plain_completion(model, content=None, tool_call=None, finish_reason="stop"):
    message = {"role": "assistant", "content": content}
    if tool_call is not None:
        message["tool_calls"] = [
            {
                "id": tool_call["id"],
                "type": "function",
                "function": {
                    "name": tool_call["name"],
                    "arguments": tool_call["arguments"],
                },
            }
        ]
    return {
        "id": "chatcmpl-e2e",
        "object": "chat.completion",
        "created": 1,
        "model": model,
        "choices": [
            {
                "index": 0,
                "message": message,
                "finish_reason": finish_reason,
            }
        ],
        "usage": usage_block(),
    }


class Script:
    """One behavior rendered for either wire encoding."""

    def __init__(self, content="e2e done", tool_call=None, finish_reason=None):
        self.content = content
        self.tool_call = tool_call
        self.finish_reason = finish_reason or ("tool_calls" if tool_call else "stop")

    def render_stream(self, model):
        frames = [sse_chunk(model, {"role": "assistant", "content": ""})]
        if self.tool_call is not None:
            frames.append(
                sse_chunk(
                    model,
                    {
                        "tool_calls": [
                            {
                                "index": 0,
                                "id": self.tool_call["id"],
                                "type": "function",
                                "function": {
                                    "name": self.tool_call["name"],
                                    "arguments": self.tool_call["arguments"],
                                },
                            }
                        ]
                    },
                )
            )
        elif self.content:
            frames.append(sse_chunk(model, {"content": self.content}))
        frames.append(
            sse_chunk(model, finish_reason=self.finish_reason, usage=usage_block())
        )
        frames.append("data: [DONE]\n\n")
        return "".join(frames)

    def render_plain(self, model):
        body = plain_completion(
            model,
            content=self.content,
            tool_call=self.tool_call,
            finish_reason=self.finish_reason,
        )
        return json.dumps(body).encode()


SCRIPTS = {
    "e2e-ok": Script(),
    "e2e-exec": Script(tool_call=EXEC_TOOL_CALL),
    "e2e-question": Script(tool_call=QUESTION_TOOL_CALL),
    "e2e-429-once": Script(),
    "e2e-429-always": Script(),
    "e2e-decode-drop": Script(),
}


class StubHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        pass

    def do_GET(self):
        if self.path == "/healthz":
            self._respond_bytes(200, b"ok", content_type="text/plain")
            return
        self._respond_bytes(404, b"not found", content_type="text/plain")

    def do_POST(self):
        if self.path != "/v1/chat/completions":
            self._respond_bytes(404, b"not found", content_type="text/plain")
            return
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length) if length else b"{}"
        try:
            body = json.loads(raw)
        except json.JSONDecodeError:
            self._respond_bytes(400, b"bad json", content_type="application/json")
            return
        model = body.get("model", "e2e-ok")
        streaming = bool(body.get("stream"))
        request_number = STATE.next_request_number(model)

        if model == "e2e-429-once" and request_number == 1:
            self._respond_rate_limited()
            return
        if model == "e2e-429-always":
            self._respond_rate_limited()
            return
        if model == "e2e-decode-drop" and request_number == 1:
            self._respond_truncated(streaming)
            return

        script = SCRIPTS.get(model, SCRIPTS["e2e-ok"])
        if script.tool_call is not None and request_has_tool_result(body):
            script = SCRIPTS["e2e-ok"]
        if streaming:
            self._respond_sse(script.render_stream(model))
        else:
            self._respond_bytes(
                200, script.render_plain(model), content_type="application/json"
            )

    def _respond_rate_limited(self):
        self.send_response(429)
        self.send_header("Retry-After", "1")
        self.send_header("Content-Type", "application/json")
        payload = json.dumps(
            {
                "error": {
                    "message": "e2e stub rate limit",
                    "type": "rate_limit_error",
                }
            }
        ).encode()
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def _respond_truncated(self, streaming):
        # Declare more body bytes than are ever written, then close the
        # socket: the client's transport read fails mid-body ("error decoding
        # response body" / stream read failure), which is the recoverable
        # signature — a close-delimited short body would be a legal EOF and
        # only a parse error.
        self.send_response(200)
        self.send_header(
            "Content-Type", "text/event-stream" if streaming else "application/json"
        )
        self.send_header("Content-Length", "400")
        self.end_headers()
        if streaming:
            partial = 'data: {"choices":[{"index":0,"delta":{"content":"par'
        else:
            partial = '{"id": "chatcmpl-e2e", "choices": [{"index": 0, "mess'
        self.wfile.write(partial.encode())
        self.wfile.flush()
        self.close_connection = True

    def _respond_sse(self, payload):
        encoded = payload.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)

    def _respond_bytes(self, status, payload, content_type):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=0)
    arguments = parser.parse_args()
    server = ThreadingHTTPServer(("127.0.0.1", arguments.port), StubHandler)
    # Tell the driver which port the kernel handed out.
    print(server.server_address[1], flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
