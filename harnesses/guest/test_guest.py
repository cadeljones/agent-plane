import json
import os
import select
import socket
import socketserver
import subprocess
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler
from pathlib import Path


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        if self.server.server_address.endswith("/sandbox.sock"):
            assert self.path == "/v1/tools"
            assert self.headers["Authorization"] == f"Bearer {token}"
            assert body == {"tool": "read", "arguments": {"path": "README"}}, body
            tools.append(body)
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(
                json.dumps({"exit_code": 0, "stdout": "FROM_REMOTE_GUEST", "stderr": ""}).encode()
            )
            return

        assert token not in json.dumps(body)
        assert body["stream"] is True
        history = json.dumps(body["messages"])
        first = "FROM_REMOTE_GUEST" not in history
        if not first:
            assert tools
        calls.append(self.path)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def send(obj, event=""):
            prefix = f"event: {event}\n" if event else ""
            self.wfile.write(f"{prefix}data: {json.dumps(obj)}\n\n".encode())

        if harness == "pi":
            assert self.path == "/v1/chat/completions"
            assert not self.headers.get("Authorization")
            delta = {"role": "assistant"}
            if first:
                delta["tool_calls"] = [
                    {
                        "index": 0,
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "read", "arguments": json.dumps({"path": "README"})},
                    }
                ]
            else:
                delta["content"] = "GUEST_ACCEPTED"
            for value, reason in [(delta, None), ({}, "tool_calls" if first else "stop")]:
                send(
                    {
                        "id": "fixture",
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": "fixture",
                        "choices": [{"index": 0, "delta": value, "finish_reason": reason}],
                        "usage": {"prompt_tokens": 20, "completion_tokens": 10, "total_tokens": 30},
                    }
                )
            self.wfile.write(b"data: [DONE]\n\n")
        else:
            assert self.path.split("?")[0] == "/v1/messages"
            assert self.headers.get("x-api-key") == "local-bridge-placeholder"

            def emit(event, **fields):
                send({"type": event, **fields}, event)

            emit(
                "message_start",
                message={
                    "id": "msg_fixture",
                    "type": "message",
                    "role": "assistant",
                    "model": body["model"],
                    "content": [],
                    "stop_reason": None,
                    "usage": {"input_tokens": 20, "output_tokens": 0},
                },
            )
            block = (
                {"type": "tool_use", "name": "mcp__sandbox__read", "id": "toolu_01", "input": {}}
                if first
                else {"type": "text", "text": ""}
            )
            emit("content_block_start", index=0, content_block=block)
            delta = (
                {"type": "input_json_delta", "partial_json": json.dumps({"path": "README"})}
                if first
                else {"type": "text_delta", "text": "GUEST_ACCEPTED"}
            )
            emit("content_block_delta", index=0, delta=delta)
            emit("content_block_stop", index=0)
            emit(
                "message_delta",
                delta={"stop_reason": "tool_use" if first else "end_turn", "stop_sequence": None},
                usage={"output_tokens": 10},
            )
            emit("message_stop")


if __name__ == "__main__":
    for harness, interface in (("pi", "tui"), ("pi", "rpc"), ("claude", "stream-json")):
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="aph-") as root:
            base = Path(root)
            token = uuid.uuid4().hex
            calls, tools = [], []
            for folder in ("data", "config", "engine"):
                (base / folder).mkdir(mode=0o700)
            config = {
                "session_id": str(uuid.uuid4()),
                "model_id": "fixture" if harness == "pi" else "claude-sonnet-4-6",
                "model_url": "http://127.0.0.1:18267" + ("/v1" if harness == "pi" else ""),
                "sandbox": True,
            }
            (base / "config/session.json").write_text(json.dumps(config))
            (base / "config/session.token").write_text(token)
            args = [
                os.environ["VM"],
                "machine",
                "run",
                "--state-dir",
                root + "/engine",
                "--image",
                os.environ[harness.upper() + "_IMAGE"],
                "--mem",
                "1536",
                "--cpus",
                "1",
                "--storage",
                "2",
                "--overlay",
                "2",
                "--timeout",
                "70s",
                "--user",
                "0",
                "-i",
                "-v",
                os.environ["BOOT"] + ":/boot-ap:ro",
                "-v",
                root + "/config:/config:ro",
                "-v",
                root + "/data:/data:rw",
            ]
            control = socket.socket(socket.AF_UNIX)
            control.bind(root + "/control.sock")
            control.listen()
            control.settimeout(60)
            args.extend(["--mount-socket", root + "/control.sock:/run/agent-plane/control.sock"])
            servers = []
            for dep in ("model", "sandbox"):
                endpoint = root + "/" + dep + ".sock"
                server = socketserver.ThreadingUnixStreamServer(endpoint, Model)
                servers.append(server)
                threading.Thread(target=server.serve_forever, daemon=True).start()
                args.extend(["--mount-socket", endpoint + ":/run/agent-plane/" + dep + ".sock"])
            if interface == "tui":
                args.append("-t")
            args.extend(["--", "/boot-ap/ap-harness-guest", harness, interface])
            child = subprocess.Popen(
                args,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                env={"HOME": root, "PATH": "/usr/bin:/bin"},
                text=True,
            )
            ready, _ = control.accept()
            assert ready.recv(1) == b"\x01"
            if interface == "tui":
                try:
                    child.stdin.write("read README\r")
                    child.stdin.flush()
                    output = bytearray()
                    deadline = time.monotonic() + 20
                    while b"GUEST_ACCEPTED" not in output:
                        left = deadline - time.monotonic()
                        assert left > 0 and select.select([child.stdout], [], [], left)[0], (
                            "Pi did not accept input at readiness"
                        )
                        chunk = os.read(child.stdout.fileno(), 32768)
                        assert chunk and len(output) < 1024 * 1024
                        output.extend(chunk)
                    reply = output.decode(errors="replace")
                finally:
                    ready.sendall(b"\x00")
                    child.wait(timeout=20)
            elif harness == "pi":
                child.stdin.write(json.dumps({"type": "prompt", "message": "read README"}) + "\n")
                child.stdin.flush()
                reply = ""
                for line in child.stdout:
                    event = json.loads(line)
                    if event["type"] == "agent_end":
                        reply = json.dumps(event["messages"][-1])
                        break
                child.stdin.close()
            else:
                reply = child.communicate("read README", timeout=90)[0]
            code = child.wait(timeout=20)
            ready.close()
            control.close()
            print(harness, interface, code, calls, len(tools), flush=True)
            assert (
                code == 0 and "GUEST_ACCEPTED" in reply and len(tools) == 1 and len(calls) == 2
            ), "unexpected hosted tool round trip"
            for server in servers:
                server.shutdown()
                server.server_close()
