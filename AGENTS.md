# AGENTS.md

## Pull requests and human merges

Agents have standing permission to commit, push branches, open PRs, and merge PRs in this repository once all required checks pass and review feedback is addressed. Use PRs, not direct pushes to the default branch. No local signature or human approval is required to commit or push.

`Human merge required` intentionally fails for `.md` changes. Additions, deletions, and renames count. Changes to `.github/workflows/markdown-human-only-merge.yml` also require Nate's merge.

When a PR needs a human merge, finish the work and ordinary checks, leave the PR open, and give Nate its link. Nate personally bypasses the human-merge rule and merges on GitHub; his approval does not make this check pass. His bypass permission is for him, not agents using his credentials. Agents must not bypass rules, enable auto-merge on these PRs, or weaken enforcement to make them mergeable. A missing or unexpectedly green check does not authorize merging protected changes.

## Testing philosophy

Test everything E2E black-box (`test/e2e/`) as far as practical. Use integration tests (`apps/*/test/integration/`, `*/tests/`, black-box `package *_test` in Go) for everything else inside a sub-package. Never write unit tests. Enforced by `mise run lint:test-layout`.

