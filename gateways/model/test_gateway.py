import hashlib
import hmac
import http.client
import json
import os
import secrets
import socket
import socketserver
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler
from pathlib import Path


class Broker(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, content, kind="application/json"):
        encoded = content.encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(encoded)))
        self.send_header("Content-Type", kind)
        self.end_headers()
        self.wfile.write(encoded)

    def do_POST(self):
        assert self.headers.get("Authorization") == "Bearer " + service
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        calls.append(self.path)
        if self.path == "/v1/inference/exchange":
            if body != {"route": route, "harness_id": placement, "proof": signed, "model": model}:
                self.reply(403, "refused")
                return
            self.reply(
                200,
                json.dumps(
                    {"session_id": session, "ticket": ticket, "request_number": count, "request_limit": 1}
                ),
            )
            return
        assert self.path == "/v1/inference/" + route
        assert self.headers.get("X-Agent-Plane-Ticket") == ticket
        assert body["model"] == model and body["stream"] is True
        assert body["messages"][-1]["content"] in ("test", [{"type": "text", "text": "test"}])
        content = ""
        if route == "chat/completions":
            for delta, reason in [({"role": "assistant", "content": "AP_READY"}, None), ({}, "stop")]:
                event = {
                    "id": "fixture",
                    "object": "chat.completion.chunk",
                    "model": model,
                    "created": 1,
                    "choices": [{"index": 0, "delta": delta, "finish_reason": reason}],
                }
                content += "data: " + json.dumps(event) + "\n\n"
            content += "data: [DONE]\n\n"
        else:
            events = [
                ("message_start", {"message": {"id": "msg_test", "type": "message", "model": model,
                 "role": "assistant", "content": [], "usage": {"input_tokens": 1, "output_tokens": 0}}}),
                ("content_block_start", {"index": 0, "content_block": {"type": "text", "text": ""}}),
                ("content_block_delta", {"index": 0, "delta": {"type": "text_delta", "text": "AP_READY"}}),
                ("content_block_stop", {"index": 0}),
                ("message_delta", {"delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
                ("message_stop", {}),
            ]
            for name, data in events:
                content += f'event: {name}\ndata: {json.dumps({"type": name, **data})}\n\n'
        self.reply(200, content, "text/event-stream")


def request(path, token, body=None):
    conn = http.client.HTTPConnection("localhost", timeout=12)
    conn.sock = socket.socket(socket.AF_UNIX)
    conn.sock.settimeout(12)
    conn.sock.connect(str(base / "gateway.sock"))
    headers = {"Authorization": "Bearer " + token, "Content-Type": "application/json"}
    conn.request("GET" if body is None else "POST", path, None if body is None else json.dumps(body), headers)
    reply = conn.getresponse()
    data = reply.read()
    conn.close()
    assert not any(value.encode() in data for value in [service, signed, ticket])
    return reply.status, data


if __name__ == "__main__":
    service, ticket = secrets.token_hex(32), secrets.token_hex(32)
    placement, session = secrets.token_hex(16), secrets.token_hex(16)
    signed = "invalid"
    with tempfile.TemporaryDirectory(dir="/tmp") as root:
        base = Path(root)
        config = base / "config"
        config.mkdir()
        (config / "gateway.token").write_text(service)
        server = socketserver.ThreadingUnixStreamServer(root + "/broker.sock", Broker)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        machine = subprocess.Popen(
            [
                os.environ["AP_SMOLVM"], "machine", "run", "--image", os.environ["MODEL_IMAGE"],
                "--cpus", "1", "--mem", "768", "--storage", "2", "--overlay", "2", "--timeout", "95s",
                "--volume", str(config) + ":/config:ro", "--mount-socket", root + "/broker.sock:/tmp/broker.sock",
                "--expose-socket", "/tmp/gateway.sock:" + root + "/gateway.sock", "--", "/app/gateway",
            ],
            env={"HOME": root, "PATH": "/usr/bin:/bin"},
        )
        try:
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline:
                assert machine.poll() is None, "gateway exited"
                try:
                    if request("/health", service)[0] == 204:
                        break
                except (OSError, http.client.HTTPException):
                    pass
                time.sleep(0.2)
            else:
                raise TimeoutError("gateway readiness")
            assert request("/health", ticket)[0] == 401
            assert request("/providers", service)[0] == 404
            for route, model in [("chat/completions", "fixture"), ("messages", "claude-sonnet-4-6")]:
                path = f"/v1/harnesses/{placement}/{route}"
                nonce = secrets.token_hex(16)
                issued = str(int(time.time()))
                message = "\n".join(["ap-model-request-v1", placement, route, model, issued, nonce])
                digest = hmac.new(secrets.token_bytes(32), message.encode(), hashlib.sha256).hexdigest()
                signed = f"v1.{issued}.{nonce}.{digest}"
                body = {"model": model, "stream": True, "messages": [{"role": "user", "content": "test"}], "max_tokens": 50}
                calls = []
                count = 1
                assert request(path, service, body)[0] == 401 and not calls
                assert request(path, signed, {**body, "model": "other"})[0] == 403
                status, data = request(path, signed, body)
                print(route, status, calls, flush=True)
                assert status == 200 and b"AP_READY" in data
                assert calls[-1] == "/v1/inference/" + route
                count = 2
                assert request(path, signed, body)[0] == 429
                assert calls.count("/v1/inference/" + route) == 1
        finally:
            server.shutdown()
            server.server_close()
            if machine.poll() is None:
                machine.terminate()
                machine.wait(timeout=15)
