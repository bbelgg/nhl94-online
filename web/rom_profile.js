// rom_profile.js -- what a cartridge image is, before anyone plays it
// (docs/CUSTOM_ROMS_PLAN.md §2.2, §2.5): the original NHL Hockey '94, or a hack
// of it that the game runs interpreted, and which of our features it keeps.
//
//   const img = normalizeRom(fileBytes)    -> { bytes } or { error }: SMD files de-interleaved
//   const p = await profileRom(img.bytes)  -> { ok, why, sha, crc, size, retail, name, teams, avail, ... }
//
// The checks are the game's own (game/nhl94_spec.c nhl94_accept_interpreted_rom,
// game/nhl94_hooks.c nhl94_hooks_verify) over the same contract table
// (rom_contracts.js, generated with game/nhl94_hook_contracts.inc), so the card a
// player sees says what the game will do. Plain ES module: browser and Node.

import { CONTRACTS } from './rom_contracts.js';
import { crc32, ROM_SIZE, ROM_CRC32 } from './launch_env.js';
import { parseRoster } from './picker.js';

// Bump when anything here changes what a profile says (rooms carry it with the ROM).
export const PROFILE_VERSION = 2;   // 2: sixY
export const ROM_MIN = 0x100000, ROM_MAX = 0x400000;

// The game's feature bits (game/nhl94_hooks.h) and what the card calls them.
export const F = { CORE: 0x01, VIEW: 0x02, ZOOM: 0x04, LOCK: 0x08, CLASSIC4: 0x10, FMT4V4: 0x20, BUILDS: 0x40 };
export const F_ALL = 0x7f;
// The names the Controls panel uses (keys.js). LOCK, CLASSIC4 and FMT4V4 are modes: the card
// lists what a ROM plays instead (rom.js profileText); BUILDS (player picks) is off on every custom ROM.
export const FEATURE_NAME = {
  CORE: 'the game itself', VIEW: 'Camera', ZOOM: 'Zoom', LOCK: '4 vs 4 and 6 vs 6 (one position each)',
  CLASSIC4: 'Classic for 3 or 4 players', FMT4V4: '4 vs 4', BUILDS: 'player picks',
};

// The room modes (launch_env.js MODES) a feature set allows. Classic with 2 seats needs nothing more.
export function modeAllowed(mode, avail) {
  if (mode === '1v1') return true;
  if (mode === '2v2') return !!(avail & F.CLASSIC4);
  if (mode === '6v6') return !!(avail & F.LOCK);
  if (mode === '4v4') return !!(avail & F.LOCK) && !!(avail & F.FMT4V4);
  return false;
}

// A file as the game wants it: SMD dumps (512-byte header, 16 KB blocks with the
// odd bytes first) become plain BIN; an odd length gets one $FF.
export function normalizeRom(file) {
  let b = file instanceof Uint8Array ? file : new Uint8Array(file);
  if (b.length % 0x4000 === 512 && b[8] === 0xaa && b[9] === 0xbb) {
    const body = b.subarray(512), out = new Uint8Array(body.length);
    for (let blk = 0; blk < body.length; blk += 0x4000)
      for (let i = 0; i < 0x2000; i++) {
        out[blk + 2 * i + 1] = body[blk + i];
        out[blk + 2 * i] = body[blk + 0x2000 + i];
      }
    b = out;
  }
  if (b.length & 1) { const o = new Uint8Array(b.length + 1); o.set(b); o[b.length] = 0xff; b = o; }
  if (b.length < ROM_MIN || b.length > ROM_MAX) {
    return { error: `this file is ${sizeText(b.length)}, but an NHL ’94 ROM is 1 to 4 MB. ${UNPACK}` };
  }
  return { bytes: b };
}

// File sizes as people read them.
export const sizeText = (n) => (n < 0x100000 ? `${Math.max(1, Math.round(n / 1024))} KB` : `${Math.round(n / 0x10000) / 16} MB`);
// What to do with the files hacks are usually shared as.
const UNPACK = 'If it is a .zip, unzip it first; if it is a patch (.ips, .bps), apply it to the ROM first';

const be16 = (d, a) => (d[a] << 8) | d[a + 1];
const be32 = (d, a) => ((d[a] << 24) | (d[a + 1] << 16) | (d[a + 2] << 8) | d[a + 3]) >>> 0;
const hex8 = (n) => (n >>> 0).toString(16).toUpperCase().padStart(8, '0');
const text = (d, a, n) => String.fromCharCode(...d.subarray(a, a + n)).replace(/[^\x20-\x7e]/g, ' ').replace(/\s+/g, ' ').trim();

export async function sha256Hex(bytes) {
  const h = await globalThis.crypto.subtle.digest('SHA-256', bytes);
  return [...new Uint8Array(h)].map((x) => x.toString(16).padStart(2, '0')).join('');
}

function eq(d, at, bytes) {
  if (at + bytes.length > d.length) return false;
  for (let i = 0; i < bytes.length; i++) if (d[at + i] !== bytes[i]) return false;
  return true;
}
const pieces = (moved) => moved.split('|').filter(Boolean).map((h) => Uint8Array.from(h.match(/../g), (x) => parseInt(x, 16)));

// game/nhl94_hooks.c splice_holds: the moved instructions still in place, or jsr abs.l T
// there with T's first 64 bytes holding them in order and rts after the last.
function spliceHolds(d, site, moved) {
  const ins = pieces(moved);
  let at = site, same = true;
  for (const p of ins) { if (!eq(d, at, p)) { same = false; break; } at += p.length; }
  if (same) return true;
  if (site + 6 > d.length || d[site] !== 0x4e || d[site + 1] !== 0xb9) return false;
  const t = be32(d, site + 2);
  if (t & 1 || t >= d.length) return false;
  const end = Math.min(t + 64, d.length);
  let pos = t, last = 0;
  for (const p of ins) {
    let found = -1;
    for (let i = pos; i + p.length <= end; i += 2) if (eq(d, i, p)) { found = i; break; }
    if (found < 0) return false;
    pos = found + p.length;
    last = pos;
  }
  return last > 0 && last + 2 <= d.length && d[last] === 0x4e && d[last + 1] === 0x75;
}

// game/nhl94_hooks.c nhl94_hooks_verify: the features whose every contract holds (a contract
// of an alternative group may stand in for another of its group). -> { avail, lost: { FEATURE: what } }
export function verifyContracts(d) {
  const held = CONTRACTS.map(([, lo, n, crc, , , , site, moved]) =>
    lo + n <= d.length && crc32(d.subarray(lo, lo + n)) === crc && (!site || spliceHolds(d, site, moved)));
  let failed = 0;
  const lost = {};
  CONTRACTS.forEach(([, , , , feats, what, alt], i) => {
    if (held[i]) return;
    if (alt && CONTRACTS.some((c, j) => j !== i && c[6] === alt && held[j])) return;
    for (const f of feats) { failed |= F[f]; if (!lost[f]) lost[f] = what; }
  });
  let avail = F_ALL & ~failed;
  if (!(avail & F.VIEW)) avail &= ~F.ZOOM;
  if (!(avail & F.LOCK)) avail &= ~F.BUILDS;
  return { avail, lost };
}

// The 6-button reader of AC 2024/2025 and NHL 2026 S/W (game/nhl94_seats.c six_y_detect): Y
// means something there, so the page makes its people's pads 6-button for that cartridge only
// (keys.js writeKeysIni). The same three CRC32s as the game's.
const SIX_Y_PARTS = [[0x01a370, 0x10, 0xa27ea420], [0x01a498, 0x08, 0x9dcc9512], [0x1ffb20, 0x146, 0x66aeb660]];
export const sixButtonY = (d) => !!d && SIX_Y_PARTS.every(([lo, n, crc]) => lo + n <= d.length && crc32(d.subarray(lo, lo + n)) === crc);

// The cartridge's teams: TeamList at $30E, walked until the first record that is not a team
// (tools/roms/romscan.py teams()).
export function countTeams(d) {
  let n = 0;
  for (let a = 0x30e; a + 4 <= d.length && n < 64; a += 4) {
    const p = be32(d, a);
    if (p === 0 || p & 1 || p < 0x200 || p >= d.length - 16) break;
    try {
      let s = p + be16(d, p + 4);
      for (let k = 0; k < 4; k++) {
        const ln = be16(d, s);
        if (!(ln >= 2 && ln < 64)) throw 0;
        s += ln;
      }
      let q = p + be16(d, p), np = 0;
      while (be16(d, q) !== 2 && np < 60) {
        const ln = be16(d, q);
        if (!(ln >= 4 && ln <= 40 && ln % 2 === 0) || q + ln + 8 > d.length) throw 0;
        q += ln + 8;
        np++;
      }
    } catch (e) { break; }
    n++;
  }
  return n;
}

// The whole profile. ok: the game runs this image (retail, or a hack it accepts); why: the
// reason when not. avail: the feature bits; off: the names of the features it turns off.
export async function profileRom(d) {
  const size = d.length, crc = crc32(d);
  const sha = await sha256Hex(d);
  const retail = size === ROM_SIZE && crc === ROM_CRC32;
  const base = { v: PROFILE_VERSION, sha, crc: hex8(crc), size, retail,
                 name: text(d, 0x150, 48) || text(d, 0x120, 48), product: text(d, 0x180, 14), sixY: sixButtonY(d) };
  if (retail) return { ...base, ok: true, why: '', name: 'NHL Hockey ’94', teams: 28, avail: F_ALL, off: [], lost: {} };
  if (size < ROM_MIN || size > ROM_MAX || size & 1) {
    return { ...base, ok: false, why: `this file is ${sizeText(size)}, but an NHL ’94 ROM is 1 to 4 MB. ${UNPACK}`, teams: 0, avail: 0, off: [], lost: {} };
  }
  if (be32(d, 0) !== 0x00fffff6 || be32(d, 4) !== 0x200 || text(d, 0x100, 4) !== 'SEGA') {
    return { ...base, ok: false, why: 'it doesn’t look like NHL ’94 or a hack of it (another Genesis game, or a .zip?)', teams: 0, avail: 0, off: [], lost: {} };
  }
  let { avail, lost } = verifyContracts(d);
  if (!(avail & F.CORE)) {
    // The detail (which contract) is for us, not the player.
    if (globalThis.console) console.warn('nhl94: ROM refused, core contract failed:', lost.CORE);
    return { ...base, ok: false, why: 'this hack changes parts of the game this site needs, so it can’t run here', teams: countTeams(d), avail, off: [], lost };
  }
  // Builds (player picks) need the original's roster table (game/nhl94_builds.c; decision D5).
  if ((avail & F.BUILDS) && !parseRoster(d)) { avail &= ~F.BUILDS; lost.BUILDS = lost.BUILDS || 'rosters differ from the original'; }
  const off = Object.keys(F).filter((f) => f !== 'CORE' && !(avail & F[f]));
  return { ...base, ok: true, why: '', teams: countTeams(d), avail, off, lost };
}
