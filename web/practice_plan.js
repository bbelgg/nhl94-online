// practice_plan.js -- what the practice page (offline.js) turns its settings into,
// kept apart from the page so it can be tested: the stored settings (with the older
// two-person ones migrated), the seats, ports and picks of 1-4 people at one
// computer (docs/LOCAL_PLAYERS_4_PLAN.md 3.7), and the room page's hand-over.
//
// Plain ES module, no DOM use.

import { PRESET, ROSTERS } from './launch_env.js';

export const PEOPLE_MAX = 4;
const DEFAULT_SIDES = ['home', 'away', 'home', 'away'];
const DEFAULT_SEATS = ['home:C', 'away:C', 'home:LW', 'away:LW'];   // in both formats

// Classic: at most two people a side (the game's four-pad mode has two pads a team).
// Only the people playing (the first n) count; the others keep their side.
export function fixSides(sides, n) {
  const out = DEFAULT_SIDES.map((d, i) => (sides && (sides[i] === 'home' || sides[i] === 'away') ? sides[i] : d));
  const count = { home: 0, away: 0 };
  for (let i = 0; i < n; i++) {
    if (count[out[i]] >= 2) out[i] = out[i] === 'home' ? 'away' : 'home';
    count[out[i]]++;
  }
  return out;
}
// Position lock: every person has their own position of the format.
export function fixSeats(seats, format) {
  const all = ['home', 'away'].flatMap((side) => PRESET[format].filter((x) => x.startsWith(side)));
  const used = new Set();
  return DEFAULT_SEATS.map((d, i) => {
    const want = seats && all.includes(seats[i]) && !used.has(seats[i]) ? seats[i] : [d, ...all].find((x) => !used.has(x));
    used.add(want);
    return want;
  });
}

// The stored settings, whatever they hold, as settings the page can use. Older
// ones: players 1 | 2 with team versus | same, and one position (seat).
export function normalizeSettings(raw) {
  const o = raw && typeof raw === 'object' ? raw : {};
  // The format is kept per mode (Classic's 6 on 6 / 4 on 4 and the position modes' 4 vs 4 / 6 vs 6), so
  // switching modes loses neither; `format` is the one of the mode in use.
  const fmt = (...c) => c.find((f) => Object.hasOwn(PRESET, f)) || '6v6';
  const s = { mode: o.mode === 'lock' ? 'lock' : 'classic', fmtClassic: fmt(o.fmtClassic, o.format), fmtLock: fmt(o.fmtLock, o.format) };
  s.format = s.mode === 'lock' ? s.fmtLock : s.fmtClassic;
  s.timing = o.timing === 'original' ? 'original' : 'smooth';
  s.rosters = typeof o.rosters === 'string' && Object.hasOwn(ROSTERS, o.rosters) ? o.rosters : 'original';
  s.players = Number.isInteger(o.players) ? Math.min(PEOPLE_MAX, Math.max(1, o.players)) : 1;
  let sides = o.sides;
  if (!Array.isArray(sides)) sides = o.team === 'same' ? ['home', 'home', 'away', 'away'] : DEFAULT_SIDES;
  s.sides = fixSides(sides, s.players);
  let seats = o.seats;
  if (!Array.isArray(seats)) seats = typeof o.seat === 'string' ? [o.seat] : [];
  s.seats = fixSeats(seats, s.format);
  return s;
}

// What the game is given. s: normalized settings; picks[i]: person i's pick token
// ('--' = team default). -> {
//   mode: the game's mode (classic | classic4 | lock), format (6 vs 6 forced when
//   the four-pad mode is needed: forced6), seats: nhl94-control.ini seat1..seat12,
//   ports: GENESIS_LOCAL_PORTS per person (null: one person), builds: NHL94_BUILDS
//   (lock only), menu: two people head to head in 4 vs 4 pick that in the game's menu }
export function practicePlan(s, picks = []) {
  const n = s.players;
  const plan = { mode: s.mode, format: s.format, forced6: false, seats: Array(12).fill('none'), ports: null, builds: null, menu: false };
  if (s.mode === 'lock') {
    for (let i = 0; i < n; i++) plan.seats[i] = s.seats[i];
    if (n > 1) plan.ports = [...Array(n).keys()];
    plan.builds = s.seats.slice(0, n).map((seat, i) => `${seat}=${picks[i] && picks[i] !== '--' ? '@' + picks[i] : 'default'}`).join(',');
    return plan;
  }
  plan.seats[0] = 'home:C';
  if (n === 1) return plan;
  // Home people play logical players 0 then 2, away people 1 then 3, in person order.
  const taken = { home: 0, away: 0 };
  plan.ports = s.sides.slice(0, n).map((side) => (side === 'home' ? 0 : 1) + 2 * taken[side]++);
  if (n === 2 && s.sides[0] !== s.sides[1] && s.format === '4v4') { plan.menu = true; return plan; }   // today's two-pad Classic
  plan.mode = 'classic4';
  plan.forced6 = s.format !== '6v6';
  plan.format = '6v6';
  return plan;
}

// ---- The room page's hand-over to Practice (docs/LOCAL_PLAYERS_4_PLAN.md) ----
// sessionStorage "nhl94.handover" = { v: 1, at, mode, format, rosters, timing,
// people: [{ name, seat, pick }] }: read once, then removed. Every field is checked
// against the known values; a hand-over that is malformed, from the future or older
// than five minutes is ignored. -> null, or { settings (to merge into the page's),
// names, picks }.
export const HAND_KEY = 'nhl94.handover';
const HAND_MAX_AGE = 5 * 60 * 1000;
export function parseHandover(text, now = Date.now()) {
  let h;
  try { h = JSON.parse(text); } catch (e) { return null; }
  if (!h || typeof h !== 'object' || h.v !== 1 || !Number.isFinite(h.at) || now - h.at > HAND_MAX_AGE || h.at - now > 60000) return null;
  if (!['classic', 'lock'].includes(h.mode) || !Object.hasOwn(PRESET, h.format) || !['smooth', 'original'].includes(h.timing)) return null;
  if (typeof h.rosters !== 'string' || !Object.hasOwn(ROSTERS, h.rosters)) return null;
  if (!Array.isArray(h.people) || h.people.length < 1 || h.people.length > PEOPLE_MAX) return null;
  const names = [], picks = [], seats = [];
  for (const p of h.people) {
    if (!p || typeof p !== 'object' || typeof p.name !== 'string' || p.name.length > 64 || typeof p.pick !== 'string') return null;
    if (p.pick !== '--' && !/^[0-9A-V]{2}$/.test(p.pick)) return null;
    const ok = h.mode === 'classic' ? p.seat === 'home' || p.seat === 'away' : PRESET[h.format].includes(p.seat);
    if (!ok) return null;
    names.push(p.name.replace(/[\u0000-\u001f\u007f]/g, '').trim() || `Player ${names.length + 1}`);
    picks.push(p.pick);
    seats.push(p.seat);
  }
  const n = h.people.length;
  const settings = { mode: h.mode, format: h.format, [h.mode === 'lock' ? 'fmtLock' : 'fmtClassic']: h.format, rosters: h.rosters, timing: h.timing, players: n };
  if (h.mode === 'classic') {
    if (seats.filter((x) => x === 'home').length > 2 || seats.filter((x) => x === 'away').length > 2) return null;
    settings.sides = fixSides(seats, n);
  } else {
    if (new Set(seats).size !== n) return null;
    settings.seats = fixSeats(seats, h.format);
  }
  return { settings, names, picks };
}
