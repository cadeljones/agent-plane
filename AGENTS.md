# AGENTS.md

## Pull requests and human merges

Agents have standing permission to commit, push branches, open PRs, and merge PRs in this repository once all required checks pass and review feedback is addressed. Use PRs, not direct pushes to the default branch. No local signature or human approval is required to commit or push.

`Human merge required` intentionally fails for `.md` changes. Additions, deletions, and renames count. Changes to `.github/workflows/markdown-human-only-merge.yml` also require Nate's merge.

When a PR needs a human merge, finish the work and ordinary checks, leave the PR open, and give Nate its link. Nate personally bypasses the human-merge rule and merges on GitHub; his approval does not make this check pass. His bypass permission is for him, not agents using his credentials. Agents must not bypass rules, enable auto-merge on these PRs, or weaken enforcement to make them mergeable. A missing or unexpectedly green check does not authorize merging protected changes.

## Testing

Apply this model whenever writing, reviewing, or refactoring any test, test harness, or CI test job.

### Three tiers (no unit tests)

- **E2E (`test/e2e/`):** Drive the real `ap` CLI through the full real stack (Control Plane + `ap-runtime` + real `claude`/`pi`/`codex` harnesses + real `smolvm` sandboxes). Assert only on what a user observes (stdout, exit codes, workspace files, preview URLs).
- **Contract (`test/contracts/`):** Run real Service A over the real wire, socket, or stdio against real Service B (plus any real peers B requires unmocked) for one named seam—including Client ↔ Dispatcher (`/v1/*` HTTP/SSE, Ed25519 JWS, `/client_tools`), Dispatcher ↔ Broker, Broker ↔ Gateways, Control Plane ↔ Execution Plane (`ap-runtime` + real harness containers), and Control Plane ↔ `ap-catalog` (`contracts/template_catalog/`). Assert wire headers, `Content-Type`, auth/token formats, status codes, ordering, and pluggable conformance.
- **Integration (`test/integration/`):** Run real multi-service stacks (Control Plane, or Control Plane + Execution Plane) to assert internal/invisible invariants users cannot directly observe (sandbox denied `100.64.0.0/10`, zero orphan sandboxes or allocations after suspend/`/clear`, 1-minute identity revocation, hash-chained audit logs, `0555` directory cleanup, SQLite contention).
- **No unit tests:** Enforced by `mise run lint:test-layout`.

### No fake peers

Run real peer services and real third-party client/harness binaries (`claude`, `pi`, `codex`, `agy`). Inside the Control Plane, boot Dispatcher, Broker, Provisioner, Gateways, and `ap-catalog` together as one real unit.

Stub **only the Outside World**—third-party network services we cannot run locally deterministically:

- Upstream inference providers (Anthropic, OpenAI, Google/Vertex, `models.dev`) → deterministic scripted/VCR inference server behind real `model-gateway` and `broker`.
- Upstream MCP servers → local fake Streamable HTTP MCP server behind real `mcp-gateway`.
- Git remotes and GitHub API → local bare Git + HTTP server reached through real `egress-gateway` with stand-in token substitution.

Test failure modes by killing/restarting the real peer or interposing a transparent fault proxy (delay, reset, HTTP `502` only—never faking application payloads).

### Repo ownership and carve-outs

- **`agent-plane`** owns `ap` CLI E2E, internal/pluggable Contract suites, and Integration suites.
- **`agent-plane-t3`** owns pinned real `T3 Code` Playwright E2E and `ap-t3` ↔ Dispatcher Contract suites. No automatic cross-repo CI dispatch between `agent-plane` and `agent-plane-t3`.
- **`agent-plane-catalog`** validates catalog data with the real `ap catalog check` binary.
- **`agy` carve-out:** `agy` uses Google host-auth (`--net` + `/agy-auth`) without an inference base-URL override; cover `agy` with hermetic startup/wire Contract checks and skip VCR inference E2E turns.

### Legacy fake peers to retire

Replace these as suites migrate: `test/blackbox/vcr/server.mjs` fake runtime socket, `test/blackbox/lib/kvm_runtime.mjs` in-memory `/v1/harnesses` stub, `harnesses/tests/lib/mock_server.mjs` acting as fake gateways/sandbox (reposition strictly behind real gateways), and Rails `TCPServer` fake Broker/Provisioner stubs. Unify `test/e2e/` and `test/blackbox/` into `test/e2e/`, `test/contracts/`, and `test/integration/`.



