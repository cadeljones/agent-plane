import json
import os
import pathlib
import subprocess
import sys

request = json.load(sys.stdin)
tool = request["tool"]
args = request["arguments"]
if tool == "bash":
    result = subprocess.run(["/bin/sh", "-c", args["command"]], stdin=subprocess.DEVNULL)
    os.sync()
    sys.exit(result.returncode if result.returncode >= 0 else 128 - result.returncode)

root = pathlib.Path.cwd()
path = (root / args["path"]).resolve()
if root not in path.parents:
    sys.exit("path outside workspace")
if tool == "write":
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(args["content"].encode())
    os.sync()
else:
    with path.open("rb") as stream:
        data = stream.read(262145)
    if len(data) > 262144:
        sys.exit("file exceeds 256 KiB")
    if tool == "read":
        sys.stdout.write(data.decode())
    elif tool == "edit":
        old = args["oldText"].encode()
        if not old or data.count(old) != 1:
            sys.exit("edit must match exactly once")
        path.write_bytes(data.replace(old, args["newText"].encode(), 1))
        os.sync()
    else:
        sys.exit("unknown file operation")
