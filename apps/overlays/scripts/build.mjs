// Copies the static overlay bundle into dist/ for packaging or serving.
// No bundler is required: the bundle is plain HTML/CSS/JS and renders offline.
import { cpSync, mkdirSync, rmSync, readdirSync, statSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const appRoot = join(dirname(fileURLToPath(import.meta.url)), '..');
const distRoot = join(appRoot, 'dist');

rmSync(distRoot, { recursive: true, force: true });
mkdirSync(join(distRoot, 'overlay'), { recursive: true });
mkdirSync(join(distRoot, 'assets'), { recursive: true });

cpSync(join(appRoot, 'overlay'), join(distRoot, 'overlay'), { recursive: true });
cpSync(join(appRoot, 'assets'), join(distRoot, 'assets'), { recursive: true });

function walk(dir) {
  const out = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) out.push(...walk(full));
    else out.push(full);
  }
  return out;
}

const files = walk(distRoot);
let bytes = 0;
for (const file of files) {
  bytes += statSync(file).size;
  console.log(`  ${relative(appRoot, file)}`);
}
console.log(`OVERLAY_BUILD_OK ${files.length} files, ${(bytes / 1024).toFixed(1)} KB -> dist/`);
