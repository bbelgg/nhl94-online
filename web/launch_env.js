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
// A custom ROM room (customRom) plays the cartridge's own rosters: packs are made for the original's.
export const rosterSet = (c) => (c && !customRom(c) && Object.hasOwn(ROSTERS, c.rosters) ? c.rosters : 'original');
// A room's custom ROM (docs/CUSTOM_ROMS_PLAN.md §2.5): caps nhl94.rom = { sha, name, size, teams },
// and the room's disc fingerprint is that SHA-256. null for the original cartridge.
export const customRom = (c) => (c && c.rom && typeof c.rom === 'object' && /^[0-9a-f]{64}$/.test(c.rom.sha) ? c.rom : null);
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

// The room modes. The ids are the wire's (room names carry them: "Title [2v2]"); the
// page shows both Classic modes as "Classic" (docs/LOCAL_PLAYERS_4_PLAN.md: one Classic
// room with 4 seats, or 2 for a closed 1 vs 1). Classic ('1v1') = the cartridge's own
// control (a pad runs a team);
// Classic 4 ('2v2') = the cartridge's own four-player game (EA 4 Way Play):
// seats 0 and 2 are the home team's pads 1 and 3, seats 1 and 3 the away
// team's pads 2 and 4, and the CPU plays every empty seat (game session value
// NHL94_SEATS=classic4, docs/CLASSIC_2V2_PLAN.md). Position lock = one position per seat, CPU in the empty ones, line changes off
// (game/nhl94_seats.c), and a player pick per seat (docs/BUILDS.md).
export const MODES = {
  '1v1': { name: 'Classic, 2 seats', control: 'classic', format: '6v6', seats: 2 },
  '2v2': { name: 'Classic, 4 seats', control: 'classic4', format: '6v6', seats: 4 },
  '4v4': { name: '4 vs 4', control: 'lock', format: '4v4', seats: 8 },
  '6v6': { name: '6 vs 6', control: 'lock', format: '6v6', seats: 12 },
};

// Classic 4's seats: the pad each is, its team and its star colour.
export const CLASSIC4_SEATS = ['Home – pad 1', 'Away – pad 2', 'Home – pad 3', 'Away – pad 4'];

// The lobby lists only the occupied seats, each with its seat number in `slot`
// (lobby_update, joined, launch). Pages and the host index seats by number, so
// spread the list into a table where entry k is seat k's occupant or null.
// Before this, a seat table with a gap (a guest who left the middle seat, a
// player who moved) put everyone after the gap one seat too early.
export function seatTable(slots) {
  const list = Array.isArray(slots) ? slots : [];
  const out = [];
  list.forEach((s, i) => {
    if (!s) return;
    const k = Number.isInteger(s.slot) && s.slot >= 0 && s.slot < 64 ? s.slot : i;
    while (out.length <= k) out.push(null);
    out[k] = s;
  });
  return out;
}

// What each kind of mode means to a player (the lobby and the practice page).
export const CONTROL_HELP = {
  classic: 'A closed 1 vs 1 (2 seats): like playing on one console, each player runs a whole team, and the pad '
    + 'switches to the skater nearest the puck. Teams, period length and penalties are set in the game’s own menus '
    + 'once the match starts.',
  classic4: 'Like playing on one console: each player runs a team (or half of one), and the pad switches to the skater '
    + 'nearest the puck. Up to two per team: B switches to the next-nearest skater (teammates never share one). '
    + 'The seat you take chooses your team: seats 1 and 3 are home, 2 and 4 are away. The CPU plays every empty seat, '
    + 'so 2 vs CPU, 2 vs 1 and 1 vs 1 work too, and someone who joins mid-match takes over at the next whistle. '
    + 'Teams, period length and penalties are set in the game’s own menus once the match starts. Choose 2 seats for '
    + 'a closed 1 vs 1 that nobody else can enter. Up to three more people can sit at each computer.',
  lock: 'Each player controls one position (center, wing, defense or goalie) for the whole game, and the CPU '
    + 'plays every empty position. Line changes are off: the same players stay on the ice all game. With a '
    + 'teammate on the puck, B calls for a pass. Up to three more people can sit at each computer, each with a '
    + 'position of their own; two or more people at one computer share one view of the ice.',
};


// A room's nhl94 caps with the mode, format and control filled in (older rooms
// carried only format/control). The caps come from the room's leader, so the
// format and control always follow from a known mode: nothing else reaches the
// game's environment.
export function normCaps(c) {
  c = c && typeof c === 'object' ? c : {};
  const mode = Object.hasOwn(MODES, c.mode) ? c.mode : c.control === 'classic4' ? '2v2' : c.control === 'classic' ? '1v1' : c.format === '4v4' ? '4v4' : '6v6';
  return { ...c, mode, format: MODES[mode].format, control: MODES[mode].control };
}

// Player picks name the original's roster slots: none on a custom ROM (decision D5).
export const picksAllowed = (c) => c.picks !== 'team' && !customRom(c);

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

// The valid local players of a launch message: Map owner seat -> ARRAY of local seats,
// in seat order (docs/LOCAL_PLAYERS_4_PLAN.md). A row with local_of is another person at its
// owner's computer, in any mode. Ignored: a row whose owner is not seated (or is itself a
// local row), the owner's own seat, seats past the room's size, and the fourth and later local
// rows of one owner (three at most). The message comes from other people, so this is strict.
export const LOCAL_MAX = 3;
export const isLocalRow = (s) => !!s && typeof s.local_of === 'string' && s.local_of !== '';
export function localSeats(m, seats) {
  const out = new Map();
  const t = seatTable(m.slots);
  const ownerSeat = (pid) => t.findIndex((s) => s && s.player_id === pid && !isLocalRow(s));
  const max = seats == null ? t.length : seats;
  t.forEach((s, k) => {
    if (!isLocalRow(s) || !s.player_id || k >= max) return;
    const o = ownerSeat(s.local_of);
    if (o < 0 || o === k || o >= max) return;
    const list = out.get(o) || [];
    if (list.length >= LOCAL_MAX) return;
    list.push(k);
    out.set(o, list);
  });
  return out;
}
// The people at player `pid`'s computer, as lobby seats: its own, then its local players in
// seat order. This is the person order: controls cards, GENESIS_LOCAL_PADS, the ports.
export function peopleSeats(m, pid) {
  const own = seatTable(m.slots).findIndex((s) => s && s.player_id === pid && !isLocalRow(s));
  return own < 0 ? [] : [own, ...(localSeats(m, launchSeats(m)).get(own) || [])];
}

// Classic 4 in a room a player's browser hosts: the leader is lobby seat 0, but may play
// any pad. caps.lead_place = the logical player (0..3) the leader plays; the lobby seat
// with that index plays logical player 0 (a swap). Only for Classic 4, only when a
// player hosts, and only a whole number below the seat count: anything else is 0.
export function leadPlace(mc, seats, serverHost = false) {
  const c = normCaps(mc && mc.nhl94);
  const v = c.lead_place;
  if (serverHost || (mc && mc.host === 'server') || c.control !== 'classic4') return 0;
  return Number.isInteger(v) && v > 0 && v < seats && v < 4 ? v : 0;
}
// The logical player lobby seat `seat` plays (the swap is its own inverse: it also gives the
// lobby seat that plays logical player `seat`).
export const placeOf = (seat, lead) => (seat === 0 ? lead : seat === lead ? 0 : seat);

// A mode's title in lists and rooms: both Classic modes are "Classic".
export const modeTitle = (mode) => (Object.hasOwn(MODES, mode) ? MODES[mode].name : String(mode));

// ── Position lock signals (room page -> leader) ──
// "role:home:LW" asks for a position and "1;S=..;G=..;R=<set>" tells the picks, both for the
// sender's own seat; ";seat=3" at the end speaks for the sender's local player in lobby seat 3.
// An older leader's pattern is anchored: it ignores the longer text.
const ROLE_RE = /^role:((?:home|away):(?:C|LW|RW|LD|RD|G))(?:;seat=(\d{1,2}))?$/;
const PICKS_RE = /^1;S=([0-9A-V]{2}|--);G=([0-9A-V]{2}|--)(?:;R=([a-z0-9]{1,16}))?(?:;seat=(\d{1,2}))?$/;
export const roleText = (role, seat = null) => `role:${role}${seat == null ? '' : `;seat=${seat}`}`;
export const picksText = (p, set, seat = null) => `1;S=${p.S};G=${p.G};R=${set}${seat == null ? '' : `;seat=${seat}`}`;
export function parseRoleSignal(text) {
  const r = ROLE_RE.exec(text || '');
  return r ? { role: r[1], seat: r[2] === undefined ? null : Number(r[2]) } : null;
}
export function parsePicksSignal(text) {
  const p = PICKS_RE.exec(text || '');
  return p ? { S: p[1], G: p[2], R: p[3] || 'original', seat: p[4] === undefined ? null : Number(p[4]) } : null;
}
// The seat row a signal from `from` speaks for: its own (no seat), or one of its own local
// players' (seat = that row's lobby seat, whose local_of must be `from`). -> { seat, pid } or null.
export function signalTarget(slots, from, seat) {
  const t = seatTable(slots);
  if (seat == null) {
    const i = t.findIndex((s) => s && s.player_id === from);
    return i < 0 ? null : { seat: i, pid: from };
  }
  const s = t[seat];
  return s && s.player_id && isLocalRow(s) && s.local_of === from ? { seat, pid: s.player_id } : null;
}

// No player: the server's wire slot plays no logical player (the runner skips
// ports >= GENESIS_SIM_MAX_PLAYERS).
const NO_PLAYER = 255;

// How many seats the launch has. Never more than the format has positions (the
// lobby bounds max_slots to 2-12): Classic 2 pads, Classic 2v2 4 pads.
export function launchSeats(m) {
  const c = normCaps(m.match_caps && m.match_caps.nhl94);
  return Math.min(Number(m.max_slots) || 0, c.control === 'lock' ? PRESET[c.format].length : MODES[c.mode].seats);
}

// m: the lobby's launch message. slot: this process's wire slot (a human's comes
// from its relay ticket; the server-hosted authority is 0). relayUrl: the relay
// URL with the ticket. sessionId: the ticket's session id.
//
// Player-hosted room: wire slot = lobby seat, the creator (seat 0) is the
// authority. Server-hosted room (m.server_host): wire slot 0 is the server's
// headless authority with no player, and lobby seat k is wire slot k + 1 playing
// logical player k. Seats, positions and picks stay indexed by lobby seat
// (= logical player), so NHL94_SEATS/NHL94_BUILDS are the same either way.
//
// transport: the game's carrier. 'wsrelay' (the default, and the only one the
// server-hosted rooms and the Node host use); a direct match (W2) passes 'dchub'
// on the host and 'dc' on guests, with the open DataChannels in nhl94Boot.direct.
// The relay URL stays set either way.
export function launchEnv(m, { slot, relayUrl, sessionId, transport = 'wsrelay' }) {
  const c = normCaps(m.match_caps && m.match_caps.nhl94);
  const seats = launchSeats(m);
  let occupied = 0;
  // A local player has a wire slot but no connection: it is not occupied.
  seatTable(m.slots).forEach((s, i) => { if (s && s.player_id && !isLocalRow(s)) occupied |= 1 << i; });
  // Per wire slot, the logical player its owner's second / third / fourth person plays (255 = none),
  // people in ascending seat order. A player-hosted Classic 4 room may seat its leader on another pad:
  // every logical player goes through placeOf.
  const shift = m.server_host ? 1 : 0;
  const lead = leadPlace(m.match_caps, seats, m.server_host);
  const ports = [0, 1, 2].map(() => Array.from({ length: seats + shift }, () => NO_PLAYER));
  const locals = localSeats(m, seats);
  for (const [o, list] of locals) list.forEach((k, j) => { ports[j][o + shift] = placeOf(k, lead); });
  const env = {
    GENESIS_NO_LAUNCHER: '1', GENESIS_NETPLAY: '1', GENESIS_NET_MODE: 'auth',
    GENESIS_NET_TRANSPORT: transport, GENESIS_NET_RELAY_URL: relayUrl,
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
    if (lead) env.GENESIS_NET_SLOT_PORTS = Array.from({ length: seats }, (_, i) => placeOf(i, lead)).join(',');
  }
  ports.forEach((list, j) => {
    if (locals.size && [...locals.values()].some((l) => l.length > j)) env[`GENESIS_NET_SLOT_PORTS${j + 2}`] = list.join(',');
  });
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
  } else if (c.control === 'classic4') {
    // The cartridge's own 4-player game; the game moves each team's first human onto pad 1 / 2.
    env.NHL94_SEATS = 'classic4';
  } else {
    env.NHL94_SEATS = 'off';
  }
  return env;
}

// The room page's hand-over to Practice (practice_plan.js parseHandover; sessionStorage
// "nhl94.handover"): one computer is all there is in the room, so its people play the room's
// teams or positions offline. c: the room's caps (normCaps), seats: the room's seat count,
// lead: leadPlace, people: [{ name, seat (lobby seat), picks: { S, G } }] in person order,
// valid(tok, goalie): whether the roster has that pick.
export function handoverOf(c, seats, lead, people, valid, now = Date.now()) {
  const lock = c.control === 'lock';
  const roles = lock ? seatRoles(c, seats) : [];
  return {
    v: 1, at: now, mode: lock ? 'lock' : 'classic', format: c.format, rosters: rosterSet(c), timing: smoothOn(c) ? 'smooth' : 'original',
    people: people.map((p) => {
      const role = roles[p.seat];
      const goalie = lock && /:G$/.test(role);
      const tok = lock && picksAllowed(c) ? p.picks[goalie ? 'G' : 'S'] : '--';
      // Classic: the pads of a team are logical players 0 and 2 (home), 1 and 3 (away).
      return { name: p.name, seat: lock ? role : placeOf(p.seat, lead) % 2 === 0 ? 'home' : 'away', pick: tok !== '--' && valid(tok, goalie) ? tok : '--' };
    }),
  };
}
