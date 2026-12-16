# AGENTS.md

## Pull requests and human merges

Agents have standing permission to commit, push branches, open PRs, and merge PRs in this repository once all required checks pass and review feedback is addressed. Use PRs, not direct pushes to the default branch. No local signature or human approval is required to commit or push.

`Human merge required` intentionally fails for `.md` changes. Additions, deletions, and renames count. Changes to `.github/workflows/markdown-human-only-merge.yml` also require Nate's merge.

When a PR needs a human merge, finish the work and ordinary checks, leave the PR open, and give Nate its link. Nate personally bypasses the human-merge rule and merges on GitHub; his approval does not make this check pass. His bypass permission is for him, not agents using his credentials. Agents must not bypass rules, enable auto-merge on these PRs, or weaken enforcement to make them mergeable. A missing or unexpectedly green check does not authorize merging protected changes.

## Testing

Read [docs/adr/0001-testing-architecture.md](docs/adr/0001-testing-architecture.md) before writing, reviewing, or refactoring any test, test harness, or CI test job.

- **Three tiers only:** **E2E** (real `ap` CLI through the full stack including real harnesses and `smolvm` sandboxes, asserting only user-visible output), **Contract** (real Service A ↔ real Service B over the real wire/socket/stdio for one seam), and **Integration** (real multi-service stack asserting internal/invisible invariants like network isolation, zero orphan sandboxes, revocation, and audit chains).
- **No fake peers:** Always run real peer services and real harness binaries (`claude`, `pi`, `codex`, `agy`). Stub only the Outside World (deterministic/VCR inference server, local fake upstream MCP server, local bare Git/HTTP remote). Test failure paths by killing/restarting real peers or using a transparent fault proxy.
- **`agy` carve-out:** `agy` lacks a base-URL override for inference; cover it with hermetic startup/wire Contract tests and skip VCR inference E2E turns.
- **No unit tests:** Enforced by `mise run lint:test-layout`.


