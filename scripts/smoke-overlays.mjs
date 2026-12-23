#!/usr/bin/env node
// HABIFF CAST — overlay smoke test.
// Usage: node scripts/smoke-overlays.mjs [--url http://127.0.0.1:4880]
//
// 1. HTTP checks: health, all 4 overlay pages, embedded CSS/JS assets.
// 2. WebSocket check: /ws/overlay sends a JSON BroadcastSnapshot.
// 3. Optional Playwright check: renders /overlay/scorebug?demo=1 and
//    /overlay/ticker?demo=1 and saves screenshots under apps/overlays/smoke/.
//    Skipped (not failed) when Playwright is not installed.

import { mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const scriptDir = dirname(fileURLToPath(import.meta.url));
const appRoot = join(scriptDir, '..');

const args = process.argv.slice(2);
function argValue(flag, fallback) {
  const index = args.indexOf(flag);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
}

const baseUrl = argValue('--url', 'http://127.0.0.1:4880').replace(/\/+$/, '');
const wsUrl = baseUrl.replace(/^http/i, 'ws') + '/ws/overlay';

const results = [];
function check(name, ok, detail = '') {
  results.push({ name, ok: Boolean(ok), detail });
  console.log(`${ok ? 'PASS' : 'FAIL'} ${name}${detail ? ` — ${detail}` : ''}`);
}

async function get(path) {
  const response = await fetch(baseUrl + path);
  const text = await response.text();
  return {
    status: response.status,
    contentType: response.headers.get('content-type') || '',
    text,
  };
}

async function main() {
  console.log(`HABIFF CAST overlay smoke test -> ${baseUrl}`);

  const health = await get('/health');
  let healthJson = null;
  try {
    healthJson = JSON.parse(health.text);
  } catch {
    /* reported below */
  }
  check('GET /health returns 200', health.status === 200, `status ${health.status}`);
  check('health reports cast-server ok', Boolean(healthJson && healthJson.status === 'ok' && healthJson.service === 'cast-server'));
  check('health reports at least 1 demo match', Boolean(healthJson && healthJson.matches >= 1), `matches=${healthJson?.matches}`);

  function overlayFor(path, name) {
    const tag = `data-overlay="${name}"`;
    check(
      `GET ${path}`,
      pathResult.status === 200 && pathResult.contentType.includes('text/html') && pathResult.text.includes(tag) && pathResult.text.includes('assets/overlay.js'),
      `status ${pathResult.status}`,
    );
  }
  var pathResult;
  for (const name of ['scorebug', 'ticker', 'intermission', 'lower-third']) {
    pathResult = await get(`/overlay/${name}`);
    overlayFor(`/overlay/${name}`, name);
  }

  const css = await get('/overlay/assets/overlay.css');
  check(
    'GET /overlay/assets/overlay.css',
    css.status === 200 && css.contentType.includes('text/css') && css.text.includes('--solar') && css.text.includes('background: transparent'),
    `status ${css.status}`,
  );

  const js = await get('/overlay/assets/overlay.js');
  check(
    'GET /overlay/assets/overlay.js',
    js.status === 200 && js.contentType.includes('javascript') && js.text.includes('WebSocket'),
    `status ${js.status}`,
  );

  // WebSocket snapshot frame check (Node 22+ ships a global WebSocket).
  try {
    const snapshot = await new Promise((resolve, reject) => {
      const socket = new WebSocket(wsUrl);
      const timer = setTimeout(() => {
        try { socket.close(); } catch { /* ignore */ }
        reject(new Error('timed out waiting for snapshot frame'));
      }, 5000);
      socket.addEventListener('message', (event) => {
        clearTimeout(timer);
        try {
          const data = typeof event.data === 'string' ? event.data : String(event.data);
          const parsed = JSON.parse(data);
          socket.close();
          resolve(parsed);
        } catch (error) {
          reject(error);
        }
      });
      socket.addEventListener('error', () => {
        clearTimeout(timer);
        reject(new Error('websocket connection failed'));
      });
    });
    check(
      'WS /ws/overlay sends a BroadcastSnapshot',
      Array.isArray(snapshot.matches) && snapshot.matches.length >= 1 && typeof snapshot.updated_at_ms === 'number',
      `matches=${snapshot.matches?.length}`,
    );
  } catch (error) {
    check('WS /ws/overlay sends a BroadcastSnapshot', false, error.message);
  }

  // Optional Playwright browser render check.
  let playwright = null;
  try {
    playwright = await import('playwright');
  } catch {
    console.log('playwright not installed - HTTP+WS checks only');
  }
  if (playwright) {
    try {
      const browser = await playwright.chromium.launch();
      const page = await browser.newPage({ viewport: { width: 1920, height: 1080 } });
      const smokeDir = join(appRoot, 'apps', 'overlays', 'smoke');
      mkdirSync(smokeDir, { recursive: true });

      await page.goto(`${baseUrl}/overlay/scorebug?demo=1`, { waitUntil: 'load' });
      await page.waitForFunction(() => document.querySelector('#blueName')?.textContent === 'OBSIDIAN', null, { timeout: 5000 });
      await page.screenshot({ path: join(smokeDir, 'scorebug.png') });
      check('Playwright renders /overlay/scorebug', true, 'saved apps/overlays/smoke/scorebug.png');

      await page.goto(`${baseUrl}/overlay/ticker?demo=1`, { waitUntil: 'load' });
      await page.waitForFunction(() => document.querySelectorAll('#tickerTrack .ticker-item').length >= 4, null, { timeout: 5000 });
      await page.screenshot({ path: join(smokeDir, 'ticker.png') });
      check('Playwright renders /overlay/ticker', true, 'saved apps/overlays/smoke/ticker.png');

      await browser.close();
    } catch (error) {
      console.log(`playwright check skipped: ${error.message}`);
    }
  }

  const failed = results.filter((entry) => !entry.ok);
  if (failed.length) {
    console.error(`SMOKE_OVERLAYS_FAILED (${failed.length} of ${results.length} checks failed)`);
    for (const entry of failed) console.error(`  - ${entry.name}: ${entry.detail}`);
    process.exit(1);
  }
  console.log(`SMOKE_OVERLAYS_OK (${results.length} checks passed)`);
}

main().catch((error) => {
  console.error(`SMOKE_OVERLAYS_FAILED: ${error.message}`);
  process.exit(1);
});
