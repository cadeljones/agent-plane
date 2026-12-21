#!/usr/bin/env python3
"""Filesystem/process driver for trusted local contract workloads only.

Runs commands as the caller without isolation. Never install on a shared host.
"""
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys


def disk(key):
    if not re.fullmatch("[0-9a-f]{32}", key):
        raise ValueError("invalid id")
    return Path("disks") / key


def perform(op, root, request):
    repo = root / "repo"
    paused = root / "paused"
    if op == "create":
        root.mkdir()
        if source := request["snapshot_id"]:
            shutil.copytree(disk(source) / "sealed", repo)
        else:
            repo.mkdir()
            if request["setup"]:
                subprocess.run(["sh", "-ec", request["setup"]], cwd=repo, check=True)
    elif op == "terminate":
        if root.exists():
            shutil.rmtree(root)
    elif op == "seal_snapshot":
        repo.rename(root / "sealed")
    elif op == "suspend":
        paused.touch()
    elif op == "wake":
        paused.unlink()
    elif op == "check":
        if paused.exists() or not repo.is_dir():
            raise ValueError("workspace unavailable")
    elif op == "run":
        result = subprocess.run(["sh", "-c", request["command"]], cwd=repo,
                                capture_output=True, text=True)
        return result.returncode, result.stdout, result.stderr
    else:
        raise ValueError("unsupported operation")
    return 0, "", ""


if __name__ == "__main__":
    operation, key = sys.argv[1:]
    try:
        status, out, err = perform(operation, disk(key), json.load(sys.stdin))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        status, out, err = 1, "", str(error)
    print(json.dumps(dict(exit_code=status, stdout=out, stderr=err)))
