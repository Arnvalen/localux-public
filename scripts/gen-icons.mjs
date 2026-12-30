// Génère frontend/icon-192.png et frontend/icon-512.png (ampoule stylisée sur fond uni), et les icônes des
// raccourcis « Tout allumer » (ampoule allumée) et « Tout éteindre » (ampoule éteinte), en 96 et 192 px.
// Usage : node scripts/gen-icons.mjs
// Le motif reste dans la zone sûre centrale (80 %) pour rester lisible une fois masqué.
import { deflateSync, crc32 } from 'node:zlib';
import { writeFileSync, mkdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const outDir = join(dirname(fileURLToPath(import.meta.url)), '..', 'frontend');
mkdirSync(outDir, { recursive: true });

const BG = [0x14, 0x18, 0x1f];
const GLOW = [0xff, 0xb7, 0x4d];
const BASE = [0xc9, 0xd1, 0xdc];
const UNLIT = [0x5c, 0x66, 0x73];

const smooth = (d, edge) => Math.min(1, Math.max(0, 0.5 - d / edge));
const mix = (a, b, t) => a.map((v, i) => Math.round(v * (1 - t) + b[i] * t));

function pixel(u, v, px, lit = true) {
  // u, v dans [0, 1] ; px = taille d'un pixel dans ce repère.
  let color = BG;
  const bulb = Math.hypot(u - 0.5, v - 0.42) - 0.2;
  if (lit) {
    const halo = Math.max(0, 1 - Math.hypot(u - 0.5, v - 0.42) / 0.36);
    color = mix(color, GLOW, 0.18 * halo * halo);
  }
  color = mix(color, lit ? GLOW : UNLIT, smooth(bulb, px));
  // Culot : rectangle arrondi sous l'ampoule.
  const dx = Math.abs(u - 0.5) - 0.085;
  const dy = Math.abs(v - 0.7) - 0.045;
  const rect = Math.hypot(Math.max(dx, 0), Math.max(dy, 0)) + Math.min(Math.max(dx, dy), 0) - 0.02;
  return mix(color, BASE, smooth(rect, px));
}

function png(size, lit = true) {
  const rows = [];
  for (let y = 0; y < size; y++) {
    const row = Buffer.alloc(1 + size * 4);
    for (let x = 0; x < size; x++) {
      const [r, g, b] = pixel((x + 0.5) / size, (y + 0.5) / size, 1 / size, lit);
      row.set([r, g, b, 255], 1 + x * 4);
    }
    rows.push(row);
  }
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type, 'ascii'), data]);
    const head = Buffer.alloc(4);
    head.writeUInt32BE(data.length);
    const tail = Buffer.alloc(4);
    tail.writeUInt32BE(crc32(body));
    return Buffer.concat([head, body, tail]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr.set([8, 6, 0, 0, 0], 8); // 8 bits, RGBA
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(Buffer.concat(rows), { level: 9 })),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

for (const size of [192, 512]) {
  writeFileSync(join(outDir, `icon-${size}.png`), png(size));
  console.log(`icon-${size}.png`);
}
for (const size of [96, 192]) {
  for (const [name, lit] of [['on', true], ['off', false]]) {
    writeFileSync(join(outDir, `shortcut-${name}-${size}.png`), png(size, lit));
    console.log(`shortcut-${name}-${size}.png`);
  }
}
