# AGENTS.md

## Pull requests and human merges

Agents have standing permission to commit, push branches, open PRs, and merge PRs in this repository once all required checks pass and review feedback is addressed. Use PRs, not direct pushes to the default branch. No local signature or human approval is required to commit or push.

`Human merge required` intentionally fails for `.md` changes. Additions, deletions, and renames count. Changes to `.github/workflows/markdown-human-only-merge.yml` also require Nate's merge.

When a PR needs a human merge, finish the work and ordinary checks, leave the PR open, and give Nate its link. Nate personally bypasses the human-merge rule and merges on GitHub; his approval does not make this check pass. His bypass permission is for him, not agents using his credentials. Agents must not bypass rules, enable auto-merge on these PRs, or weaken enforcement to make them mergeable. A missing or unexpectedly green check does not authorize merging protected changes.

## Spec models

`spec/models/` models the spec's state machines in TLA+, and its known breaks are open findings in the spec. Before you change a lifecycle, a state, or failure handling in `spec/*.md`, run `mise run models`, and follow the `verify-spec-models` skill. `mise run progress` lists the open findings.

