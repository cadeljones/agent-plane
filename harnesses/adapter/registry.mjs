import { existsSync, readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { SUPPORTED_HARNESSES } from './config_layout.mjs';

const THIS_DIR = dirname(fileURLToPath(import.meta.url));
const HARNESSES_ROOT = resolve(THIS_DIR, '..');

function validateManifest(name, manifest, harnessDir) {
  if (!manifest || typeof manifest !== 'object') {
    throw new Error(`Invalid adapter manifest for ${name}`);
  }
  if (manifest.harness !== name) {
    throw new Error(`Manifest harness mismatch: expected ${name}, got ${manifest.harness}`);
  }
  if (manifest.runs_outside_sandbox !== true) {
    throw new Error(`Harness ${name} must declare runs_outside_sandbox: true`);
  }
  if (manifest.local_execution_disabled !== true) {
    throw new Error(`Harness ${name} must declare local_execution_disabled: true`);
  }
  if (manifest.sandbox_optional !== true) {
    throw new Error(`Harness ${name} must declare sandbox_optional: true`);
  }
  if (!Array.isArray(manifest.supported_interfaces) || manifest.supported_interfaces.length === 0) {
    throw new Error(`Harness ${name} must declare non-empty supported_interfaces`);
  }
  for (const relField of ['dockerfile', 'launcher']) {
    const rel = manifest[relField];
    if (typeof rel !== 'string' || rel.trim().length === 0) {
      throw new Error(`Harness ${name} missing ${relField}`);
    }
    const full = join(harnessDir, rel);
    if (!existsSync(full)) {
      throw new Error(`Harness ${name} ${relField} does not exist: ${full}`);
    }
  }
  return Object.freeze({ ...manifest, directory: harnessDir });
}

export function loadHarnessRegistry(harnessesRoot = HARNESSES_ROOT) {
  const registry = {};
  for (const name of SUPPORTED_HARNESSES) {
    const harnessDir = join(harnessesRoot, name);
    const manifestPath = join(harnessDir, 'adapter.json');
    if (!existsSync(manifestPath)) {
      throw new Error(`Missing adapter manifest for supported harness ${name}: ${manifestPath}`);
    }
    const parsed = JSON.parse(readFileSync(manifestPath, 'utf8'));
    registry[name] = validateManifest(name, parsed, harnessDir);
  }
  return Object.freeze(registry);
}

export function getHarnessAdapter(harness, harnessesRoot = HARNESSES_ROOT) {
  const registry = loadHarnessRegistry(harnessesRoot);
  return registry[harness] ?? null;
}

export function isSupportedHarness(harness, harnessesRoot = HARNESSES_ROOT) {
  return getHarnessAdapter(harness, harnessesRoot) !== null;
}
