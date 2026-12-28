#!/usr/bin/env node
// Regenerates scripts/fixtures/ui-snapshot.json from the real browser LocalEngine.
// Keeps the browser E2E Tauri-mock fixture in sync with UiSnapshot / demo data.
//
// Usage: node scripts/generate-ui-fixture.mjs

import { spawnSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const inline = `
import { createServer } from 'vite';
const server = await createServer({ server: { middlewareMode: true }, appType: 'custom', logLevel: 'error' });
const mod = await server.ssrLoadModule('/src/lib/bridge.ts');
const engine = new mod.LocalEngine();
const snap = await engine.getSnapshot();
const teams = await engine.listTeams();
const preflight = await engine.runPreflight();
console.log(JSON.stringify({ snap, teams, preflight }));
await server.close();
`;

const result = spawnSync(process.execPath, ['--input-type=module', '-e', inline], {
  cwd: resolve(root, 'apps/desktop'),
  encoding: 'utf8',
  maxBuffer: 32 * 1024 * 1024,
});
if (result.status !== 0) {
  console.error(result.stderr || result.stdout);
  process.exit(result.status ?? 1);
}
const out = resolve(root, 'scripts/fixtures/ui-snapshot.json');
writeFileSync(out, result.stdout);
console.log(`UI_FIXTURE_OK ${out}`);
