// Validates the static overlay bundle: required files, transparency, local-only
// assets, no external network fetches, correct data-overlay attributes.
import { readFileSync, existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const appRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const errors = [];

function read(rel) {
  const path = join(appRoot, rel);
  if (!existsSync(path)) {
    errors.push(`missing file: ${rel}`);
    return '';
  }
  return readFileSync(path, 'utf8');
}

const overlayNames = ['scorebug', 'ticker', 'intermission', 'lower-third'];
const htmlFiles = overlayNames.map((name) => `overlay/${name}.html`);
const css = read('assets/overlay.css');
const js = read('assets/overlay.js');

for (const name of overlayNames) {
  const html = read(`overlay/${name}.html`);
  if (!html) continue;
  if (!html.includes(`data-overlay="${name}"`)) errors.push(`${name}.html missing data-overlay="${name}"`);
  if (!html.includes('assets/overlay.js')) errors.push(`${name}.html missing assets/overlay.js script`);
  if (!html.includes('assets/overlay.css')) errors.push(`${name}.html missing assets/overlay.css stylesheet`);
  if (!html.includes(`data-testid="${name}"`)) errors.push(`${name}.html missing data-testid="${name}"`);
  if (/https?:\/\//i.test(html)) errors.push(`${name}.html references an external URL`);
}

if (!css) errors.push('overlay.css is empty');
if (!js) errors.push('overlay.js is empty');

if (css) {
  if (!css.includes('background: transparent')) errors.push('overlay.css must keep the page background transparent');
  if (!css.includes('1920px') || !css.includes('1080px')) errors.push('overlay.css must define the 1920x1080 stage');
  if (!css.includes('--solar')) errors.push('overlay.css missing --solar design token');
  if (/@import\s+url/i.test(css)) errors.push('overlay.css must not import remote styles');
  if (/url\(\s*['"]?https?:/i.test(css)) errors.push('overlay.css must not fetch remote assets');
  if (/https?:\/\//i.test(css)) errors.push('overlay.css references an external URL');
}

if (js) {
  if (!js.includes('WebSocket')) errors.push('overlay.js must connect over WebSocket');
  if (!js.includes('ws://127.0.0.1:4880/ws/overlay')) errors.push('overlay.js missing the default local overlay WS URL');
  if (/fetch\s*\(/.test(js)) errors.push('overlay.js must not call fetch()');
  if (/https?:\/\//i.test(js)) errors.push('overlay.js references an external URL');
  for (const key of ['renderScorebug', 'renderTicker', 'renderIntermission', 'renderLowerThird']) {
    if (!js.includes(key)) errors.push(`overlay.js missing ${key}`);
  }
}

if (errors.length) {
  console.error('OVERLAY_VALIDATE_FAILED');
  for (const error of errors) console.error(`  - ${error}`);
  process.exit(1);
}

console.log(`OVERLAY_VALIDATE_OK (${htmlFiles.length} overlays, local-only assets, transparent 1920x1080 stage)`);
