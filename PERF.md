# Performance

Latency budgets for agent-plane. Each budget defines the upper bound (p95 on local or LAN homelab hardware, excluding upstream LLM generation time and external network RTT) for a user or control-plane experience.

## ≤ 100ms

Experiences in this bucket feel instantaneous.

1. Keystroke echo and terminal resize over an attached hosted harness pane complete within 100ms.
2. Each structured event (assistant text delta, tool call, tool result, state hook) propagates from the harness adapter through the dispatcher to subscribed clients within 100ms.
3. Access broker authorization overhead (Ed25519 JWS verification, stand-in swap, native MCP tool-name check, or inference ticket exchange) adds no more than 100ms on top of the upstream call.
4. Local CLI read commands (`ap status`, `ap sessions`, `ap workspace list`, `ap preview list`, `ap routes`, `ap credentials`) return within 100ms.
5. Up-front launch refusals (unmatched repository, invalid `(harness, model, thinking_level)`, untrusted `.agent-plane`, or `forbidden` MCP tool) fail within 100ms.
6. Small file operations (`read`, `write`, `edit`) over the sandbox endpoint complete within 100ms.

## ≤ 1s

Experiences in this bucket stay interactive without breaking the operator's flow.

7. Launching a deferred hosted session (`ap new --defer` or a new GUI thread) becomes ready for its first prompt within 1 second without waiting on sandbox boot.
8. Reattaching to a running hosted session (`ap resume` or GUI reconnect after reload or server restart) completes within 1 second.
9. Starting a sandbox-less hosted session (`ap claude` or `ap pi` on an MCP-only template) attaches the terminal pane within 1 second.
10. Cancelling an in-flight invocation or standalone command (`ap cancel` or GUI stop) propagates and interrupts execution within 1 second.
11. Opening, signing into, or revoking a preview tunnel (`ap preview start`, `ap preview login`, `ap preview revoke`) completes within 1 second.
12. Populating a GUI client's dynamic model picker from the dispatcher's filtered model intersection completes within 1 second.
13. After an operator approves an access request with a hardware authenticator, the held gateway call resumes within 1 second.

## ≤ 10s

Experiences in this bucket involve booting isolated compute from a warm snapshot or saved disk.

14. Starting a sandbox from a warm project snapshot (copy-on-write clone, microVM boot, `.agents/resume`, and sandbox endpoint readiness) completes within 10 seconds.
15. Waking a suspended sandbox or suspended hosted harness (opening fresh identities and resuming from saved disk) completes within 10 seconds.
16. On-demand workspace materialization on the first sandbox tool call of a deferred session completes within 10 seconds.
17. In-place cross-harness handoff (stopping the previous harness, rotating the session identity, and attaching the new harness to the existing sandbox endpoint) completes within 10 seconds.
18. Context forking (starting a fresh sandbox from snapshot and a new harness seeded with forked context) completes within 10 seconds.
19. Running `ap doctor` or `ap credential plan` (provider token introspection and live MCP `tools/list` validation) completes within 10 seconds.

## ≤ 1 minute

Experiences in this bucket cover security revocation SLAs, cold starts without snapshots, and cluster rolling operations.

20. Closing a session or sandbox identity, or revoking an operator or device, causes all subsequent broker, gateway, and stand-in calls to be refused within 1 minute.
21. Cold-starting a sandbox with no project snapshot (prepared base, git clone, and lightweight `.agents/setup`) completes within 1 minute.
22. A zero-downtime control-plane rolling upgrade (via `ap upgrade` on `ap daemon`, or a Helm/Nomad rolling deploy on a cluster) completes within 1 minute without dropping running sandboxes.
23. Mid-session sandbox replacement after an unexpected sandbox crash or host drain completes within 1 minute while keeping the harness alive.

## ≤ 10 minutes

Experiences in this bucket are infrequent, one-time, or heavy dependency builds.

24. A fresh single-machine `ap init` (downloading verified sandbox runtime, release bundle, harness images, and staging the prepared sandbox base) completes within 10 minutes.
25. A cold project snapshot build (running full `.agents/setup` for toolchains, dependencies, and migrations, then freezing the snapshot disk) completes within 10 minutes.
26. Enrolling a new remote Nomad compute host (`ap install --runtime-only` and `ap deploy --worker`) completes within 10 minutes.

## Resource budgets

Memory and CPU overhead budgets on a local machine or compute host, split between fixed control-plane overhead and per-session overhead.

27. Fixed control-plane overhead (dispatcher, access broker, provisioner, gateways, and `ap daemon`) stays within 2 GiB RAM and minimal idle CPU regardless of active session count.
28. Per-session harness microVM overhead stays within 64 MiB RAM and negligible idle CPU beyond what the harness process itself uses natively.
29. Per-sandbox microVM overhead stays within 64 MiB RAM and negligible idle CPU beyond what the workspace processes use natively, and suspended sandboxes and detached harnesses consume zero active CPU and RAM.
