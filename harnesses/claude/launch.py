import fcntl
import ipaddress
import json
import os
from pathlib import Path
import re
import secrets
import signal
import sys
from urllib.parse import urlsplit
from uuid import UUID

sys.path.insert(0, "/opt/agent-plane")
from restrictions import LIBC, PR_SET_PDEATHSIG, checked, confine, require_loopback
from sandbox_mcp import FIELDS, bridge


ROOT = Path("/opt/agent-plane")
CLAUDE = ROOT / "vendor/claude"
WORK = ROOT / "work"
DATA = Path("/data")
CONFIG = Path("/config")
LOCAL_API_PLACEHOLDER = "local-bridge-placeholder"


def session():
    value = json.loads((CONFIG / "session.json").read_text())
    if not isinstance(value, dict) or value.keys() != {"session_id", "sandbox", "model_id", "model_url"}:
        raise ValueError("expected session_id, sandbox, model_id and model_url")
    session_id = value["session_id"]
    if not isinstance(session_id, str) or str(UUID(session_id)) != session_id:
        raise ValueError("session_id must be a canonical UUID")
    if type(value["sandbox"]) is not bool:
        raise ValueError("sandbox must be boolean")
    model = value["model_id"]
    if not isinstance(model, str) or not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.:/\-]{0,199}", model):
        raise ValueError("invalid model_id")
    model_url = value["model_url"]
    if not isinstance(model_url, str) or not re.fullmatch(r"http://(?:127\.\d+\.\d+\.\d+|\[::1\])(?::[0-9]+)?(?:/[A-Za-z0-9_./~-]*)?", model_url):
        raise ValueError("model_url must be a literal loopback HTTP base URL")
    url = urlsplit(model_url)
    if not ipaddress.ip_address(url.hostname).is_loopback or url.port == 0:
        raise ValueError("model_url must be a literal loopback HTTP base URL")
    return session_id, value["sandbox"], model, model_url, url.port or 80


def start_bridge():
    with (CONFIG / "session.token").open() as file:
        token = file.read(8193).strip()
    if len(token) > 8192 or not re.fullmatch(r"[a-zA-Z0-9_.~+/-]+=*", token):
        raise ValueError("invalid sandbox session token")
    path = "/" + secrets.token_urlsafe(24)
    server = bridge(token, path)
    port = server.server_port
    parent = os.getpid()
    if os.fork() == 0:
        try:
            checked(LIBC.prctl(PR_SET_PDEATHSIG, signal.SIGKILL, 0, 0, 0))
            if os.getppid() != parent:
                os._exit(1)
            with open(os.devnull, "r+b", buffering=0) as null:
                for fd in (0, 1, 2):
                    os.dup2(null.fileno(), fd)
            server.serve_forever()
        finally:
            os._exit(1)
    server.server_close()
    return port, f"http://127.0.0.1:{port}{path}"


def main():
    if len(sys.argv) != 2 or sys.argv[1] not in ("tui", "stream-json"):
        raise ValueError("usage: launcher [tui|stream-json]; stream-json reads a plain prompt from stdin")
    if os.geteuid() == 0:
        raise ValueError("Claude must run as an unprivileged user")
    require_loopback()
    os.umask(0o077)
    session_id, sandbox, model, model_url, model_port = session()
    lock = os.open(DATA, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        raise ValueError("another Claude process is writing to /data") from None
    os.set_inheritable(lock, True)

    home = DATA / "claude"
    home.mkdir(exist_ok=True)
    tmp = home / "tmp"
    tmp.mkdir(exist_ok=True)
    (home / ".claude.json").write_text(json.dumps({
        "hasCompletedOnboarding": True,
        "customApiKeyResponses": {"approved": [LOCAL_API_PLACEHOLDER[-20:]], "rejected": []},
        "theme": "dark",
        "projects": {str(WORK): {"hasTrustDialogAccepted": True}},
    }))
    transcript = home / "projects" / str(WORK).replace("/", "-") / f"{session_id}.jsonl"
    identity = "--resume" if transcript.is_file() else "--session-id"
    mcp = {"mcpServers": {}}
    ports = [model_port]
    if sandbox:
        port, url = start_bridge()
        ports.append(port)
        mcp["mcpServers"]["sandbox"] = {"type": "http", "url": url}
    prompt = ("You are running a hosted Agent Plane session. "
              + ("Use only the sandbox MCP tools for shell and filesystem operations." if sandbox
                 else "This session has no shell or filesystem tools."))
    args = [str(CLAUDE), "--bare", "--restricted", "--tools", "", "--strict-mcp-config",
            "--mcp-config", json.dumps(mcp), "--setting-sources", "", "--disable-slash-commands",
            "--permission-mode", "dontAsk", "--model", model, "--system-prompt", prompt, identity, session_id]
    if sandbox:
        args.extend(["--allowedTools", ",".join(f"mcp__sandbox__{name}" for name in FIELDS)])
    if sys.argv[1] == "stream-json":
        args.extend(["--print", "--verbose", "--output-format", "stream-json"])
    env = {
        "ANTHROPIC_API_KEY": LOCAL_API_PLACEHOLDER,
        "ANTHROPIC_BASE_URL": model_url,
        "CLAUDE_CODE_DISABLE_ATTACHMENTS": "1",
        "CLAUDE_CODE_DISABLE_BUNDLED_SKILLS": "1",
        "CLAUDE_CODE_DISABLE_CLAUDE_MDS": "1",
        "CLAUDE_CODE_DISABLE_FILE_CHECKPOINTING": "1",
        "CLAUDE_CODE_DISABLE_FILE_MENTIONS": "1",
        "CLAUDE_CODE_DISABLE_IN_PROCESS_SHELL_READS": "1",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        "CLAUDE_CODE_DISABLE_SHELL_HEAD_START": "1",
        "CLAUDE_CODE_SKIP_PLUGIN_MCP_BUNDLES": "1",
        "CLAUDE_CODE_SKIP_PLUGIN_MCP_SERVERS": "1",
        "CLAUDE_CODE_TMPDIR": str(tmp),
        "CLAUDE_CONFIG_DIR": str(home),
        "DISABLE_AUTOUPDATER": "1",
        "DISABLE_ERROR_REPORTING": "1",
        "DISABLE_TELEMETRY": "1",
        "ENABLE_TOOL_SEARCH": "false",
        "HOME": str(home),
        "LANG": "C.UTF-8",
        "PATH": "/nonexistent",
        "SHELL": "/nonexistent",
        "TERM": "xterm-256color",
        "TMPDIR": str(tmp),
    }
    os.chdir(WORK)
    confine(CLAUDE, WORK, DATA, ports)
    os.execve(CLAUDE, args, env)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as error:
        sys.exit(f"claude launcher: {error}")
