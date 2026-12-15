import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "../../..");

// Skipped-for-CI regression tests tracking direct spec contradictions in harness launchers.
// Each test is linked to its corresponding `:failing` Varar rule in test/varar/*.steps.rb.
// Remove `.skip` as each contradiction is fixed and flip the Varar rule back to `:implemented`.

const runFailing = process.env.RUN_VARAR_FAILING === "1";
const trackedTest = runFailing ? test : test.skip;

// SEC-P17-MODEL-GATEWAY-PATH, HARNESS-MODEL-GATEWAY
trackedTest("agy harness launcher routes inference through model_url instead of ignoring it [TRACKED IN VARAR: SEC-P17-MODEL-GATEWAY-PATH, HARNESS-MODEL-GATEWAY]", async () => {
  const launchSrc = fs.readFileSync(path.join(repoRoot, "harnesses/agy/launch.mjs"), "utf8");
  assert.match(
    launchSrc,
    /session\.modelUrl/,
    "harnesses/agy/launch.mjs reads model_url in readSession() but never references session.modelUrl when launching agy"
  );
});

// HARNESS-HOST-NO-EXECUTION
trackedTest("codex harness launcher does not run with --dangerously-bypass-approvals-and-sandbox without disabling local file tools [TRACKED IN VARAR: HARNESS-HOST-NO-EXECUTION]", async () => {
  const launchSrc = fs.readFileSync(path.join(repoRoot, "harnesses/codex/launch.mjs"), "utf8");
  assert.doesNotMatch(
    launchSrc,
    /--dangerously-bypass-approvals-and-sandbox/,
    "harnesses/codex/launch.mjs must not bypass approvals/sandbox while local non-shell tools remain enabled on the harness host"
  );
});
