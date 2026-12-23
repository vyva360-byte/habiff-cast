// Generates the Habiff Cast app icons (obsidian tile + solar orange orb) with
// zero dependencies: hand-rolled PNG encoder + single-entry ICO wrapper.
// Usage: node src-tauri/icons/generate-icons.mjs
import { deflateSync } from 'node:zlib';
import { writeFileSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));

const crcTable = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) c = crcTable[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length, 0);
  const body = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body), 0);
  return Buffer.concat([len, body, crc]);
}

function encodePng(size, pixels) {
  const stride = size * 4 + 1;
  const raw = Buffer.alloc(stride * size);
  for (let y = 0; y < size; y++) {
    raw[y * stride] = 0; // filter: none
    pixels.copy(raw, y * stride + 1, y * size * 4, (y + 1) * size * 4);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;
  const signature = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  return Buffer.concat([
    signature,
    chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(raw, { level: 9 })),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

function clamp(v) {
  return Math.max(0, Math.min(255, Math.round(v)));
}

function renderIcon(size) {
  const px = Buffer.alloc(size * size * 4);
  const radius = size * 0.125;
  const orbCx = size * 0.5;
  const orbCy = size * 0.47;
  const orbR = size * 0.27;
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const i = (y * size + x) * 4;
      // Rounded-rect distance for the obsidian tile.
      const dx = Math.max(radius - x - 0.5, x + 0.5 - (size - radius), 0);
      const dy = Math.max(radius - y - 0.5, y + 0.5 - (size - radius), 0);
      const outside = Math.sqrt(dx * dx + dy * dy) - radius;
      if (outside > 0.6) {
        px[i] = 0; px[i + 1] = 0; px[i + 2] = 0; px[i + 3] = 0;
        continue;
      }
      const edgeAlpha = outside > -0.6 ? clamp(255 * (0.6 - outside) / 1.2) : 255;
      // Tile background: vertical obsidian gradient (#0C0C0F -> #010207).
      const t = y / size;
      let r = 12 * (1 - t) + 1 * t;
      let g = 12 * (1 - t) + 2 * t;
      let b = 15 * (1 - t) + 7 * t;

      // Subtle solar rim glow.
      const gx = x - orbCx;
      const gy = y - orbCy;
      const dist = Math.sqrt(gx * gx + gy * gy) / orbR;
      const glow = Math.max(0, 1 - Math.abs(dist - 0.95) * 2.2) * 0.22;
      r += 255 * glow;
      g += 138 * glow;
      b += 61 * glow;

      // Solar orb with a radial highlight at 32%/28%.
      if (dist <= 1.02) {
        const hx = (x - (orbCx - orbR * 0.36)) / (orbR * 1.35);
        const hy = (y - (orbCy - orbR * 0.44)) / (orbR * 1.35);
        const hl = Math.max(0, 1 - Math.sqrt(hx * hx + hy * hy));
        const base = [
          [185, 72, 8],
          [255, 138, 61],
          [255, 210, 166],
        ];
        const s = Math.min(1, Math.max(0, hl * 1.15));
        const lo = [base[0][0] * (1 - s) + base[1][0] * s, base[0][1] * (1 - s) + base[1][1] * s, base[0][2] * (1 - s) + base[1][2] * s];
        const hiT = Math.max(0, s - 0.55) / 0.45;
        const col = [
          lo[0] * (1 - hiT) + base[2][0] * hiT,
          lo[1] * (1 - hiT) + base[2][1] * hiT,
          lo[2] * (1 - hiT) + base[2][2] * hiT,
        ];
        const blend = dist > 0.96 ? clamp((1.02 - dist) / 0.06 * 255) / 255 : 1;
        r = r * (1 - blend) + col[0] * blend;
        g = g * (1 - blend) + col[1] * blend;
        b = b * (1 - blend) + col[2] * blend;
      }
      // Thin solar baseline accent for small sizes.
      px[i] = clamp(r);
      px[i + 1] = clamp(g);
      px[i + 2] = clamp(b);
      px[i + 3] = edgeAlpha;
    }
  }
  return px;
}

function writePng(name, size) {
  const png = encodePng(size, renderIcon(size));
  writeFileSync(join(here, name), png);
  return png;
}

function writeIco(name, png32) {
  const dir = Buffer.alloc(6);
  dir.writeUInt16LE(0, 0);
  dir.writeUInt16LE(1, 2); // icon type
  dir.writeUInt16LE(1, 4); // one image
  const entry = Buffer.alloc(16);
  entry[0] = 32;
  entry[1] = 32;
  entry[2] = 0;
  entry[3] = 0;
  entry.writeUInt16LE(1, 4);
  entry.writeUInt16LE(32, 6);
  entry.writeUInt32LE(png32.length, 8);
  entry.writeUInt32LE(22, 12);
  writeFileSync(join(here, name), Buffer.concat([dir, entry, png32]));
}

mkdirSync(here, { recursive: true });
const png32 = writePng('32x32.png', 32);
writePng('128x128.png', 128);
writePng('128x128@2x.png', 256);
writeIco('icon.ico', png32);
console.log('ICONS_GENERATED 32x32.png 128x128.png 128x128@2x.png icon.ico');
