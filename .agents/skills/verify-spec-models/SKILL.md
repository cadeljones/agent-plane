---
name: verify-spec-models
description: Model-check the spec's explicit and implicit state machines with TLC. Use when a change to spec/*.md adds, removes, or alters any state machine (a state field, a lifecycle, who changes a state, the order of steps, or what happens on failure), or touches spec/models.
---

# Verify the spec models

`spec/models/` holds TLA+ models of the state machines in the spec. Some are explicit, like an invocation's states. Others are implicit, like a lifecycle that the prose describes step by step. Each rule in a model is a promise the spec makes, or one a reader would expect it to make. The models describe the spec's text, so the spec is the code they must stay true to.

## The coverage record

Each model directory has a `coverage.yml`. It is the coverage record and the only place for it:

- `synced_at`: the commit at which the model was confirmed to describe the spec.
- `covers`: the spec text that the model describes.
- `bounds`, `readings`, `leaves_out`: the limits of the check. A reading is one interpretation the model allows where the spec is silent.
- `rules`: one entry for each invariant in the `.cfg`, with the sentence it checks. A `breaks` field marks a known finding and says how it breaks.

`coverage.yml` is not a Markdown file, so an agent can update it and merge the change without a human.

## When a change touches the models

A change touches a model when it edits text in that model's `covers`, or changes who acts, in what order, or what happens on failure for anything the model describes. Wording-only edits do not touch a model.

A change can also add a state machine: a new state field, a new lifecycle, or a new component that changes a state. Model it in the existing model that shares its events, or in a new directory when it shares none. A new directory holds `<Name>.tla`, `<Name>.cfg` with an `INVARIANTS` block, `view.mjs`, `coverage.yml`, and `chart.mmd`. When the spec removes a state machine, remove its actions and rules, or the whole directory.

## Run the check

`mise run models`, or `mise run models spec/models/<dir>` for one model. It runs TLC once for each rule and compares the result with `coverage.yml`:

- `holds`: the rule holds within the bounds.
- `breaks, a known finding`: a gap the spec already has.
- `breaks, NOT in coverage.yml`: new. Either the spec change broke a promise, or the model is now wrong.
- `holds, but coverage.yml says it breaks`: the change closed a finding. Remove its `breaks` field.
- `in the .cfg, but not in coverage.yml`, or the reverse: the record and the model disagree.

TLC output for each rule is in `tmp/models/<Model>/<Rule>/tlc.out`. Read every counterexample in `tmp/charts/<model>/report.md`, which the [statechart skill](../statechart/SKILL.md) writes through the model's `view.mjs`, so the path reads in the spec's words.

## Tell a spec gap from a modeling error

Replay the counterexample against the spec, one step for each action. Each step must be allowed by text in `covers`, or by the spec saying nothing. If a step contradicts the spec, the model is wrong: fix the model and say what was wrong. If every step is allowed, it is a spec gap: report the path in the spec's words and the harm in one sentence. Leave the rule as strict as its sentence. When the spec is silent, the model lets every reading happen, so a gap often means the spec must choose one reading.

## Update the models for an intended change

1. Edit the `.tla` so each changed sentence maps to its actions again. One action is one thing the spec describes as one step.
2. Change a rule only when the spec's promise changed on purpose, and update its sentence in `coverage.yml`.
3. Run `mise run models`. For each rule that now holds, break the new text in a scratch copy under `tmp/` the way the rule guards against, and confirm the check reports the break. `ruby tools/check_models.rb <dir>` checks a copied model directory.
4. Add a `breaks` field only for findings you report.
5. `mise run models` redraws each model's `chart.mmd` through `mise run models:charts`. When more than 500 states remain and no rule breaks, the statechart skill writes no chart, and the task deletes the old one.
6. Update `covers`, `bounds`, `readings`, and `leaves_out`. Move `synced_at` forward only after you confirm that the model describes the spec at that commit.
