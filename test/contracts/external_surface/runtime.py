"""Exercise the signed runtime API and the local process driver's real stdio.

As a non-root user with Python 3 and cryptography, from the repository root:
    cargo build --locked -p ap-runtime
    python3 test/contracts/external_surface/runtime.py -v
"""
from base64 import urlsafe_b64encode
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import secrets
import signal
import socket
import subprocess
import tempfile
import time
import unittest

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
from cryptography.hazmat.primitives.ciphers.aead import AESGCM


def encode(data):
    return urlsafe_b64encode(data).rstrip(b"=").decode()


def uid():
    return secrets.token_hex(16)


class ExternalSurface(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="ap-contract-")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.disks = self.root / "disks"
        self.disks.mkdir()
        self.token = secrets.token_hex(32)
        self.key = Ed25519PrivateKey.generate()
        (self.root / "broker.pem").write_bytes(self.key.public_key().public_bytes(
            Encoding.PEM, PublicFormat.SubjectPublicKeyInfo))
        (self.root / "provisioner.token").write_text(self.token)
        self.driver = Path(__file__).resolve().with_name("local_process.py")
        (self.root / "runtime.json").write_text(json.dumps({
            "host_id": "contract", "surface_driver": str(self.driver)
        }))
        self.start()

    def start(self):
        self.process = subprocess.Popen(["target/debug/ap-runtime", self.root])
        self.addCleanup(self.stop, self.process)
        for _ in range(100):
            self.assertIsNone(self.process.poll())
            try:
                with socket.socket(socket.AF_UNIX) as client:
                    client.connect(str(self.root / "runtime.sock"))
                return
            except (FileNotFoundError, ConnectionRefusedError):
                time.sleep(.05)
        self.fail("runtime startup timeout")

    @staticmethod
    def stop(proc):
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)

    def call(self, path, body=None, *, finalizing=False, route="sandboxes", expected=200):
        conn = HTTPConnection("localhost")
        conn.sock = socket.socket(socket.AF_UNIX)
        conn.sock.settimeout(5)
        try:
            conn.sock.connect(str(self.root / "runtime.sock"))
            conn.request("POST" if body else "GET", f"/v1/{route}" + path,
                         json.dumps(body) if body else None,
                         {"Authorization": "Bearer " + self.token, "Content-Type": "application/json"})
            response = conn.getresponse()
            data = response.read()
            if finalizing and response.status == 503:
                return None  # lease no longer available, cleanup not yet confirmed
            self.assertEqual(response.status, expected, (path, data))
            return json.loads(data) if expected == 200 else None
        finally:
            conn.close()

    def signed(self, key, typ="JWT", ttl=30, **payload):
        now = int(time.time())
        claims = dict(aud="contract", sub=key, iat=now-1, exp=now+ttl, **payload)
        raw = ".".join(encode(json.dumps(item).encode()) for item in
                       (dict(alg="EdDSA", typ=typ), claims))
        return {"lease": raw + "." + encode(self.key.sign(raw.encode()))}

    def launch(self, key=None, **fields):
        key = key or uid()
        self.call("", self.signed(key, repository="example/demo", jti=uid(),
                                  cpus=1, memory_mib=512, **fields))
        return key

    def wait(self, key, status="exited", limit=15):
        deadline = time.monotonic() + limit
        while time.monotonic() < deadline:
            result = self.call("/" + key, finalizing=status in ("suspended", "exited"))
            if result is None:
                time.sleep(.1)
                continue
            if result["status"] == status:
                return result
            self.assertNotEqual(result["status"], "exited", result)
            time.sleep(.1)
        self.fail(f"{key} did not reach {status}")

    def test_escaped_output_and_workload_status(self):
        result = self.wait(self.launch(command="head -c 300000 /dev/zero; exit 7"))
        self.assertEqual(result["exit_code"], 7)
        self.assertEqual(result["stdout"], "\0" * 262144 + "\n[output truncated]\n")

    def test_unsupported_harness_rejected_before_reservation(self):
        host_key = AESGCM.generate_key(bit_length=256)
        home = self.root / "harnesses"
        home.mkdir(exist_ok=True)
        (home / "host.key").write_text(host_key.hex())
        key = uid()
        bootstrap = dict(generation=1, pane_token=encode(os.urandom(64)),
                         model_token=encode(os.urandom(64)))
        nonce = os.urandom(12)
        sealed = AESGCM(host_key).encrypt(nonce, json.dumps(bootstrap).encode(),
                                          f"ap-harness-v1:contract:{key}".encode())
        grant = self.signed(key, "ap-harness+jwt", harness="agy", interface="rpc",
                            jti=uid(), session_id=uid(), project="example/demo",
                            compartment="personal", model_id="example", sandbox_id=None,
                            cpus=1, memory_mib=1536, sealed=encode(nonce + sealed))
        self.call("", grant, route="harnesses", expected=422)
        self.assertFalse((self.root / "jobs" / key).exists())

    def test_expiry_preserves_fresh_workspace(self):
        key = uid()
        space = dict(id=key, session_id=uid(), project="example/demo",
                     compartment="personal", token_sha256=secrets.token_hex(32))
        self.launch(key, workspace=space, ttl=3, setup_script="echo retained > file")
        self.wait(key, "running")
        self.assertTrue(self.wait(key)["workspace_ready"])
        disk = self.disks / key
        self.assertTrue((disk / "paused").exists())
        space.update(resume_from=key, token_sha256=secrets.token_hex(32))
        wake = self.launch(workspace=space)
        self.wait(wake, "running")
        self.assertEqual((disk / "repo/file").read_text(), "retained\n")
        self.call(f"/{wake}/suspend", self.signed(wake, "ap-suspend+jwt"))
        self.wait(wake, "suspended")
        self.call(f"/{wake}/archive", self.signed(wake, "ap-archive+jwt"))
        self.assertFalse(disk.exists())

    def test_snapshot_publication_and_retirement(self):
        scope = dict(project="example/demo", compartment="personal", build=True)
        first = self.launch(snapshot=scope, setup_script="echo first > file")
        self.assertEqual(self.wait(first)["exit_code"], 0)
        failed = self.launch(snapshot=scope, setup_script="exit 2")
        self.assertNotEqual(self.wait(failed)["exit_code"], 0)
        self.assertFalse((self.disks / failed).exists())
        copy = self.launch(snapshot=dict(scope, build=False), command="cat file")
        self.assertEqual(self.wait(copy)["stdout"], "first\n")
        second = self.launch(snapshot=scope, setup_script="echo second > file")
        self.assertEqual(self.wait(second)["exit_code"], 0)
        self.assertFalse((self.disks / first).exists())
        self.assertTrue((self.disks / second / "sealed").is_dir())

    def test_restart_recovers_supervisor_loss_and_retries_failed_cleanup(self):
        key = self.launch(command="echo $$ > pid; exec sleep 25")
        disk = self.disks / key
        pid = disk / "repo/pid"
        for _ in range(100):
            if pid.exists() and pid.stat().st_size:
                break
            time.sleep(.05)
        group = os.getpgid(int(pid.read_text()))
        self.assertNotEqual(group, os.getpgrp())
        self.stop(self.process)
        os.killpg(group, signal.SIGKILL)
        self.disks.chmod(0o500)  # real removal fails; driver returns JSON status 1
        try:
            self.start()
            for _ in range(100):
                if not (disk / "repo").exists():
                    break
                time.sleep(.05)
            self.assertFalse((disk / "repo").exists())
            self.assertTrue(disk.exists())
            self.assertEqual(self.call("/" + key)["status"], "running")
        finally:
            self.disks.chmod(0o700)
        self.assertNotEqual(self.wait(key)["exit_code"], 0)
        self.assertFalse(disk.exists())

    def test_command_can_exceed_one_minute(self):
        result = self.wait(self.launch(command="sleep 61; echo ok", ttl=90), limit=85)
        self.assertEqual(result["stdout"], "ok\n")


if __name__ == "__main__":
    unittest.main()
