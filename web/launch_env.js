// The game's launch environment for a room's match, built from the lobby's
// `launch` message. Shared by the page (app.js: every human seat) and the
// server-hosted room's headless authority (server/nhl94host.mjs), so both
// build the same session config image: the runner refuses the match if any
// seat's image differs.
//
// Plain ES module with no DOM use: it runs in the browser and under Node.

// The cartridge image every seat runs: NHL Hockey '94 (Genesis, USA/Europe),
// identified by size and CRC32. The players' pages and the server-hosted
// room's launcher check it the same way.
export const ROM_SIZE = 0x100000;
export const ROM_CRC32 = 0x9438f5dd;
const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();
// CRC32 of `bytes`, continuing from `prev` (the CRC of what came before).
export function crc32(bytes, prev = 0) {
  let c = ~prev >>> 0;
  for (let i = 0; i < bytes.length; i++) c = CRC_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8);
  return ~c >>> 0;
}
// Why `bytes` is not that image, or null when it is.
export function romProblem(bytes) {
  if (bytes.length !== ROM_SIZE) return `wrong size (${bytes.length} bytes, expected ${ROM_SIZE})`;
  const c = crc32(bytes);
  if (c !== ROM_CRC32) return `wrong CRC32 ${c.toString(16).toUpperCase().padStart(8, '0')} (expected 9438F5DD, the USA/Europe cartridge)`;
  return null;
}

// The room's rosters. 'original' is the cartridge's own; every other set is a
// roster pack (tools/rosters/make_roster_pack.py) that our server serves at
// rosters/<pack>.n94r, named by the CRC32 of the whole file, so a page or the
// server's authority can check what it got. The game maps the pack beside the
// cartridge (game/nhl94_roster_sets.c, docs/ROSTER_SETS.md); the session
// config image carries the pack id, so every seat must load the same one.
// players/table: the pack's roster walk (picker.js), the same count and table
// CRC the game computes. A room without the key, or with one this page does
// not know, plays the original rosters.
export const ROSTERS = {
  original: { name: 'Original (NHL 94)' },
  lod: { name: 'Legion of Doom (NHL 97)', pack: '2EE01B1B', players: 702, table: 0x137e574a },
};
export const rosterSet = (c) => (c && Object.hasOwn(ROSTERS, c.rosters) ? c.rosters : 'original');
// Where a seat's game finds the pack: the page writes it into the game's
// in-memory file system; the server's launcher points at the file itself.
export const ROSTER_PACK_PATH = '/rom/rosters.n94r';
export const rosterPackFile = (id) => `${id}.n94r`;
// The pack's image (the bytes the game maps at $400000), or null when `bytes`
// is not the pack `id` names: N94RSET1, image size, image CRC32, name[32], image.
export function rosterPackImage(bytes, id) {
  const hex = (n) => n.toString(16).toUpperCase().padStart(8, '0');
  if (!bytes || bytes.length < 48 || hex(crc32(bytes)) !== id) return null;
  if (String.fromCharCode(...bytes.subarray(0, 8)) !== 'N94RSET1') return null;
  const be32 = (a) => ((bytes[a] << 24) | (bytes[a + 1] << 16) | (bytes[a + 2] << 8) | bytes[a + 3]) >>> 0;
  const image = bytes.subarray(48);
  if (be32(8) !== image.length || be32(12) !== crc32(image)) return null;
  return image;
}

// Seat orders the desktop presets use (docs/PLAYER_LOCK.md): seat 1 the host.
export const PRESET = {
  '6v6': ['home:C', 'away:C', 'home:LW', 'away:LW', 'home:RW', 'away:RW',
          'home:LD', 'away:LD', 'home:RD', 'away:RD', 'home:G', 'away:G'],
  '4v4': ['home:C', 'away:C', 'home:LW', 'away:LW', 'home:LD', 'away:LD', 'home:G', 'away:G'],
};

// A position's name, and a seat's ("home:LW" -> "Home Left wing").
export const ROLE_NAME = { C: 'Center', LW: 'Left wing', RW: 'Right wing', LD: 'Left D', RD: 'Right D', G: 'Goalie' };
export const seatName = (seat) => {
  const [team, role] = String(seat || '').split(':');
  return ROLE_NAME[role] ? `${team === 'home' ? 'Home' : 'Away'} ${ROLE_NAME[role]}` : 'Open seat';
};

// The room modes. Classic = the cartridge's own control (a pad runs a team);
// Position lock = one position per seat, CPU in the empty ones, line changes off
// (game/nhl94_seats.c), and a player pick per seat (docs/BUILDS.md).
export const MODES = {
  '1v1': { name: '1 vs 1', control: 'classic', format: '6v6', seats: 2 },
  '2v2': { name: '2 vs 2', control: 'classic', format: '6v6', seats: 4 },
  '4v4': { name: '4 vs 4', control: 'lock', format: '4v4', seats: 8 },
  '6v6': { name: '6 vs 6', control: 'lock', format: '6v6', seats: 12 },
};

// What each kind of mode means to a player (the lobby and the practice page).
export const CONTROL_HELP = {
  classic: 'Like playing on one console: each player runs a whole team, and the pad switches to the skater '
    + 'nearest the puck. Teams, period length and penalties are set in the game’s own menus once the match starts.',
  lock: 'Each player controls one position (center, wing, defense or goalie) for the whole game, and the CPU '
    + 'plays every empty position. Line changes are off: the same players stay on the ice all game. With a '
    + 'teammate on the puck, B calls for a pass.',
};

// A room's nhl94 caps with the mode, format and control filled in (older rooms
// carried only format/control). The caps come from the room's leader, so the
// format and control always follow from a known mode: nothing else reaches the
// game's environment.
export function normCaps(c) {
  c = c && typeof c === 'object' ? c : {};
  const mode = Object.hasOwn(MODES, c.mode) ? c.mode : c.control === 'classic' ? '1v1' : c.format === '4v4' ? '4v4' : '6v6';
  return { ...c, mode, format: MODES[mode].format, control: MODES[mode].control };
}

export const picksAllowed = (c) => c.picks !== 'team';

// Smooth play (the default): the game gets twice the console's CPU time on the
// ice, so busy play no longer drops frames (game/nhl94_spec.c). timing =
// "original" keeps the console's own timing. A room without the key is smooth.
export const smoothOn = (c) => c.timing !== 'original';

// Every lobby seat's position: the room's choice where it is valid and unique,
// otherwise the next free one in preset order.
export function seatRoles(c, n) {
  const all = PRESET[c.format] || PRESET['6v6'];
  n = Math.min(n, all.length);   // a crafted room may claim more seats than the format has
  const out = [], used = new Set();
  for (let i = 0; i < n; i++) {
    const r = c.roles && c.roles[i];
    const ok = all.includes(r) && !used.has(r);
    out.push(ok ? r : null);
    if (ok) used.add(r);
  }
  for (let i = 0; i < n; i++) {
    if (out[i]) continue;
    out[i] = all.find((x) => !used.has(x));
    used.add(out[i]);
  }
  return out;
}

// The game speed settings every launch spells out (online and practice):
// timing 'original' = the console's own CPU time; clock 'console' = 59.92 Hz
// (practice only; a room always runs the 60 Hz clock).
export function timingEnv({ timing, clock = '60' }) {
  const env = { NHL94_CPU_HEADROOM: timing === 'original' ? '1' : '2' };
  if (clock !== 'console') env.GENESIS_TICK_HZ = '60';
  return env;
}

// No player: the server's wire slot plays no logical player (the runner skips
// ports >= GENESIS_SIM_MAX_PLAYERS).
const NO_PLAYER = 255;

// m: the lobby's launch message. slot: this process's wire slot (a human's comes
// from its relay ticket; the server-hosted authority is 0). relayUrl: the relay
// URL with the ticket. sessionId: the ticket's session id.
//
// Player-hosted room: wire slot = lobby seat, the creator (seat 0) is the
// authority. Server-hosted room (m.server_host): wire slot 0 is the server's
// headless authority with no player, and lobby seat k is wire slot k + 1 playing
// logical player k. Seats, positions and picks stay indexed by lobby seat
// (= logical player), so NHL94_SEATS/NHL94_BUILDS are the same either way.
export function launchEnv(m, { slot, relayUrl, sessionId }) {
  const c = normCaps(m.match_caps && m.match_caps.nhl94);
  // Never more seats than the format has positions (the lobby bounds max_slots to 2-12).
  const seats = Math.min(Number(m.max_slots) || 0, c.control === 'lock' ? PRESET[c.format].length : MODES[c.mode].seats);
  let occupied = 0;
  (m.slots || []).forEach((s, i) => { if (s && s.player_id) occupied |= 1 << i; });
  const env = {
    GENESIS_NO_LAUNCHER: '1', GENESIS_NETPLAY: '1', GENESIS_NET_MODE: 'auth',
    GENESIS_NET_TRANSPORT: 'wsrelay', GENESIS_NET_RELAY_URL: relayUrl,
    GENESIS_NET_SLOT: String(slot), GENESIS_NET_SESSION_ID: String(sessionId),
  };
  if (m.server_host) {
    env.GENESIS_NET_SLOTS = String(seats + 1);
    env.GENESIS_NET_OCCUPIED = String((occupied << 1) | 1);
    env.GENESIS_NET_SLOT_PORTS = [NO_PLAYER, ...Array.from({ length: seats }, (_, i) => i)].join(',');
    // The authority sends every seat's input on to the guests (recomp-net
    // input forwarding, wire v9); the server's relay gives it each guest's
    // input alone. Every seat of the room, the authority included, sets it.
    env.GENESIS_NET_INPUT_FWD = '1';
  } else {
    env.GENESIS_NET_SLOTS = String(seats);
    env.GENESIS_NET_OCCUPIED = String(occupied);
  }
  // Every seat runs the room's configuration. (The desktop launcher hands a
  // guest the host's session config image; here the room caps carry it, and the
  // runner refuses the match if any seat's image differs.)
  env.NHL94_FORMAT = c.format;
  // Speed, spelled out either way, so no seat falls back to a local setting of
  // its own. The room's clock: 60.000 ticks/s, 0.13 % above the console's
  // 59.92, so the ticks meet a 60 or 120 Hz display without a repeat every
  // 12-17 s (docs/SMOOTH_PLAY_PLAN.md lever C); the sound's pitch rises ~2
  // cents. Pacing only: not part of the session config image, and a seat on
  // another rate is steered to the authority's like any clock difference.
  Object.assign(env, timingEnv({ timing: smoothOn(c) ? 'smooth' : 'original' }));
  // The rosters: a pack set names the file every seat loads (a missing or
  // different pack fails the seat, never the match: the images would differ).
  const rs = ROSTERS[rosterSet(c)];
  if (rs.pack) env.NHL94_ROSTER_PACK = ROSTER_PACK_PATH;
  if (c.control === 'lock') {
    // Position lock: each seat's position, and every seat's pick spelled out
    // ("default" too), so no peer falls back to a local setting of its own.
    const roles = seatRoles(c, seats);
    const builds = c.builds || [];
    env.NHL94_SEATS = roles.join(',');
    const allow = picksAllowed(c);
    env.NHL94_BUILDS = roles.map((r, i) => `${r}=${allow && /^[0-9A-V]{2}$/.test(builds[i] || '') ? '@' + builds[i] : 'default'}`).join(',');
  } else {
    env.NHL94_SEATS = 'off';
  }
  return env;
}
