#!/usr/bin/env node
// HABIFF CAST — license and dependency contamination check (public core).
//
// Fails when the public open-core repository contains:
//   - PolyForm / GPL / AGPL license grants or SPDX identifiers,
//   - Azure or Server-World dependencies or imports,
//   - any dependency on the private habiff-cast-pro repository.
//
// Docs (README, CONTRIBUTING, CHANGELOG), LICENSE files, CI workflows and this
// checker itself are allowed to name the forbidden licenses when explaining the
// clean-room rules. Code, manifests and configs are scanned.
//
// Usage: node scripts/check-licenses.mjs

import { readdirSync, readFileSync, existsSync, statSync } from 'node:fs';
import { join, relative, extname, basename, dirname, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const IS_PRO = basename(repoRoot) === 'habiff-cast-pro';

const SKIP_DIRS = new Set([
  'node_modules', 'target', 'dist', '.wrangler', '.git', 'coverage', 'reports',
  'smoke', '.freebuff', '.cloud-attachments', '.vite', 'gen', '.next', '.turbo',
]);
const BINARY_EXT = new Set([
  '.png', '.jpg', '.jpeg', '.gif', '.ico', '.icns', '.webp', '.bmp', '.mp4', '.webm',
  '.mov', '.wav', '.mp3', '.ogg', '.dll', '.exe', '.msi', '.zip', '.gz', '.tgz', '.tar',
  '.pdf', '.db', '.sqlite', '.sqlite3', '.wasm', '.woff', '.woff2', '.ttf', '.otf',
  '.pyc', '.node', '.so', '.dylib', '.a', '.lib', '.pdb',
]);
const SKIP_FILES = new Set(['pnpm-lock.yaml', 'package-lock.json', 'Cargo.lock', 'yarn.lock', '.DS_Store']);
const MANIFEST_NAMES = new Set(['Cargo.toml', 'package.json', 'pnpm-workspace.yaml', 'wrangler.toml', 'wrangler.json', 'wrangler.jsonc']);

const LICENSE_MARKERS = [
  { re: /PolyForm/gi, label: 'PolyForm license text' },
  { re: /GNU General Public License/gi, label: 'GNU GPL text' },
  { re: /GNU Affero General Public License/gi, label: 'GNU AGPL text' },
  { re: /\b(?:AGPL|GPL)-\d\.\d\b/gi, label: 'GPL/AGPL SPDX id' },
  { re: /SPDX-License-Identifier:\s*(?:GPL|AGPL|PolyForm)/gi, label: 'forbidden SPDX identifier' },
];

const SOURCE_BANS = [
  { re: /^\s*(?:use|extern\s+crate)\s+azure\b/im, label: 'Azure Rust dependency' },
  { re: /^\s*from\s+['"]azure[\w./-]*['"]/im, label: 'Azure Python/JS import' },
  { re: /^\s*import\s+azure\b/im, label: 'Azure Python import' },
  { re: /\brequire\(\s*['"]azure[\w./-]*['"]\s*\)/, label: 'Azure JS require' },
  { re: /^\s*#include\s*[<"]azure\//im, label: 'Azure C/C++ include' },
];

const PUBLIC_ONLY_SOURCE_BANS = [
  { re: /^\s*(?:use|extern\s+crate)\s+cast_pro_plugin\b/im, label: 'Pro plugin dependency in public core' },
  { re: /^\s*from\s+['"]cast-pro-plugin['"]/im, label: 'Pro plugin dependency in public core' },
];

function isPolicyFile(rel) {
  if (rel === 'scripts/check-licenses.mjs') return true;
  if (rel.startsWith('.github/')) return true;
  if (/^LICENSE/.test(basename(rel))) return true;
  if (/^(README|CONTRIBUTING|CHANGELOG)\.md$/i.test(rel)) return true;
  return false;
}

function* walk(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    const rel = relative(repoRoot, full).split(sep).join('/');
    if (entry.isDirectory()) {
      if (SKIP_DIRS.has(entry.name)) continue;
      yield* walk(full);
    } else if (entry.isFile()) {
      yield { full, rel };
    }
  }
}

const hits = [];
const policyErrors = [];
let scanned = 0;

if (!IS_PRO) {
  for (const required of ['LICENSE-MIT', 'LICENSE-APACHE']) {
    if (!existsSync(join(repoRoot, required))) policyErrors.push(`missing ${required}`);
  }
  const rootCargo = existsSync(join(repoRoot, 'Cargo.toml')) ? readFileSync(join(repoRoot, 'Cargo.toml'), 'utf8') : '';
  if (!/license\s*=\s*"MIT OR Apache-2\.0"/.test(rootCargo)) {
    policyErrors.push('root Cargo.toml must declare license = "MIT OR Apache-2.0"');
  }
} else {
  const lic = join(repoRoot, 'LICENSE-PROPRIETARY');
  if (!existsSync(lic)) {
    policyErrors.push('missing LICENSE-PROPRIETARY');
  } else if (!/All Rights Reserved/i.test(readFileSync(lic, 'utf8'))) {
    policyErrors.push('LICENSE-PROPRIETARY must contain "All Rights Reserved"');
  }
}

for (const { full, rel } of walk(repoRoot)) {
  const name = basename(rel);
  if (SKIP_FILES.has(name)) continue;
  if (BINARY_EXT.has(extname(rel).toLowerCase())) continue;
  let text;
  try {
    if (statSync(full).size > 2_000_000) continue;
    text = readFileSync(full, 'utf8');
  } catch {
    continue;
  }
  if (text.includes('\u0000')) continue;
  scanned += 1;

  const lines = text.split(/\r?\n/);
  const isManifest = MANIFEST_NAMES.has(name);

  // 1. License text markers (code, manifests, configs — not policy docs).
  if (!isPolicyFile(rel)) {
    for (let i = 0; i < lines.length; i++) {
      for (const marker of LICENSE_MARKERS) {
        marker.re.lastIndex = 0;
        if (marker.re.test(lines[i])) {
          hits.push({ rel, line: i + 1, label: marker.label, text: lines[i].trim().slice(0, 160) });
        }
      }
    }
  }

  // 2. Manifest dependency checks.
  if (isManifest) {
    for (let i = 0; i < lines.length; i++) {
      const trimmed = lines[i].trim();
      if (trimmed.startsWith('#') || trimmed.startsWith('//') || trimmed.startsWith('--')) continue;
      if (/azure|server-world/i.test(trimmed)) {
        hits.push({ rel, line: i + 1, label: 'Azure / Server-World dependency or reference in manifest', text: trimmed.slice(0, 160) });
      }
      if (!IS_PRO && /habiff[-_]cast[-_]pro|cast-pro-plugin/i.test(trimmed)) {
        hits.push({ rel, line: i + 1, label: 'public core must not depend on habiff-cast-pro', text: trimmed.slice(0, 160) });
      }
    }
  } else {
    // 3. Source import checks.
    for (let i = 0; i < lines.length; i++) {
      for (const ban of SOURCE_BANS) {
        if (ban.re.test(lines[i])) {
          hits.push({ rel, line: i + 1, label: ban.label, text: lines[i].trim().slice(0, 160) });
        }
      }
      if (!IS_PRO) {
        for (const ban of PUBLIC_ONLY_SOURCE_BANS) {
          if (ban.re.test(lines[i])) {
            hits.push({ rel, line: i + 1, label: ban.label, text: lines[i].trim().slice(0, 160) });
          }
        }
      }
    }
  }
}

hits.sort((a, b) => a.rel.localeCompare(b.rel) || a.line - b.line);

const repoLabel = IS_PRO ? 'habiff-cast-pro' : 'habiff-cast';
for (const err of policyErrors) {
  console.error(`${repoLabel}: POLICY ${err}`);
}
for (const hit of hits) {
  console.error(`${repoLabel}: ${hit.rel}:${hit.line}: [${hit.label}] ${hit.text}`);
}

if (hits.length > 0 || policyErrors.length > 0) {
  console.error(`LICENSE_CHECK_FAILED repo=${repoLabel} files=${scanned} hits=${hits.length} policy_errors=${policyErrors.length}`);
  process.exit(1);
}

console.log(`LICENSE_CHECK_OK files=${scanned} repo=${repoLabel} mode=${IS_PRO ? 'proprietary' : 'open-core'}`);
