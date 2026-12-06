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
export function crc32(bytes) {
  let c = 0xffffffff;
  for (let i = 0; i < bytes.length; i++) c = CRC_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
// Why `bytes` is not that image, or null when it is.
export function romProblem(bytes) {
  if (bytes.length !== ROM_SIZE) return `wrong size (${bytes.length} bytes, expected ${ROM_SIZE})`;
  const c = crc32(bytes);
  if (c !== ROM_CRC32) return `wrong CRC32 ${c.toString(16).toUpperCase().padStart(8, '0')} (expected 9438F5DD, the USA/Europe cartridge)`;
  return null;
}

// Seat orders the desktop presets use (docs/PLAYER_LOCK.md): seat 1 the host.
export const PRESET = {
  '6v6': ['home:C', 'away:C', 'home:LW', 'away:LW', 'home:RW', 'away:RW',
          'home:LD', 'away:LD', 'home:RD', 'away:RD', 'home:G', 'away:G'],
  '4v4': ['home:C', 'away:C', 'home:LW', 'away:LW', 'home:LD', 'away:LD', 'home:G', 'away:G'],
};

// A position's name, and a seat's ("home:LW" -> "Home Left wing").
export const ROLE_NAME = { C: 'Center', LW: 'Left wing', RW: 'Right wing', LD: 'Left D', RD: 'Right D', G: 'Goalie' };
export const seatName = (seat) => { const [team, role] = seat.split(':'); return `${team === 'home' ? 'Home' : 'Away'} ${ROLE_NAME[role]}`; };

// The room modes. Classic = the cartridge's own control (a pad runs a team);
// Position lock = one position per seat, CPU in the empty ones, line changes off
// (game/nhl94_seats.c), and a player pick per seat (docs/BUILDS.md).
export const MODES = {
  '1v1': { name: '1 vs 1', control: 'classic', format: '6v6', seats: 2 },
  '2v2': { name: '2 vs 2', control: 'classic', format: '6v6', seats: 4 },
  '4v4': { name: '4 vs 4', control: 'lock', format: '4v4', seats: 8 },
  '6v6': { name: '6 vs 6', control: 'lock', format: '6v6', seats: 12 },
};

// A room's nhl94 caps with the mode, format and control filled in (older rooms
// carried only format/control).
export function normCaps(c) {
  c = c || {};
  const mode = MODES[c.mode] ? c.mode : c.control === 'classic' ? '1v1' : c.format === '4v4' ? '4v4' : '6v6';
  return { ...c, mode, format: c.format || MODES[mode].format, control: c.control || MODES[mode].control };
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
  const seats = m.max_slots;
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
  } else {
    env.GENESIS_NET_SLOTS = String(seats);
    env.GENESIS_NET_OCCUPIED = String(occupied);
  }
  // Every seat runs the room's configuration. (The desktop launcher hands a
  // guest the host's session config image; here the room caps carry it, and the
  // runner refuses the match if any seat's image differs.)
  env.NHL94_FORMAT = c.format;
  // Spelled out either way, so no seat falls back to a local setting of its own.
  env.NHL94_CPU_HEADROOM = smoothOn(c) ? '2' : '1';
  // The room's clock: 60.000 ticks/s, 0.13 % above the console's 59.92, so the
  // ticks meet a 60 or 120 Hz display without a repeat every 12-17 s
  // (docs/SMOOTH_PLAY_PLAN.md lever C); the sound's pitch rises ~2 cents.
  // Pacing only: not part of the session config image, and a seat on another
  // rate is steered to the authority's like any clock difference.
  env.GENESIS_TICK_HZ = '60';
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
