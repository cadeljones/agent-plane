---
status: accepted
---

# Three-tier testing architecture with zero fake peers

Across `agent-plane`, `agent-plane-t3`, and `agent-plane-catalog`, test layers previously overlapped (`Layer A/B/C`, `Control Plane E2E`, `Black-Box E2E`, `Layer B Contract E2E`) while relying on hand-rolled fake peers (`createContractDispatcher`, `vcr/server.mjs`'s fake runtime socket, `kvm_runtime.mjs`'s in-memory harness stub, `harnesses/tests/lib/mock_server.mjs`, Rails `TCPServer` broker/provisioner stubs, and synthetic event injection). Those fake peers passed while real services failed on wire contracts, token formats, missing headers, harness flags, timeout budgets, and undocumented third-party client behavior.

We adopt a single three-tier testing model (**E2E**, **Contract**, **Integration**) governed by a **no fake peers** rule, with user-surface E2E owned per repository.

## The hard rule: no fake peers

Every component we own—`ap`, `ap-t3`, Dispatcher, Access Broker, Provisioner, all four Gateways, `ap-catalog`, `ap-runtime`, harness launchers/adapters, and `smolvm` microVMs—and every third-party client or harness binary we ship against (`T3 Code`, `claude`, `pi`, `codex`, `agy`) runs as the **real binary/process** in tests.

Stub **only the Outside World**—third-party network services we do not own and cannot run deterministically:

- **Upstream inference providers** (Anthropic, OpenAI, Google/Vertex, `models.dev`) → deterministic scripted/VCR inference server behind real `model-gateway` and real `broker`.
- **Upstream MCP servers** (Todoist, YNAB, Fastmail, etc.) → local fake Streamable HTTP MCP server behind real `mcp-gateway`.
- **Git remotes and GitHub API** → local bare Git + HTTP server reached through real `egress-gateway` with stand-in token substitution.

To test failure modes (deploy restarts, `502`s, mid-turn disconnects, capacity exhaustion), kill/restart the real peer process or interpose a transparent fault proxy (delay, reset, HTTP `502` only—never faking application payloads) between real peers.

## Three test tiers

| Tier | What runs | What drives it | What it asserts on |
|---|---|---|---|
| **E2E** | The full real stack for one user surface down through real harnesses and real `smolvm` sandboxes, stubbing only the Outside World | Only the real user interface (`ap` CLI or Playwright driving pinned real `T3 Code`) | Only user-visible outcomes (UI state, rendered previews, Usage view, model picker, error text, workspace files, CLI stdout/exit codes) |
| **Contract** | Real Service A talking over the real wire/socket/stdio to real Service B (plus any real peers B requires unmocked) across one named seam | A's real client code hitting B's real server | Wire and protocol agreement: headers, `Content-Type`, JWS/capability token formats, status codes, error envelopes, ordering (`set_model` → prompt, `client_tool` callbacks), timeout budgets, and pluggable conformance |
| **Integration** | Real multi-service stack (Control Plane, or Control Plane + Execution Plane), zero fake peers | Public APIs, CLI, or controlled fault injection | Internal and invisible invariants users cannot directly observe (sandbox denied access to `100.64.0.0/10`, zero orphan sandboxes/allocations after suspend or `/clear`, 1-minute identity revocation, hash-chained audit logs, cleanup of `0555` directories, SQLite contention) |

Unit tests remain banned across all repositories.

## Boundaries and per-repo ownership

The full user pathway has four seams:

1. **Client UI ↔ Client bridge:** `T3 Code` ↔ `ap-t3` (ACP stdio, local T3 MCP server, `settings.json`, Pi-format usage JSONL).
2. **Client ↔ Control Plane:** `ap` / `ap-t3` ↔ Dispatcher (`/v1/*` HTTP + SSE, Ed25519 JWS, `/v1/sessions/:id/client_tools/:call_id`, `/mcp/t3`).
3. **Control Plane ↔ Execution Plane:** Provisioner/Dispatcher/Broker/Gateways ↔ `ap-runtime` ↔ real harness containers (`claude`, `pi`, `codex`, `agy`) and `smolvm` sandboxes.
4. **Plane ↔ Outside World:** Gateways/sandboxes ↔ upstream inference, MCP, and Git remotes (the only stubbed boundary).

Inside the Control Plane, boot Dispatcher, Broker, Provisioner, Gateways, and `ap-catalog` together as one real unit rather than mocking internal service hops.

Each repository owns the tests for its own surface, with **no automatic cross-repo workflow dispatch**:

- **`agent-plane`** owns `ap` CLI **E2E** (`test/e2e/`), internal and pluggable-seam **Contract** suites (`test/contracts/` — including Client ↔ Dispatcher `/v1/*` and `contracts/template_catalog/`), and security/lifecycle/capacity **Integration** suites (`test/integration/`).
- **`agent-plane-t3`** owns pinned real **T3 Code** Playwright **E2E** (`test/e2e/`, booting the real `agent-plane` stack + real `ap-t3` + real `t3 serve` driven via Playwright) and real `ap-t3` ↔ real Dispatcher **Contract** suites (`test/contracts/`).
- **`agent-plane-catalog`** owns catalog data validated in CI by the real `ap catalog check` binary from `agent-plane`.

## `agy` host-auth carve-out

Unlike `claude`, `pi`, and `codex`, `agy` uses Google host authentication (`--net` + `/agy-auth`) and does not support an inference base-URL override to route turns through the Outside-World fake inference server. Accordingly, `agy` is covered by hermetic startup, config-staging, MCP-mounting, and `stream-json` wire **Contract** checks, and skipped from hermetic VCR-backed inference **E2E** turns (validated via live/manual runs instead).

## Considered options

- **Dedicated cross-repo E2E repository (Option B):** Rejected to avoid another repo to synchronize and cross-repo PR orchestration overhead. Each user surface (`ap` CLI and T3 Code) lives closest to the repo that ships it.
- **Monorepo folding `agent-plane-t3` into `agent-plane` (Option C):** Rejected to keep `agent-plane` strictly client-neutral per the core architecture; T3 conventions stay in `agent-plane-t3`.
- **Automatic cross-repo CI dispatch from `agent-plane` PRs to `agent-plane-t3`:** Rejected intentionally to keep repo CI independent; `agent-plane` enforces Dispatcher's `/v1/*` contract directly in its own Contract suite.
- **Dual-verified fakes / contract-tested doubles:** Rejected in favor of zero fake peers. Running real peers eliminates fake-maintenance cost and catches serialization, middleware, header, and state-machine bugs that schemas miss. Test speed is solved via image caching, concurrency, and fast harnesses—not by faking peers.

## Consequences and retirement plan

Retire these legacy fake peers and naming layers as suites migrate:

1. **`agent-plane-t3`:** Retire `createContractDispatcher` and `createFakeT3McpServer` (`test/layer_b_contract_e2e.test.mjs`, `.github/workflows/layer-b-e2e.yml`), mock-dispatcher stubs in unit-style `.test.mjs` files, and synthetic event injection (`drivePromptTurn`) in `test/blackbox_t3.test.mjs`; replace with pinned real T3 Code Playwright E2E and real `ap-t3` ↔ real Dispatcher contract tests.
2. **`agent-plane`:** Retire `vcr/server.mjs`'s fake runtime socket, `kvm_runtime.mjs`'s in-memory `/v1/harnesses` stub, `harnesses/tests/lib/mock_server.mjs` acting as fake gateways/sandbox (reposition its scripted LLM/MCP responder strictly behind real `model-gateway` and `mcp-gateway`), and Rails `TCPServer` fake Broker/Provisioner stubs; unify `test/e2e/` and `test/blackbox/` into `test/e2e/`, `test/contracts/`, and `test/integration/`.
3. **`agent-plane-catalog`:** Retire the duplicate Ruby catalog validator (`scripts/validate_catalog.rb` and `test/validate_catalog_test.rb`) once every check it performs lives in `crates/ap-catalog` (`ap catalog check`).
