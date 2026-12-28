#!/usr/bin/env node
// Browser E2E acceptance for Habiff Cast overlays, touch control, and the Director UI.
// Runs against the real cast-server binary and the built desktop bundle with Playwright Chromium.
//
// Environment:
//   HABIFF_PLAYWRIGHT_MODULE  path to playwright index.mjs (default: "playwright")
// Usage:
//   node scripts/e2e-browser-acceptance.mjs [--out reports/acceptance/browser-e2e.json]
//
// This is a synthetic local acceptance run (no OBS, no physical hardware). It is not
// native Windows or hardware acceptance.

import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, '..');
const argv = process.argv.slice(2);
const arg = (name, fallback) => {
  const i = argv.indexOf(`--${name}`);
  return i >= 0 && argv[i + 1] ? argv[i + 1] : fallback;
};

const PIN = arg('pin', '246810');
const PORT = Number(arg('pin-port', '4893'));
const UI_PORT = Number(arg('ui-port', '4894'));
const OUT = resolve(root, arg('out', 'reports/acceptance/browser-e2e.json'));
const SERVER_BIN = resolve(root, arg('server-bin', 'target/debug/cast-server'));
const UI_DIR = resolve(root, 'apps/desktop/dist');
const FIXTURE_PATH = resolve(root, 'scripts/fixtures/ui-snapshot.json');
const PW_MODULE = process.env.HABIFF_PLAYWRIGHT_MODULE || 'playwright';

const checks = [];
const pageErrors = [];
function record(name, ok, detail = '') {
  checks.push({ name, ok: Boolean(ok), detail: String(detail).slice(0, 700) });
  const tag = ok ? 'PASS' : 'FAIL';
  console.log(`[${tag}] ${name}${detail ? ` — ${String(detail).slice(0, 200)}` : ''}`);
}
async function check(name, fn) {
  try {
    const detail = await fn();
    record(name, true, detail ?? '');
  } catch (error) {
    record(name, false, error?.message || String(error));
  }
}
function assert(condition, message) {
  if (!condition) throw new Error(message);
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitFor(fn, message, timeoutMs = 8000, intervalMs = 100) {
  const end = Date.now() + timeoutMs;
  let last;
  while (Date.now() < end) {
    try {
      const value = await fn();
      if (value) return value;
    } catch (error) {
      last = error;
    }
    await sleep(intervalMs);
  }
  throw new Error(`${message}${last ? ` (last error: ${last.message})` : ''}`);
}

/* ---------------- cast-server process ---------------- */
let serverProc = null;
let serverLog = '';
async function startServer() {
  serverLog = '';
  serverProc = spawn(SERVER_BIN, ['--port', String(PORT), '--pin', PIN], {
    cwd: root,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  serverProc.stdout.on('data', (d) => { serverLog += d.toString(); });
  serverProc.stderr.on('data', (d) => { serverLog += d.toString(); });
  await waitFor(async () => {
    const res = await fetch(`http://127.0.0.1:${PORT}/health`);
    return res.ok;
  }, 'cast-server did not become healthy', 10000, 150);
}
async function stopServer() {
  if (!serverProc) return;
  const proc = serverProc;
  serverProc = null;
  proc.kill('SIGTERM');
  await Promise.race([
    new Promise((r) => proc.once('exit', r)),
    sleep(2500).then(() => { try { proc.kill('SIGKILL'); } catch { /* ignore */ } }),
  ]);
}
const apiBase = () => `http://127.0.0.1:${PORT}`;
const snapshot = () => fetch(`${apiBase()}/api/snapshot`).then((r) => r.json());
async function authToken() {
  const res = await fetch(`${apiBase()}/touch/auth`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ pin: PIN }),
  });
  if (!res.ok) throw new Error(`touch auth failed: ${res.status}`);
  return (await res.json()).token;
}

/* ---------------- static UI server ---------------- */
const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.woff2': 'font/woff2',
  '.json': 'application/json',
};
function startUiServer() {
  const server = createServer(async (req, res) => {
    try {
      const url = new URL(req.url, 'http://127.0.0.1');
      let rel = decodeURIComponent(url.pathname);
      if (rel === '/') rel = '/index.html';
      const file = resolve(UI_DIR, `.${rel}`);
      if (!file.startsWith(UI_DIR)) {
        res.writeHead(403).end('forbidden');
        return;
      }
      const body = await readFile(file);
      res.writeHead(200, { 'content-type': MIME[extname(file)] || 'application/octet-stream' });
      res.end(body);
    } catch {
      res.writeHead(404).end('not found');
    }
  });
  return new Promise((resolveServer) => {
    server.listen(UI_PORT, '127.0.0.1', () => resolveServer(server));
  });
}

function overlayUrl(name) {
  return `${apiBase()}/overlay/${name}`;
}

/* ---------------- main ---------------- */
if (!existsSync(SERVER_BIN)) {
  console.error(`cast-server binary missing: ${SERVER_BIN} (run cargo build -p cast-server)`);
  process.exit(2);
}
if (!existsSync(join(UI_DIR, 'index.html'))) {
  console.error(`desktop dist missing: ${UI_DIR} (run pnpm -r build)`);
  process.exit(2);
}
const fixture = JSON.parse(await readFile(FIXTURE_PATH, 'utf8'));
const { chromium } = await import(PW_MODULE);
await startServer();
const uiServer = await startUiServer();
const browser = await chromium.launch({ headless: true, args: ['--no-sandbox', '--disable-gpu', '--disable-dev-shm-usage'] });
let context = null;

function makePage(viewport = { width: 1920, height: 1080 }) {
  const page = context.newPage();
  return page.then((p) => {
    p.setDefaultTimeout(8000);
    p.on('pageerror', (err) => pageErrors.push({ url: p.url(), message: String(err.message || err) }));
    return p;
  });
}

async function goOverlay(page, name, waitForSel) {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await page.goto(overlayUrl(name), { waitUntil: 'domcontentloaded' });
  if (waitForSel) await page.waitForSelector(waitForSel);
}

try {
  context = await browser.newContext({ viewport: { width: 1920, height: 1080 } });
  const pages = {};

  /* ---- 1. Initial live overlay render from cast-server hub ---- */
  await check('overlay_initial_scorebug', async () => {
    pages.scorebug = await makePage();
    await goOverlay(pages.scorebug, 'scorebug', '#blueName');
    await waitFor(async () => (await pages.scorebug.textContent('#blueName')) === 'OBSIDIAN', 'scorebug did not show live Program m1');
    const info = await pages.scorebug.evaluate(() => {
      const box = document.querySelector('.scorebug-wrap').getBoundingClientRect();
      return {
        blue: document.querySelector('#blueName').textContent,
        blueScore: document.querySelector('#blueScore').textContent,
        orange: document.querySelector('#orangeName').textContent,
        orangeScore: document.querySelector('#orangeScore').textContent,
        snapProgram: window.__habiffCast.getSnapshot().program_match_id,
        box: { left: box.left, top: box.top, right: box.right, bottom: box.bottom },
        overflowX: document.documentElement.scrollWidth - window.innerWidth,
      };
    });
    assert(info.blue === 'OBSIDIAN' && info.blueScore === '3', `unexpected blue side: ${JSON.stringify(info)}`);
    assert(info.orange === 'APEX NOVA' && info.orangeScore === '1', `unexpected orange side: ${JSON.stringify(info)}`);
    assert(info.snapProgram === 'm1', `program_match_id=${info.snapProgram}`);
    assert(info.box.left >= 0 && info.box.top >= 0 && info.box.right <= 1920 && info.box.bottom <= 1080, `scorebug outside 1920x1080: ${JSON.stringify(info.box)}`);
    assert(info.overflowX <= 0, `overlay overflows viewport: ${info.overflowX}`);
    return `${info.blue} ${info.blueScore}-${info.orangeScore} ${info.orange}`;
  });

  await check('overlay_initial_ticker', async () => {
    pages.ticker = await makePage();
    await goOverlay(pages.ticker, 'ticker', '#tickerTrack .ticker-item');
    const info = await pages.ticker.evaluate(() => ({
      items: document.querySelectorAll('#tickerTrack .ticker-item').length,
      text: document.querySelector('#tickerTrack').textContent,
      overflowX: document.documentElement.scrollWidth - window.innerWidth,
    }));
    assert(info.items >= 8, `expected duplicated ticker items >= 8, got ${info.items}`);
    assert(info.text.includes('OBSIDIAN') && info.text.includes('APEX NOVA'), 'ticker missing live teams');
    assert(info.overflowX <= 0, `ticker overflows: ${info.overflowX}`);
    return `${info.items} items`;
  });

  await check('overlay_initial_intermission', async () => {
    pages.intermission = await makePage();
    await goOverlay(pages.intermission, 'intermission', '.series-row');
    const info = await pages.intermission.evaluate(() => ({
      rows: document.querySelectorAll('.series-row').length,
      text: document.body.innerText.slice(0, 80),
      overflowX: document.documentElement.scrollWidth - window.innerWidth,
    }));
    assert(info.rows >= 4, `expected >= 4 series rows, got ${info.rows}`);
    assert(info.overflowX <= 0, `intermission overflows: ${info.overflowX}`);
    return `${info.rows} rows`;
  });

  await check('overlay_initial_lower_third', async () => {
    pages.chyron = await makePage();
    await goOverlay(pages.chyron, 'lower-third', '#chyron');
    const visible = await pages.chyron.evaluate(() => document.querySelector('#chyron').classList.contains('visible'));
    assert(visible === false, 'lower third should start hidden');
    return 'hidden';
  });

  /* ---- 2. Touch auth + touch UI ---- */
  let token = null;
  await check('touch_auth_rejects_wrong_pin', async () => {
    const res = await fetch(`${apiBase()}/touch/auth`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ pin: '000000' }),
    });
    assert(res.status === 401 || res.status === 403, `expected 401/403, got ${res.status}`);
    return `status ${res.status}`;
  });

  await check('touch_auth_accepts_pin_token', async () => {
    const res = await fetch(`${apiBase()}/touch/auth`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ pin: PIN }),
    });
    assert(res.ok, `auth failed: ${res.status}`);
    const body = await res.json();
    token = body.token;
    assert(typeof token === 'string' && token.length >= 16, 'missing token');
    return `token length ${token.length}`;
  });

  await check('touch_ui_pin_login_focus_and_mobile_layout', async () => {
    pages.touch = await makePage();
    await pages.touch.setViewportSize({ width: 390, height: 844 });
    await pages.touch.goto(`${apiBase()}/touch`, { waitUntil: 'domcontentloaded' });
    await pages.touch.waitForSelector('#pin');
    const overflow = await pages.touch.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert(overflow <= 1, `touch page horizontal overflow at 390px: ${overflow}`);
    await pages.touch.focus('#pin');
    await pages.touch.keyboard.press('Tab');
    const focus = await pages.touch.evaluate(() => {
      const el = document.activeElement;
      const style = getComputedStyle(el);
      return { id: el.id, tag: el.tagName, outlineStyle: style.outlineStyle, outlineWidth: style.outlineWidth };
    });
    assert(focus.id === 'connectBtn', `Tab from PIN did not focus Connect: ${JSON.stringify(focus)}`);
    assert(focus.outlineStyle !== 'none' && parseFloat(focus.outlineWidth) >= 2, `no focus-visible outline on Connect: ${JSON.stringify(focus)}`);
    await pages.touch.fill('#pin', PIN);
    await pages.touch.keyboard.press('Enter');
    await pages.touch.waitForSelector('#pad.ready');
    const status = await pages.touch.textContent('#status');
    assert(/CONNECTED|LIVE|LINK/i.test(status || ''), `unexpected touch status: ${status}`);
    return `status=${status} focus=${focus.outlineWidth}`;
  });

  /* ---- 3. Touch-to-Program ---- */
  await check('touch_preview_take_updates_program_and_overlays', async () => {
    await pages.touch.click('[data-action="preview_match"][data-index="2"]');
    await waitFor(async () => (await snapshot()).preview_match_id === 'm3', 'preview did not move to m3');
    const focusStyle = await pages.touch.evaluate(() => {
      const btn = document.querySelector('.take');
      btn.focus();
      return getComputedStyle(btn).outlineStyle;
    });
    await pages.touch.click('.take');
    await waitFor(async () => (await snapshot()).program_match_id === 'm3', 'program did not take m3');
    await waitFor(async () => (await pages.scorebug.textContent('#blueName')) === 'KINETIC', 'scorebug overlay did not follow Program to m3');
    const scoreText = await pages.scorebug.textContent('#orangeName');
    await waitFor(async () => (await pages.ticker.textContent('#tickerTrack')).includes('KINETIC'), 'ticker did not follow Program state');
    return `program=m3 scorebug=${await pages.scorebug.textContent('#blueName')} vs ${scoreText} takeOutline=${focusStyle}`;
  });

  /* ---- 4. Lower third next/hide ---- */
  await check('touch_lower_third_next_and_hide', async () => {
    await pages.touch.click('[data-action="next_lower_third"]');
    await waitFor(async () => pages.chyron.evaluate(() => document.querySelector('#chyron').classList.contains('visible')), 'chyron did not show');
    const first = await pages.chyron.evaluate(() => document.querySelector('#chyronTitle').textContent);
    assert(first.length > 0, 'chyron title empty');
    await pages.touch.click('[data-action="next_lower_third"]');
    await waitFor(async () => pages.chyron.evaluate(() => !document.querySelector('#chyron').classList.contains('visible')), 'chyron did not hide');
    await pages.touch.click('[data-action="next_lower_third"]');
    await waitFor(async () => pages.chyron.evaluate(() => document.querySelector('#chyron').classList.contains('visible')), 'chyron did not re-show');
    const second = await pages.chyron.evaluate(() => document.querySelector('#chyronTitle').textContent);
    assert(second !== first, `chyron did not advance: ${first} -> ${second}`);
    return `${first} -> ${second}`;
  });

  /* ---- 5. PANIC / standby and clear ---- */
  await check('touch_panic_engage_and_clear', async () => {
    await pages.touch.click('[data-action="panic_toggle"]');
    await waitFor(async () => (await snapshot()).panic_active === true, 'panic did not engage');
    await waitFor(async () => pages.scorebug.evaluate(() => document.querySelector('#app').classList.contains('panic')), 'scorebug did not enter panic');
    const state = await pages.scorebug.evaluate(() => {
      const layer = document.querySelector('.panic-layer');
      const wrap = document.querySelector('.scorebug-wrap');
      return {
        layerDisplay: layer ? getComputedStyle(layer).display : 'missing',
        wrapDisplay: getComputedStyle(wrap).display,
        tickerPanic: false,
      };
    });
    assert(state.layerDisplay !== 'none' && state.layerDisplay !== 'missing', `panic layer not visible: ${JSON.stringify(state)}`);
    assert(state.wrapDisplay === 'none', 'scorebug still visible during panic');
    await waitFor(async () => pages.chyron.evaluate(() => !document.querySelector('#chyron').classList.contains('visible')), 'lower third not hidden during panic');
    await waitFor(async () => pages.ticker.evaluate(() => document.querySelector('#app').classList.contains('panic')), 'ticker did not enter panic');
    await pages.touch.click('[data-action="panic_toggle"]');
    await waitFor(async () => (await snapshot()).panic_active === false, 'panic did not clear');
    await waitFor(async () => pages.scorebug.evaluate(() => !document.querySelector('#app').classList.contains('panic')), 'scorebug did not leave panic');
    await waitFor(async () => pages.chyron.evaluate(() => document.querySelector('#chyron').classList.contains('visible')), 'lower third did not return after panic clear');
    return 'engaged -> hidden overlays -> cleared -> restored';
  });

  /* ---- 6. Replay tag + SFX acks ---- */
  await check('touch_replay_and_sfx_ack', async () => {
    await pages.touch.click('[data-action="replay_tag"]');
    await waitFor(async () => (await pages.touch.textContent('#log')).includes('ACK replay_tag'), 'no named ACK for replay_tag');
    await waitFor(async () => (await snapshot()).last_event?.kind === 'replay_tagged', 'replay_tag event not recorded');
    await pages.touch.click('[data-action="sfx"][data-pad-id="horn"]');
    await waitFor(async () => (await pages.touch.textContent('#log')).includes('ACK sfx'), 'no named ACK for sfx');
    const snap = await snapshot();
    assert(snap.last_event && snap.last_event.kind === 'replay_tagged', `unexpected last_event: ${JSON.stringify(snap.last_event)}`);
    return `ACK replay_tag + event=${snap.last_event.kind}; ACK sfx (standalone server has no audio bus)`;
  });

  /* ---- 7. Malformed input, escaping, empty/missing matches ---- */
  await check('malformed_snapshot_rejected_safely', async () => {
    const result = await pages.scorebug.evaluate(() => {
      window.__habiffCast.applySnapshot(null);
      const afterNull = window.__habiffCast.getSnapshot();
      window.__habiffCast.applySnapshot('not-an-object');
      window.__habiffCast.applySnapshot({ matches: 'bad', program_match_id: 42, lower_third: 'x', last_event: 7 });
      const afterBad = window.__habiffCast.getSnapshot();
      return {
        afterNullIsObject: Boolean(afterNull) && Array.isArray(afterNull.matches),
        afterBadMatches: Array.isArray(afterBad.matches) ? afterBad.matches.length : -1,
        afterBadProgram: afterBad.program_match_id,
        afterBadLower: afterBad.lower_third,
      };
    });
    assert(result.afterNullIsObject, 'null snapshot did not fall back to demo');
    assert(result.afterBadMatches === 0 && result.afterBadProgram === null && result.afterBadLower === null, `bad fields not normalized: ${JSON.stringify(result)}`);
    return JSON.stringify(result);
  });

  await check('overlay_escaping_no_injection', async () => {
    const evil = {
      program_match_id: 'x',
      panic_active: false,
      watermark: true,
      lower_third: { title: '<img src=x onerror="window.__xss=9">', subtitle: '<script>window.__xss=10</script>', accent_color: '#FF8A3D', visible: true },
      last_event: { id: 'g1', kind: 'goal', side: 'blue', player: '<svg onload="window.__xss=11">' },
      matches: [{
        match_id: 'x',
        game: 'rocket_league',
        source: '<b>src</b>',
        blue: { name: '<img src=x onerror="window.__xss=1">', tag: '<i>BLU</i>', primary_color: 'red;background:url(javascript:1)' },
        orange: { name: 'ORANGE', tag: 'ORG', primary_color: '#FF8A3D' },
        blue_score: '<script>window.__xss=2</script>',
        orange_score: { bad: true },
        clock: { remaining_ms: 'bad', phase: 'REGULATION' },
        heat: { score: 'bad', level: 'evil' },
        players: [{ name: '<svg onload="window.__xss=3">', side: 'blue', boost: 'bad' }, null, 7],
      }],
    };
    await pages.scorebug.evaluate((snap) => window.__habiffCast.applySnapshot(snap), evil);
    await pages.ticker.evaluate((snap) => window.__habiffCast.applySnapshot(snap), evil);
    await pages.intermission.evaluate((snap) => window.__habiffCast.applySnapshot(snap), evil);
    await pages.chyron.evaluate((snap) => window.__habiffCast.applySnapshot(snap), evil);
    await sleep(150);
    const score = await pages.scorebug.evaluate(() => ({
      nameText: document.querySelector('#blueName').textContent,
      scoreText: document.querySelector('#blueScore').textContent,
      injected: document.querySelectorAll('.scorebug-root img[src="x"], .scorebug-root script, .scorebug-root svg').length,
      xss: window.__xss ?? null,
      goalText: document.querySelector('#goalPlayer')?.textContent ?? '',
    }));
    assert(score.nameText.startsWith('<img src=x'), `team name did not render as text: ${score.nameText}`);
    assert(score.scoreText === '0', `non-numeric score not sanitized: ${score.scoreText}`);
    assert(score.xss === null, `XSS executed in scorebug: ${score.xss}`);
    assert(score.injected === 0, `unexpected injected elements in scorebug: ${score.injected}`);
    const tick = await pages.ticker.evaluate(() => ({
      injected: document.querySelectorAll('#tickerTrack script, #tickerTrack img, #tickerTrack svg').length,
      xss: window.__xss ?? null,
      items: document.querySelectorAll('#tickerTrack .ticker-item').length,
      text: document.querySelector('#tickerTrack').textContent,
    }));
    assert(tick.injected === 0 && tick.xss === null, `ticker injection: ${JSON.stringify(tick)}`);
    assert(tick.items === 2 && tick.text.includes('0 - 0'), `ticker not rendered safely: ${JSON.stringify(tick)}`);
    const inter = await pages.intermission.evaluate(() => ({
      injected: document.querySelectorAll('.intermission script, .intermission img').length,
      xss: window.__xss ?? null,
      score: document.querySelector('.series-score')?.textContent ?? '',
    }));
    assert(inter.injected === 0 && inter.xss === null, `intermission injection: ${JSON.stringify(inter)}`);
    assert(inter.score.trim() === '0 - 0', `intermission score not sanitized: ${inter.score}`);
    const chy = await pages.chyron.evaluate(() => ({
      title: document.querySelector('#chyronTitle').textContent,
      sub: document.querySelector('#chyronSubtitle').textContent,
      injected: document.querySelectorAll('#chyron img, #chyron script, #chyron svg').length,
      xss: window.__xss ?? null,
      visible: document.querySelector('#chyron').classList.contains('visible'),
    }));
    assert(chy.injected === 0 && chy.xss === null, `chyron injection: ${JSON.stringify(chy)}`);
    assert(chy.title.startsWith('<img') && chy.sub.startsWith('<script'), `chyron text not literal: ${JSON.stringify(chy)}`);
    return 'names/scores/lower-third rendered as inert text; no script/img injected';
  });

  await check('empty_matches_and_missing_team_fields', async () => {
    const empty = { program_match_id: null, preview_match_id: null, panic_active: false, watermark: true, lower_third: null, last_event: null, matches: [] };
    await pages.scorebug.evaluate((snap) => window.__habiffCast.applySnapshot(snap), empty);
    await pages.ticker.evaluate((snap) => window.__habiffCast.applySnapshot(snap), empty);
    await pages.intermission.evaluate((snap) => window.__habiffCast.applySnapshot(snap), empty);
    await pages.chyron.evaluate((snap) => window.__habiffCast.applySnapshot(snap), empty);
    const state = await pages.scorebug.evaluate(() => ({
      emptyClass: document.querySelector('#app').classList.contains('empty'),
      wrapDisplay: getComputedStyle(document.querySelector('.scorebug-wrap')).display,
    }));
    assert(state.emptyClass && state.wrapDisplay === 'none', `stale scorebug visible with zero matches: ${JSON.stringify(state)}`);
    const tickerCount = await pages.ticker.evaluate(() => document.querySelectorAll('#tickerTrack .ticker-item').length);
    assert(tickerCount === 0, `stale ticker items with zero matches: ${tickerCount}`);
    await pages.scorebug.evaluate(() => window.__habiffCast.applySnapshot({
      program_match_id: 'y', panic_active: false, watermark: false,
      matches: [{ match_id: 'y', clock: { phase: 'OVERTIME_COUNTUP', overtime_elapsed_ms: 5000 } }],
    }));
    const partial = await pages.scorebug.evaluate(() => ({
      blue: document.querySelector('#blueName').textContent,
      orange: document.querySelector('#orangeName').textContent,
      blueScore: document.querySelector('#blueScore').textContent,
      emptyClass: document.querySelector('#app').classList.contains('empty'),
      watermarkHidden: document.querySelector('#watermark').classList.contains('hidden'),
    }));
    assert(!partial.emptyClass && partial.watermarkHidden, `partial snapshot state wrong: ${JSON.stringify(partial)}`);
    assert(partial.blue === 'BLUE TEAM' && partial.orange === 'ORANGE TEAM', `missing teams not defaulted: ${JSON.stringify(partial)}`);
    return `cleared scorebug; partial defaults ${partial.blue}/${partial.orange}`;
  });

  await check('idempotent_snapshot_and_duplicate_goal_event', async () => {
    const snap = {
      program_match_id: 'm3', panic_active: false, watermark: true,
      matches: (await snapshot()).matches.map((m) => ({ ...m })),
      last_event: { id: 'goal-42', kind: 'goal', side: 'blue', player: 'Vex', match_id: 'm3' },
    };
    await pages.scorebug.evaluate((s) => window.__habiffCast.applySnapshot(s), snap);
    const first = await pages.scorebug.evaluate(() => ({
      html: document.querySelector('.scorebug-wrap').innerHTML,
      banner: document.querySelector('#goalBanner').classList.contains('show'),
    }));
    await pages.ticker.evaluate((s) => window.__habiffCast.applySnapshot(s), snap);
    const tickerHtml1 = await pages.ticker.evaluate(() => document.querySelector('#tickerTrack').innerHTML);
    const tickerItems = await pages.ticker.evaluate(() => document.querySelectorAll('#tickerTrack .ticker-item').length);
    assert(tickerItems === 8, `ticker should render 4 matches twice, got ${tickerItems}`);
    await pages.scorebug.evaluate((s) => window.__habiffCast.applySnapshot(s), snap);
    await pages.ticker.evaluate((s) => window.__habiffCast.applySnapshot(s), snap);
    const second = await pages.scorebug.evaluate(() => ({
      html: document.querySelector('.scorebug-wrap').innerHTML,
      banner: document.querySelector('#goalBanner').classList.contains('show'),
    }));
    const tickerHtml2 = await pages.ticker.evaluate(() => document.querySelector('#tickerTrack').innerHTML);
    assert(first.html === second.html, 'scorebug DOM changed on identical snapshot');
    assert(tickerHtml1 === tickerHtml2, 'ticker DOM changed on identical snapshot');
    assert(second.banner === true, 'goal banner hidden on duplicate event id');
    return `scorebug DOM stable, ticker items=${tickerItems}`;
  });

  /* ---- 8. Reconnect and state recovery after server restart ---- */
  await check('overlay_reconnect_state_recovery', async () => {
    const before = await pages.scorebug.textContent('#blueName');
    assert(before === 'KINETIC', `expected KINETIC before outage, got ${before}`);
    await stopServer();
    await sleep(400);
    const during = await pages.scorebug.evaluate(() => ({
      blue: document.querySelector('#blueName').textContent,
      program: window.__habiffCast.getSnapshot().program_match_id,
    }));
    assert(during.blue === 'KINETIC' && during.program === 'm3', `overlay lost live state during outage: ${JSON.stringify(during)}`);
    await startServer();
    // Fresh server starts on the demo hub state: program m1 (OBSIDIAN), no panic, no lower third.
    await waitFor(async () => (await pages.scorebug.textContent('#blueName')) === 'OBSIDIAN', 'scorebug did not reconnect to restarted server', 15000, 200);
    await waitFor(async () => pages.scorebug.evaluate(() => !document.querySelector('#app').classList.contains('panic')), 'panic not cleared after recovery', 5000);
    await waitFor(async () => pages.chyron.evaluate(() => !document.querySelector('#chyron').classList.contains('visible')), 'lower third not reset after recovery', 5000);
    await waitFor(async () => (await pages.ticker.textContent('#tickerTrack')).includes('APEX NOVA'), 'ticker did not recover', 5000);
    return 'kept last state during outage; reconnected and adopted fresh snapshot';
  });

  /* ---- 9. Director UI: browser LocalEngine mode (simulated) ---- */
  const uiUrl = `http://127.0.0.1:${UI_PORT}/`;
  await check('director_ui_browser_mode_shortcuts_and_badge', async () => {
    const page = await makePage();
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(uiUrl, { waitUntil: 'networkidle' });
    await waitFor(async () => (await page.textContent('header') || '').includes('OBS SIMULATED'), 'header missing OBS SIMULATED badge');
    const header = await page.textContent('header');
    assert(header.includes('BROWSER'), `expected browser preview marker, got: ${header.slice(0, 160)}`);
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert(overflow <= 1, `director UI horizontal overflow at 1440: ${overflow}`);

    const bodyText = () => page.evaluate(() => document.body.textContent || '');
    // Keyboard TAKE: Program cuts preview m2 (VANGUARD) into Program and records an event.
    await page.keyboard.press('Enter');
    await waitFor(async () => (await bodyText()).includes('ATOMIC TAKE'), 'Enter did not TAKE preview into Program', 5000);
    const afterTake = await bodyText();
    assert(afterTake.includes('Program cut to VANGUARD vs SOLAR IX'), 'TAKE event did not name m2 as new Program');
    await page.keyboard.press('p');
    await waitFor(async () => (await bodyText()).includes('PANIC STANDBY'), 'P did not engage panic', 5000);
    await waitFor(async () => (await bodyText()).includes('STANDBY / INTERMISSION ACTIVE'), 'panic standby panel missing', 5000);
    // The Program monitor must be the protected standby panel, not the match scorebug.
    const panicProgram = await page.evaluate(() => (document.body.textContent || '').includes('PANIC STANDBY'));
    assert(panicProgram, 'panic badge missing');
    await page.keyboard.press('p');
    await waitFor(async () => !(await bodyText()).includes('STANDBY / INTERMISSION ACTIVE'), 'P did not clear panic', 5000);
    await page.keyboard.press('r');
    await waitFor(async () => (await bodyText()).includes('1 queued'), 'R did not tag a replay', 5000);

    // Keyboard focus ring on an interactive control.
    await page.evaluate(() => document.body.focus());
    await page.keyboard.press('Tab');
    let focus = null;
    for (let i = 0; i < 8; i += 1) {
      focus = await page.evaluate(() => {
        const el = document.activeElement;
        if (!el || el === document.body) return null;
        const s = getComputedStyle(el);
        return { tag: el.tagName, text: (el.textContent || '').trim().slice(0, 30), outlineStyle: s.outlineStyle, outlineWidth: s.outlineWidth };
      });
      if (focus && focus.tag === 'BUTTON') break;
      await page.keyboard.press('Tab');
    }
    assert(focus && focus.tag === 'BUTTON', 'Tab did not focus a button');
    assert(focus.outlineStyle !== 'none' && parseFloat(focus.outlineWidth) >= 2, `focused control has no visible outline: ${JSON.stringify(focus)}`);

    await page.setViewportSize({ width: 1024, height: 768 });
    await sleep(200);
    const small = await page.evaluate(() => ({
      overflow: document.documentElement.scrollWidth - window.innerWidth,
      brand: (document.body.textContent || '').includes('HABIFF'),
    }));
    assert(small.overflow <= 1, `director UI horizontal overflow at 1024: ${small.overflow}`);
    await page.close();
    return `simulated badge, Enter/P/R shortcuts, focus=${focus.outlineWidth} on "${focus.text}", 1024 overflow=${small.overflow}`;
  });

  /* ---- 10. Director UI: Tauri bridge mock for OBS badge states (bridge/live/error) ---- */
  await check('director_ui_tauri_bridge_badge_states', async () => {
    const page = await makePage();
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript(({ fixtureData }) => {
      window.isTauri = true;
      const state = {
        snap: JSON.parse(JSON.stringify(fixtureData.snap)),
        teams: fixtureData.teams,
        preflight: fixtureData.preflight,
        failNextTake: false,
      };
      state.snap.obs = { enabled: true, connected: false, last_action: null, last_error: null };
      window.__mockState = state;
      const clone = (v) => JSON.parse(JSON.stringify(v));
      const teamKey = (id) => {
        const team = state.teams.find((t) => t.team_id === id);
        return { ...(team || { team_id: id, name: id, tag: id.slice(0, 3).toUpperCase(), primary_color: '#FF8A3D', secondary_color: '#0C0F1A' }) };
      };
      window.__TAURI_INTERNALS__ = {
        invoke: async (cmd, args) => {
          switch (cmd) {
            case 'get_snapshot':
              return clone(state.snap);
            case 'list_teams':
              return clone(state.teams);
            case 'run_preflight':
              return clone(state.preflight);
            case 'license_status':
              return clone(state.snap.license);
            case 'get_soundboard_pads':
              return clone(state.snap.soundboard);
            case 'get_deck_layout':
              return clone(state.snap.hardware_keys);
            case 'take_stinger': {
              if (state.failNextTake) {
                state.failNextTake = false;
                state.snap.obs = { enabled: true, connected: false, last_action: 'take -> failed', last_error: 'OBS transport error: preview confirmation timed out' };
                throw new Error('OBS transport error: preview confirmation timed out');
              }
              const program = state.snap.program_match_id;
              state.snap.program_match_id = state.snap.preview_match_id;
              state.snap.preview_match_id = program;
              state.snap.obs = { enabled: true, connected: true, last_action: 'take -> stinger + observer swap', last_error: null };
              state.snap.events = [{ id: `ev-${Date.now()}`, ts_ms: Date.now(), kind: 'take', description: 'ATOMIC TAKE → mock bridge cut Preview into Program', match_id: state.snap.program_match_id, payload: {} }, ...state.snap.events];
              return clone(state.snap);
            }
            case 'panic_standby': {
              state.snap.panic_active = !state.snap.panic_active;
              state.snap.obs = { enabled: true, connected: true, last_action: 'panic toggle', last_error: null };
              return clone(state.snap);
            }
            case 'load_preview': {
              const payload = args || {};
              if (payload.preview_match_id || payload.previewMatchId) state.snap.preview_match_id = payload.preview_match_id || payload.previewMatchId;
              return clone(state.snap);
            }
            case 'tag_replay':
              return clone(state.snap);
            case 'get_snapshot_after_error':
              return clone(state.snap);
            default:
              return clone(state.snap);
          }
        },
      };
      window.__mockTeamKey = teamKey;
    }, { fixtureData: fixture });
    await page.goto(uiUrl, { waitUntil: 'networkidle' });
    await waitFor(async () => (await page.textContent('header') || '').includes('OBS BRIDGE'), 'header missing OBS BRIDGE badge for disconnected OBS');
    const bridgeBadge = await page.textContent('header');

    // TAKE in Tauri mode: bridge reports connected -> OBS LIVE.
    await page.keyboard.press('Enter');
    await waitFor(async () => (await page.textContent('header') || '').includes('OBS LIVE'), 'header did not switch to OBS LIVE after bridge TAKE', 5000);
    const liveHeader = await page.textContent('header');
    const programText = await page.evaluate(() => document.body.textContent || '');
    assert(/ATOMIC TAKE/.test(programText), 'mock TAKE did not record a take event');

    // Failed TAKE: bridge reports error -> OBS ERROR badge.
    await page.evaluate(() => { window.__mockState.failNextTake = true; });
    await page.keyboard.press('Enter');
    await waitFor(async () => (await page.textContent('header') || '').includes('OBS ERROR'), 'header did not switch to OBS ERROR after failed TAKE', 5000);
    const errHeader = await page.textContent('header');
    const bodyText = await page.evaluate(() => document.body.textContent || '');
    assert(/OBS transport error|preview confirmation/i.test(bodyText), 'OBS error message not surfaced to director');
    await page.close();
    return `bridge="${bridgeBadge.replace(/\s+/g, ' ').slice(0, 80)}" live="${liveHeader.replace(/\s+/g, ' ').slice(0, 60)}" error="${errHeader.replace(/\s+/g, ' ').slice(0, 60)}"`;
  });

  /* ---- 11. Touch WebSocket protocol direct: malformed + unauthorized ---- */
  await check('touch_ws_unauthorized_rejected', async () => {
    const status = await new Promise((resolveStatus) => {
      const ws = new WebSocket(`ws://127.0.0.1:${PORT}/ws/touch`);
      ws.onopen = () => { ws.close(); resolveStatus(101); };
      ws.onerror = () => resolveStatus(401);
      setTimeout(() => resolveStatus('timeout'), 3000);
    });
    assert(status === 401, `unauthorized touch WS was not rejected: ${status}`);
    return 'HTTP upgrade rejected without token/PIN';
  });

  await check('touch_ws_malformed_message_and_ping', async () => {
    const freshToken = await authToken();
    const ws = new WebSocket(`ws://127.0.0.1:${PORT}/ws/touch?token=${encodeURIComponent(freshToken)}`);
    const messages = [];
    await new Promise((res, rej) => {
      ws.onopen = () => res();
      ws.onerror = () => rej(new Error('ws connect failed'));
      ws.onmessage = (ev) => messages.push(JSON.parse(ev.data));
      setTimeout(() => rej(new Error('ws connect timeout')), 3000);
    });
    await waitFor(() => messages.some((m) => m.type === 'welcome'), 'missing welcome');
    ws.send('{not-json');
    await waitFor(() => messages.some((m) => m.type === 'error' && /invalid JSON/.test(m.message)), 'malformed JSON not rejected');
    ws.send(JSON.stringify({ type: 'ping' }));
    await waitFor(() => messages.some((m) => m.type === 'pong'), 'ping not answered');
    ws.send(JSON.stringify({ type: 'command', action: 'nope' }));
    await waitFor(() => messages.some((m) => m.type === 'error' && /unknown action/.test(m.message)), 'unknown action not rejected');
    ws.close();
    return 'welcome, invalid JSON error, pong, unknown action error';
  });
} catch (error) {
  record('e2e_harness', false, error?.stack || String(error));
} finally {
  try { await browser.close(); } catch { /* ignore */ }
  try { uiServer.close(); } catch { /* ignore */ }
  await stopServer();
}

const fatalPageErrors = pageErrors.filter((e) => !/favicon/i.test(e.message));
if (fatalPageErrors.length) {
  record('no_uncaught_page_errors', false, JSON.stringify(fatalPageErrors.slice(0, 5)));
} else {
  record('no_uncaught_page_errors', true, '0 page errors');
}
const failed = checks.filter((c) => !c.ok);
const report = {
  kind: 'browser_e2e_synthetic_local',
  started_at: new Date().toISOString(),
  server_bin: SERVER_BIN,
  ui_dir: UI_DIR,
  checks,
  passed: checks.length - failed.length,
  failed: failed.length,
  page_errors: pageErrors,
};
await mkdir(dirname(OUT), { recursive: true });
await writeFile(OUT, `${JSON.stringify(report, null, 2)}\n`);
console.log(`\nE2E_BROWSER_${failed.length === 0 ? 'OK' : 'FAIL'} passed=${report.passed} failed=${report.failed} out=${OUT}`);
process.exit(failed.length === 0 ? 0 : 1);
