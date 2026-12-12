// keys.js -- the keyboard keys of your controller (the game's player 1 pad),
// kept in this browser (localStorage) and written into the game's own
// settings.ini ([input.p1] key.<Button> = <SDL scancode>, runner/app_config.c)
// right before each launch, so the game reads them like the desktop
// launcher's bindings. The gamepad buttons work the same way ([input.p1]
// pad.<Button> = button:N / axis:N:+-, SDL_GameController numbering). The
// camera and zoom hotkeys go into nhl94-control.ini [control] camera_key /
// camera_pad / zoom_key / zoom_pad (game/nhl94_view.c).
//
// One to four people at one computer (docs/LOCAL_PLAYERS_PLAN.md,
// LOCAL_PLAYERS_4_PLAN.md): each person's device, keys and gamepad buttons go into
// [input.p1]..[input.p4] (the camera / zoom hotkeys are player 1's), and
// initPlayers shows one card per person: keyboard or gamepad, layout, buttons, test.
//
// Keys are stored as KeyboardEvent.code (the physical key, any layout); SDL's
// browser backend reports the same physical key as its scancode.

// What the cartridge does with A, B and C (NHL '94, Genesis): offence / defence.
export const BUTTONS = [
  ['Up', 'Up'], ['Down', 'Down'], ['Left', 'Left'], ['Right', 'Right'],
  ['A', 'A (flip pass / hook)'], ['B', 'B (pass / poke check)'], ['C', 'C (shoot / body check)'], ['Start', 'Start'],
  ['Y', 'Y (take control of your goalie)'],
];
// Y: the 6-button pad's Y. Only a few hacks give it a job (NHL 11, the 2024 and 2025 AC editions,
// NHL 2026: game/nhl94_seats.c six_y_detect, rom_profile.js sixButtonY): goalie control at once.
// Its row shows only for those cartridges (initPlayers setY); X, Z and Mode have no job.
const Y_HELP = 'This custom ROM uses the Y button of a 6-button pad: press Y to take control of your goalie right away.';
const Y_HELP_ONLINE = ' Online, only the first person at a computer can use Y.';
// Keys Y takes when its own (S) has another job, in this order.
const Y_SPARE_KEYS = ['KeyD', 'KeyA', 'KeyV', 'KeyB', 'KeyQ', 'KeyW', 'KeyE'];
// The view hotkeys: not controller buttons, never sent to the other players.
export const HOTKEYS = [
  ['Camera', 'Camera follows you or the puck'], ['Zoom', 'Zoom: 1x, 1.25x, 1.5x, 2x'],
];
const ALL = [...BUTTONS, ...HOTKEYS].map(([b]) => b);
// The game's defaults (runner/input_map.c input_map_init_defaults, game/nhl94_view.c).
export const DEFAULT_KEYS = {
  Up: 'ArrowUp', Down: 'ArrowDown', Left: 'ArrowLeft', Right: 'ArrowRight',
  A: 'KeyZ', B: 'KeyX', C: 'KeyC', Start: 'Enter', Y: 'KeyS', Camera: 'KeyG', Zoom: 'KeyF',
};

// Player 2's keys: the engine's own P2 set (runner/input_map.c).
export const DEFAULT_KEYS2 = {
  Up: 'KeyI', Down: 'KeyK', Left: 'KeyJ', Right: 'KeyL', A: 'KeyN', B: 'KeyM', C: 'Comma', Start: 'ShiftRight',
  Y: 'Period',
};
const BUTTONS2 = BUTTONS.map(([b]) => b);
export const PEOPLE_MAX = 4;
// Keys a player 2 button falls back to when its own are taken, in this order.
const SPARE_KEYS = ['KeyT', 'KeyY', 'KeyU', 'KeyO', 'KeyP', 'KeyH', 'Numpad8', 'Numpad5', 'Numpad4', 'Numpad6',
  'Numpad0', 'Numpad1', 'Numpad2', 'Numpad3', 'Period', 'Slash', 'Semicolon', 'Quote'];

// Keys the game uses for itself: never a controller button.
const RESERVED = { Escape: 'leaves the game' };
for (let i = 1; i <= 12; i++) RESERVED['F' + i] = 'is a game function key';

// KeyboardEvent.code -> SDL_Scancode (USB HID usage numbers).
const SCANCODE = {
  Enter: 40, Backspace: 42, Space: 44, Minus: 45, Equal: 46, BracketLeft: 47, BracketRight: 48,
  Backslash: 49, Semicolon: 51, Quote: 52, Backquote: 53, Comma: 54, Period: 55, Slash: 56,
  CapsLock: 57, Insert: 73, Home: 74, PageUp: 75, Delete: 76, End: 77, PageDown: 78,
  ArrowRight: 79, ArrowLeft: 80, ArrowDown: 81, ArrowUp: 82,
  NumpadDivide: 84, NumpadMultiply: 85, NumpadSubtract: 86, NumpadAdd: 87, NumpadEnter: 88,
  Numpad0: 98, NumpadDecimal: 99, IntlBackslash: 100,
  ControlLeft: 224, ShiftLeft: 225, AltLeft: 226, MetaLeft: 227,
  ControlRight: 228, ShiftRight: 229, AltRight: 230, MetaRight: 231,
};
for (let i = 0; i < 26; i++) SCANCODE['Key' + String.fromCharCode(65 + i)] = 4 + i;
for (let i = 1; i <= 9; i++) { SCANCODE['Digit' + i] = 29 + i; SCANCODE['Numpad' + i] = 88 + i; }
SCANCODE.Digit0 = 39;

const NAMES = {
  ArrowUp: '↑', ArrowDown: '↓', ArrowLeft: '←', ArrowRight: '→', Enter: 'Enter', Space: 'Space',
  Backspace: 'Backspace', ShiftLeft: 'Left Shift', ShiftRight: 'Right Shift', ControlLeft: 'Left Ctrl',
  ControlRight: 'Right Ctrl', AltLeft: 'Left Alt', AltRight: 'Right Alt', MetaLeft: 'Left ⌘/Win',
  MetaRight: 'Right ⌘/Win', NumpadEnter: 'Num Enter', CapsLock: 'Caps Lock', Minus: '-', Equal: '=',
  BracketLeft: '[', BracketRight: ']', Backslash: '\\', Semicolon: ';', Quote: "'", Backquote: '`',
  Comma: ',', Period: '.', Slash: '/', IntlBackslash: '<', PageUp: 'Page Up', PageDown: 'Page Down', none: '–',
};
export function keyName(code) {
  if (NAMES[code]) return NAMES[code];
  let m = /^Key([A-Z])$/.exec(code) || /^Digit(\d)$/.exec(code);
  if (m) return m[1];
  m = /^Numpad(.+)$/.exec(code);
  if (m) return 'Num ' + m[1].replace('Divide', '/').replace('Multiply', '*').replace('Subtract', '-').replace('Add', '+').replace('Decimal', '.');
  return code;
}

const STORE = 'nhl94.keys';
export function loadKeys() {
  let saved = {};
  try { saved = JSON.parse(localStorage.getItem(STORE) || '{}') || {}; } catch (e) { saved = {}; }
  const ok = (k) => k === 'none' || (SCANCODE[k] && !RESERVED[k]);
  // One key, one job. The saved rows come first: a key saved twice (an older page let F or G
  // be a button) keeps its first row. Then the rows with nothing saved (Y, new since) take
  // their default if it is free, else a free spare (Y), else none -- so a new row never takes
  // a key somebody chose. Y also leaves player 2's saved keys alone.
  const out = {}, seen = new Set();
  for (const b of ALL) {
    const k = saved[b];
    if (!ok(k) || (k !== 'none' && seen.has(k))) continue;
    out[b] = k;
    if (k !== 'none') seen.add(k);
  }
  const p2 = new Set(Object.values(readJson(STORE2)));
  for (const b of ALL) {
    if (b in out) continue;
    const free = (k) => !seen.has(k) && !(b === 'Y' && p2.has(k));
    out[b] = [DEFAULT_KEYS[b], ...(b === 'Y' ? Y_SPARE_KEYS : [])].find(free) || 'none';
    if (out[b] !== 'none') seen.add(out[b]);
  }
  return Object.fromEntries(ALL.map((x) => [x, out[x]]));
}
function saveKeys(keys) { localStorage.setItem(STORE, JSON.stringify(keys)); }
export const isDefault = (keys) => ALL.every((b) => keys[b] === DEFAULT_KEYS[b]);

// Player 2's keys. No key has two jobs across player 1, player 2 and the
// hotkeys: player 1's keys win, and a player 2 button whose key is taken
// (a saved one, an older page's, or its default) falls back to its default,
// then to a free spare key, then to none.
const STORE2 = 'nhl94.keys.p2';
export function resolveKeys2(want, keys1) {
  const used = new Set(ALL.map((b) => keys1[b]));
  const ok = (k) => SCANCODE[k] && !RESERVED[k] && !used.has(k);
  const out = {};
  for (const b of BUTTONS2) {
    const k = [want[b], DEFAULT_KEYS2[b], ...SPARE_KEYS].find(ok) || 'none';
    out[b] = k;
    used.add(k);
  }
  return out;
}
export function loadKeys2(keys1 = loadKeys()) {
  let saved = {};
  try { saved = JSON.parse(localStorage.getItem(STORE2) || '{}') || {}; } catch (e) { saved = {}; }
  return resolveKeys2(saved, keys1);
}
function saveKeys2(keys) { localStorage.setItem(STORE2, JSON.stringify(keys)); }

// Set `values` (Map key -> value) in an ini section, adding the section and any
// missing keys; every other line stays as it is.
export function setIniKeys(lines, section, values, keep = () => true) {
  let start = lines.findIndex((l) => l.trim().toLowerCase() === `[${section}]`);
  if (start < 0) {
    if (lines.length && lines[lines.length - 1] !== '') lines.push('');
    lines.push(`[${section}]`);
    start = lines.length - 1;
  }
  let end = start + 1;
  while (end < lines.length && !/^\s*\[/.test(lines[end])) end++;
  const want = new Map(values);
  for (let i = start + 1; i < end; i++) {
    const m = /^\s*([A-Za-z0-9_.]+)\s*=\s*(.*?)\s*(;.*)?$/.exec(lines[i]);
    if (m && want.has(m[1])) {
      if (keep(m[1], m[2])) lines[i] = `${m[1]} = ${want.get(m[1])}`;
      want.delete(m[1]);
    }
  }
  lines.splice(start + 1, 0, ...[...want].map(([k, v]) => `${k} = ${v}`));
}

// nhl94Boot.prepare(FS): put each person's device, keys and gamepad buttons into
// /persist/settings.ini [input.p1]..[input.p4] and the camera / zoom hotkeys into
// /persist/nhl94-control.ini [control], leaving every other line (and the
// game's other settings) as it is.
// people: one { device, keys, pad } per person playing at this computer (what
// initPlayers().launch() gives): device 1 keyboard / 2 gamepad / 3 both / 0 none,
// keys: that person's key set (null = no keys), pad: their gamepad buttons.
// Without it: one person, player 1 on keyboard and gamepad. The people who are
// not playing get device 0, since settings.ini persists between games.
// sixY: the cartridge gives the 6-button Y a job (rom_profile.js sixButtonY): the people's pads
// read Y as an extra (pad_type 2: still 3-button on the console's port, so the hack's own reader
// never sees it and only the game's glue applies it, the same in every mode; runner/input_map.h).
// X, Z and Mode stay unbound. On every other cartridge the pads are plain 3-button (pad_type 0).
export function writeKeysIni(FS, people = null, { sixY = false } = {}) {
  const path = '/persist/settings.ini';
  let lines = [];
  try { lines = FS.readFile(path, { encoding: 'utf8' }).split('\n'); } catch (e) { lines = []; }
  const keys = loadKeys();
  if (!people) people = [{ device: 3, keys, pad: loadPad(0) }];
  for (let i = 0; i < PEOPLE_MAX; i++) {
    const p = people[i];
    setIniKeys(lines, `input.p${i + 1}`, p ? [
      ['device', String(p.device)],
      ['pad_type', sixY ? '2' : '0'],
      ...BUTTONS.map(([b]) => [`key.${b}`, String((p.keys && SCANCODE[p.keys[b]]) || 0)]),
      ...BUTTONS.map(([b]) => [`pad.${b}`, p.pad[b] || 'none']),
      ...['X', 'Z', 'Mode'].flatMap((b) => [[`key.${b}`, '0'], [`pad.${b}`, 'none']]),
    ] : [['device', '0'], ['pad_type', '0']]);
  }
  // The pad buttons the game reads from the people who use a gamepad.
  // Y counts only where the game reads it (sixY).
  const used = new Set(people.filter((p) => p.device & 2)
    .flatMap((p) => BUTTONS.filter(([b]) => sixY || b !== 'Y').map(([b]) => p.pad[b])));
  // The shoulders are the practice game's quicksave (LB) and quickload (RB):
  // a shoulder that is now a game button loses its state shortcut, and gets it
  // back once it is free again (a shortcut set elsewhere is left alone).
  const states = [['save', SDL_LB], ['load', SDL_RB]];
  setIniKeys(lines, 'controller.states',
    states.map(([k, btn]) => [k, used.has(`button:${btn}`) ? 'none' : 'original']),
    (k, v) => { const btn = k === 'save' ? SDL_LB : SDL_RB; return used.has(`button:${btn}`) ? v === 'original' : v === 'none'; });
  FS.writeFile(path, lines.join('\n').replace(/\n*$/, '\n'));

  // The game polls the hotkey buttons on every gamepad: one that is a game button
  // for somebody playing is off (its key still works).
  const hot = people[0].pad;
  const hotPad = (b) => (used.has(hot[b] || DEFAULT_PAD[b]) ? 'none' : hot[b] || DEFAULT_PAD[b]);
  const cpath = '/persist/nhl94-control.ini';
  let clines = [];
  try { clines = FS.readFile(cpath, { encoding: 'utf8' }).split('\n'); } catch (e) { clines = []; }
  setIniKeys(clines, 'control', [
    ['camera_key', String(SCANCODE[keys.Camera] || 0)], ['camera_pad', hotPad('Camera')],
    ['zoom_key', String(SCANCODE[keys.Zoom] || 0)], ['zoom_pad', hotPad('Zoom')],
  ]);
  FS.writeFile(cpath, clines.join('\n').replace(/\n*$/, '\n'));
}
// ---- Gamepad ----------------------------------------------------------------
// Bindings are the game's own strings: "button:N" (SDL_GameControllerButton)
// or "axis:N:+" / "axis:N:-" (SDL_GameControllerAxis).
const SDL_BACK = 4, SDL_GUIDE = 5, SDL_LS = 7, SDL_RS = 8, SDL_LB = 9, SDL_RB = 10;
// The game's defaults (runner/input_map.c input_map_init_defaults).
export const DEFAULT_PAD = {
  Up: 'button:11', Down: 'button:12', Left: 'button:13', Right: 'button:14',
  A: 'button:1', B: 'button:0', C: 'button:2', Start: 'button:6', Y: 'button:3',
  Camera: `button:${SDL_LS}`, Zoom: `button:${SDL_RS}`,
};
// Browser Gamepad button index -> the game's binding (SDL's browser mapping,
// SDL_gamecontrollerdb.h "Standard Gamepad": triggers are SDL axes 4 and 5).
const FROM_BROWSER = [
  'button:0', 'button:1', 'button:2', 'button:3', `button:${SDL_LB}`, `button:${SDL_RB}`, 'axis:4:+', 'axis:5:+',
  `button:${SDL_BACK}`, 'button:6', `button:${SDL_LS}`, `button:${SDL_RS}`,
  'button:11', 'button:12', 'button:13', 'button:14', `button:${SDL_GUIDE}`,
];
const PAD_NAMES = {
  'button:0': 'A / Cross', 'button:1': 'B / Circle', 'button:2': 'X / Square', 'button:3': 'Y / Triangle',
  [`button:${SDL_BACK}`]: 'Back / Select', [`button:${SDL_GUIDE}`]: 'Guide / Home', 'button:6': 'Start / Options',
  [`button:${SDL_LS}`]: 'Left stick click', [`button:${SDL_RS}`]: 'Right stick click',
  [`button:${SDL_LB}`]: 'LB / L1', [`button:${SDL_RB}`]: 'RB / R1',
  'button:11': 'D-pad ↑', 'button:12': 'D-pad ↓', 'button:13': 'D-pad ←', 'button:14': 'D-pad →',
  'axis:4:+': 'LT / L2', 'axis:5:+': 'RT / R2',
  'axis:2:-': 'Right stick ←', 'axis:2:+': 'Right stick →', 'axis:3:-': 'Right stick ↑', 'axis:3:+': 'Right stick ↓',
  none: '–',
};
export const padName = (bind) => PAD_NAMES[bind] || bind;
// A gamepad the browser has no layout for (Gamepad.mapping is not "standard",
// e.g. many Sega-style USB pads) reports its raw buttons in the slots of the
// standard layout, so "RB / R1" would really be its 6th button, whatever is
// printed on it. Such a pad's buttons are named by number instead. The game
// reads the same slots (SDL's browser mapping), so the bindings stay the same.
export function rawPadName(bind) {
  const i = FROM_BROWSER.indexOf(bind);
  if (i >= 0) return `Button ${i + 1}`;
  const m = /^axis:([0-9]):([+-])$/.exec(bind);
  if (m) return `Axis ${+m[1] + 1} ${m[2]}`;
  return PAD_NAMES[bind] || bind;
}
const hasLayout = (g) => g.mapping === 'standard';

// Three-button layouts: one click puts the game's A, B and C on a pad's three
// main buttons in any of the six orders, with no button presses (for when
// pressing to assign does not work). Each pad type names its three buttons as
// printed on it, with their browser slots (FROM_BROWSER numbering).
const JOBS = { A: 'flip pass / hook', B: 'pass', C: 'shoot' };   // what the cartridge does with each
const PAD_TYPES = [
  { id: 'xbox', name: 'Xbox / PlayStation pad', keys: [['A / Cross', 'button:0'], ['B / Circle', 'button:1'], ['X / Square', 'button:2']], usual: 'BAC', note: 'default' },
  { id: 'sega-lb', name: 'Sega-style pad, C on LB', keys: [['A', 'button:0'], ['B', 'button:1'], ['C', `button:${SDL_LB}`]], usual: 'ABC', note: 'as on the Genesis' },
  { id: 'sega-rb', name: 'Sega-style pad, C on RB', keys: [['A', 'button:0'], ['B', 'button:1'], ['C', `button:${SDL_RB}`]], usual: 'ABC', note: 'as on the Genesis' },
];
// The game button each of the three pad buttons sends, in all six orders.
const ORDERS = ['ABC', 'BAC', 'BCA', 'ACB', 'CAB', 'CBA'];
const layoutBinds = (type, order) => Object.fromEntries(type.keys.map(([, bind], i) => [order[i], bind]));
const layoutName = (type, order) => type.keys.map(([label], i) => `${label}: ${JOBS[order[i]]}`).join(', ')
  + (order === type.usual ? ` (${type.note})` : '');
// Gamepad buttons a page cannot have.
const PAD_RESERVED = { [`button:${SDL_GUIDE}`]: 'belongs to the system' };


// Each person's gamepad buttons (players 1-4, the same defaults). Only player 1
// has the camera / zoom hotkeys.
const PAD_STORES = ['nhl94.pad', 'nhl94.pad.p2', 'nhl94.pad.p3', 'nhl94.pad.p4'];
const padNames = (i) => (i === 0 ? ALL : BUTTONS2);
// The saved buttons first (a button saved twice keeps its first row), then the rows with
// nothing saved (Y, new since) take their default only if it is free, else none.
function padFromSaved(saved, names) {
  const out = {}, seen = new Set();
  for (const b of names) {
    const v = saved[b];
    if (!PAD_NAMES[v] || PAD_RESERVED[v] || (v !== 'none' && seen.has(v))) continue;
    out[b] = v;
    seen.add(v);
  }
  for (const b of names) {
    if (b in out) continue;
    out[b] = seen.has(DEFAULT_PAD[b]) ? 'none' : DEFAULT_PAD[b];
    seen.add(out[b]);
  }
  return Object.fromEntries(names.map((x) => [x, out[x]]));
}
const readJson = (store) => {
  try { return JSON.parse(localStorage.getItem(store) || '{}') || {}; } catch (e) { return {}; }
};
export const loadPad = (i = 0) => padFromSaved(readJson(PAD_STORES[i]), padNames(i));
export const loadPad2 = () => loadPad(1);
const padStored = (i) => localStorage.getItem(PAD_STORES[i]) !== null;
const savePad = (i, pad) => localStorage.setItem(PAD_STORES[i], JSON.stringify(pad));
const isDefaultPad = (pad, names = ALL) => names.every((b) => pad[b] === DEFAULT_PAD[b]);
// The layout last used on each gamepad model (Gamepad.id): a person with no
// saved buttons of their own starts with it. One small store, newest last.
const MODEL_STORE = 'nhl94.padModels';
const MODELS_MAX = 12;
const loadModels = () => {
  const saved = readJson(MODEL_STORE), out = {};
  for (const [id, p] of Object.entries(saved)) if (p && typeof p === 'object') out[id] = padFromSaved(p, BUTTONS2);
  return out;
};
function saveModel(id, pad) {
  const models = loadModels();
  delete models[id];
  models[id] = Object.fromEntries(BUTTONS2.map((b) => [b, pad[b]]));
  for (const old of Object.keys(models).slice(0, -MODELS_MAX)) delete models[old];
  localStorage.setItem(MODEL_STORE, JSON.stringify(models));
}
// The connected gamepads (the browser shows one only after a button press).
const connectedPads = () => [...(navigator.getGamepads ? navigator.getGamepads() : [])].filter((g) => g && g.connected);
// "Xbox Wireless Controller (STANDARD GAMEPAD Vendor: 045e ...)" -> "Xbox Wireless Controller"
const padLabel = (g) => (g.id.replace(/\s*\(.*$/, '').replace(/^[0-9a-f]{4}-[0-9a-f]{4}-/i, '').trim() || 'Gamepad');
const pressed = (b) => b && (b.pressed || b.value > 0.5);
// The game binding being held on a gamepad right now: what the game would read.
function padHeld(g, bind) {
  const i = FROM_BROWSER.indexOf(bind);
  if (i >= 0 && pressed(g.buttons[i])) return true;
  const m = /^axis:([0-3]):([+-])$/.exec(bind);
  return !!m && (m[2] === '+' ? g.axes[+m[1]] > 0.5 : g.axes[+m[1]] < -0.5);
}

// Keys the game itself uses (not changeable), with their gamepad buttons.
const GAME_KEYS = [
  ['F3', 'Performance display on / off', ''],
];
const PAD_SEEN = 'nhl94.padSeen';   // a gamepad was used on this browser before

const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
};

// ---- Who plays, with what ----------------------------------------------------
// One card per person at this computer (one to four, the same on the lobby and the
// practice page): the person's controller, a ready-made layout, custom keys and
// gamepad buttons, and a live test. A gamepad is stored by its id and browser
// index and matched again on reload (same index and id first, then the same id).
// Two people never get the same pad, and at most two share the keyboard: the first
// keyboard person uses the player 1 key set, the second the player 2 set. Until
// someone chooses, the defaults follow the pads connected: the people who find no
// pad use the keyboard (two at most), the rest get the pads in order.
// One person is the plain case: keyboard and any gamepad together (device 3).
const DEV_STORE = 'nhl94.devices';
const sortedPads = () => connectedPads().sort((a, b) => a.index - b.index);
const padDesc = (g) => `Gamepad ${g.index + 1}: ${padLabel(g)}`;
const STICK = { Up: (g) => g.axes[1] < -0.5, Down: (g) => g.axes[1] > 0.5, Left: (g) => g.axes[0] < -0.5, Right: (g) => g.axes[0] > 0.5 };
const sameBinds = (a, b) => BUTTONS2.every((x) => a[x] === b[x]);

// root: the page's empty <details class="card">: it gets its title and the content.
// names: the people's names for the cards. onChange() runs after every change
// (and when a gamepad comes or goes). setPeople(people[1..4], { rich }) says who plays:
// each person is a name or { name, sub (the seat or position, under the name), lobby (their
// lobby name, when it says more than the name), action: { label, title, act, onClick }
// (a button in the card's corner, e.g. Remove) }. rich: the panel has more than the
// controls (a head box, extras): it opens when that begins and is titled Players.
// extras: one element per person, put in that person's card (the practice page's
// position and "plays as"; the page shows and hides it). head: an element at the top
// of the panel (the room's "add local player" box).
// launch() -> { devices: per person (settings.ini device: 1 keyboard, 2 gamepad,
// 3 both for one person, 0 no controller), pads: "1,0,-,2" (GENESIS_LOCAL_PADS),
// fellBack: [bool] (a chosen pad that is not connected), missing: [bool] (no
// controller at all), people: [{ device, keys, pad }] for writeKeysIni }.
// A person's colour (the star and name tag in the game): the dot on their card and rows.
export const personDot = (i) => {
  const d = el('span', `pdot pc${i + 1}`);
  d.setAttribute('aria-hidden', 'true');
  return d;
};
// "Player 3 has no controller — the CPU plays that position." (one line near Play / Ready).
export function noControllerLine(names, missing, lock) {
  const none = names.filter((_, i) => missing[i]);
  if (!none.length) return '';
  return `${none.join(' and ')} ${none.length > 1 ? 'have' : 'has'} no controller — `
    + (lock ? (none.length > 1 ? 'the CPU plays those positions.' : 'the CPU plays that position.') : 'the game starts without them.');
}
export function initPlayers(root, { names: first = ['Player 1'], onChange = () => {}, extras = [], head = null, online = false } = {}) {
  let n = 1;
  // The cartridge gives Y a job (setY): its row shows -- online on the first person's card only,
  // as the 2nd-4th person at a computer send no Y (online: the lobby page).
  let yOn = false;
  const yShown = (i) => yOn && !(online && i > 0);
  const shownButtons = (i) => BUTTONS.filter(([b]) => b !== 'Y' || yShown(i));
  let names = [];
  let infos = [];   // per person: { sub, lobby, action }
  let rich = false;
  let keys = loadKeys();
  let keys2 = loadKeys2(keys);
  const padB = [0, 1, 2, 3].map(loadPad);       // each person's gamepad buttons
  const padSaved = [0, 1, 2, 3].map(padStored); // false: still the model's layout, not their own choice
  let models = loadModels();
  const saved = readJson(DEV_STORE);
  const okDev = (d) => d === null || (d && typeof d.id === 'string' && Number.isInteger(d.index));
  let auto = saved.auto !== false || !Array.isArray(saved.d) || !saved.d.every(okDev);
  const chosen = [null, null, null, null];
  if (!auto) saved.d.slice(0, PEOPLE_MAX).forEach((d, i) => { chosen[i] = d ? { id: d.id, index: d.index } : null; });
  let joining = null;           // { next, before, base }: "press a button on each gamepad"
  let waiting = null;           // { person, set, kind: 'key' | 'pad', button } being rebound
  let setup = null;             // the buttons still to press in "Set up gamepad"
  let padBase = null;           // the gamepad buttons / axes held when rebinding started
  const rawPad = [false, false, false, false];   // that person's gamepad has no standard layout
  const nameOf = (i, bind) => (rawPad[i] ? rawPadName(bind) : padName(bind));
  const saveDev = () => localStorage.setItem(DEV_STORE, JSON.stringify({ auto, d: chosen }));
  const keyObj = (s) => (s === 0 ? keys : keys2);

  // Each person's controller now. pad: the gamepad (null = none), missing: the
  // chosen one that is not connected; set: the key set (0 or 1, -1 none).
  function assign() {
    const pads = sortedPads();
    const out = [];
    if (n === 1) return [{ pad: null, device: 3, set: 0 }];
    const kb = Math.min(2, Math.max(0, n - pads.length));
    if (auto) {
      for (let i = 0; i < n; i++) out.push({ pad: i < kb ? null : pads[i - kb] || null });
    } else {
      // Everybody's own pad first (same index and id), then another of the same model.
      const taken = new Set(), got = [];
      for (let i = 0; i < n; i++) {
        const c = chosen[i];
        const g = c && pads.find((x) => x.index === c.index && x.id === c.id);
        if (g) taken.add(g.index);
        got.push(g || null);
      }
      for (let i = 0; i < n; i++) {
        const c = chosen[i];
        if (c && !got[i]) { got[i] = pads.find((x) => x.id === c.id && !taken.has(x.index)) || null; if (got[i]) taken.add(got[i].index); }
        out.push(got[i] ? { pad: got[i] } : c ? { pad: null, missing: c } : { pad: null });
      }
    }
    let k = 0;
    for (const r of out) {
      r.device = r.pad ? 2 : k < 2 ? 1 : 0;
      r.set = r.device === 1 ? k++ : -1;
    }
    return out;
  }
  // The gamepads a person's setting up and test listen to: with one person, any.
  const padsFor = (i, r) => (n === 1 ? connectedPads() : r[i] && r[i].pad ? [r[i].pad] : []);
  const fix = () => {   // freeze what is shown into `chosen` when someone decides
    if (n === 1) return;
    assign().forEach((e, i) => { chosen[i] = e.pad ? { id: e.pad.id, index: e.pad.index } : e.missing || null; });
  };
  // A person with no buttons of their own starts with the layout last used on their
  // pad's model, once per pad model (what others change later is not theirs).
  const adopted = [null, null, null, null];
  function adopt(r) {
    for (let i = 0; i < n; i++) {
      const g = padsFor(i, r)[0];
      if (padSaved[i] || !g || adopted[i] === g.id) continue;
      adopted[i] = g.id;
      if (models[g.id]) padB[i] = padFromSaved({ ...padB[i], ...models[g.id] }, padNames(i));
    }
  }

  // ---- Elements ----
  const padStatus = el('p', 'pad-status');
  padStatus.setAttribute('aria-live', 'polite');
  // What the browser reports from the gamepads right now, raw: for telling a
  // gamepad the browser cannot read apart from a game that ignores it.
  const padRaw = el('pre', 'hint pad-raw');
  const rawBox = el('details', 'card-custom');
  rawBox.append(el('summary', null, 'Gamepad not working? See what the browser reads'), padRaw);
  rawBox.hidden = true;
  const updates = new Map();   // gamepad index -> [last timestamp, times it changed]
  const showRaw = (pads) => {
    rawBox.hidden = !pads.length;
    if (!rawBox.open) return;
    const lines = pads.map((g) => {
      const u = updates.get(g.index) || [g.timestamp, 0];
      if (g.timestamp !== u[0]) { u[0] = g.timestamp; u[1]++; }
      updates.set(g.index, u);
      const held = [];
      g.buttons.forEach((b, i) => { if (pressed(b) || (b && b.value > 0.05)) held.push(b.value > 0 && b.value < 1 ? `${i + 1} (${b.value.toFixed(2)})` : String(i + 1)); });
      return `Gamepad ${g.index + 1}: ${g.id}\n  layout: ${g.mapping || 'none'}, ${g.buttons.length} buttons, ${g.axes.length} axes, `
        + `updates: ${u[1]}\n  buttons held: ${held.join(', ') || 'none'}\n  axes: ${[...g.axes].map((v) => v.toFixed(2)).join('  ')}`;
    });
    const text = lines.join('\n');
    if (padRaw.textContent !== text) padRaw.textContent = text;
  };
  const badge = el('span', 'pill pad-badge');
  const summary = el('summary');
  const summaryText = el('span', null, 'Controls (keyboard and gamepad)');
  summary.append(summaryText, badge);

  // Several people: join by pressing, the way to swap, and who has no controller.
  const joinBtn = el('button', 'secondary', 'Press a button on each gamepad');
  joinBtn.type = 'button';
  joinBtn.title = 'The first gamepad you press goes to the first person, the next to the second, and so on';
  joinBtn.addEventListener('click', () => (joining ? stopJoin() : startJoin()));
  const swapBtn = el('button', 'secondary', 'Swap');
  swapBtn.type = 'button';
  swapBtn.title = 'Swap the two controllers';
  swapBtn.addEventListener('click', () => {
    fix(); auto = false;
    [chosen[0], chosen[1]] = [chosen[1], chosen[0]];
    saveDev(); render(); notify();
  });
  const joinNote = el('p', 'hint');
  joinNote.setAttribute('role', 'status');
  const joinBox = el('div', 'join-box');
  joinBox.append(joinBtn, swapBtn, joinNote);
  // Who is missing a controller is said once per person, in their card (and by the page near Play / Ready).
  const colourNote = el('p', 'hint', 'Each colour is that person’s star and name tag in the game.');

  const grid = el('div', 'player-grid');
  const cards = [0, 1, 2, 3].map((i) => makeCard(i));
  grid.append(...cards.map((c) => c.box));
  // One compact help: the gamepad status and how changing buttons works.
  const helpBox = el('details', 'card-custom help-box');
  helpBox.append(el('summary', null, 'Help with gamepads and keys'), padStatus,
    el('p', 'hint controls-hint', 'Click a key or gamepad button to change it, then press the new one (for the gamepad, '
      + 'Delete leaves it without a button). With one person the keyboard and the gamepad work at the same time, so anything '
      + 'your gamepad has no button for stays on its key. The left stick always moves too. Controls stay in this '
      + 'browser and apply from the next game you start.'));
  const yHelp = el('p', 'hint y-help', Y_HELP + (online ? Y_HELP_ONLINE : ''));
  yHelp.hidden = true;
  const content = el('div', 'controls-body');
  content.append(...(head ? [head] : []), joinBox, colourNote, yHelp, grid, rawBox, helpBox);
  root.replaceChildren(summary, content);

  function makeCard(i) {
    const c = { i, rows: new Map(), btns: new Map() };
    c.box = el('section', `player-card pc${i + 1}`);
    // The header: the person's colour, "Player 2", where they play, and a corner action (Remove).
    c.dot = personDot(i);
    c.title = el('h3');
    c.sub = el('span', 'hint psub');
    c.lobby = el('span', 'hint plobby');
    c.act = el('button', 'secondary');
    c.act.type = 'button';
    c.top = el('div', 'card-head');
    const who = el('div', 'card-who');
    who.append(c.title, c.sub, c.lobby);
    c.top.append(c.dot, who, c.act);
    c.sel = el('select');
    c.sel.addEventListener('change', () => setDevice(i, c.sel.value));
    c.selKey = null;   // null: no options built yet
    c.devNote = el('span', 'hint');
    c.dev = el('label', 'fld');   // the controller, beside the layout
    c.dev.append(el('span', null, 'Controller'), c.sel, c.devNote);
    c.msg = el('p', 'hint warn');
    c.msg.setAttribute('role', 'status');
    // Three-button layout: pad type and order in one list.
    c.layoutSel = el('select');
    c.layoutSel.add(new Option('Your own buttons (set below)', ''));
    for (const type of PAD_TYPES) {
      const g = document.createElement('optgroup');
      g.label = type.name;
      for (const order of [type.usual, ...ORDERS.filter((o) => o !== type.usual)]) g.append(new Option(layoutName(type, order), `${type.id}:${order}`));
      c.layoutSel.append(g);
    }
    c.layoutSel.addEventListener('change', () => {
      if (!c.layoutSel.value) return;
      const [id, order] = c.layoutSel.value.split(':');
      const type = PAD_TYPES.find((t) => t.id === id);
      const want = layoutBinds(type, order);
      // A pad button belongs to one game button: any other row using one of these loses it.
      const used = new Set(Object.values(want));
      for (const b of padNames(i)) if (!(b in want) && used.has(padB[i][b])) padB[i][b] = 'none';
      Object.assign(padB[i], want);
      waiting = null; setup = null;
      setNote(i, `${type.name}: ${layoutName(type, order)}. It applies from the next game you start.`);
      changed(i);
    });
    c.layoutRow = el('label', 'fld pad-layout');
    c.layoutRow.append(el('span', null, 'Three-button layout'), c.layoutSel);
    c.devRow = el('div', 'dev-row');
    c.devRow.append(c.dev, c.layoutRow);
    c.setupBtn = el('button', 'link pad-setup', 'Set up gamepad');
    c.setupBtn.type = 'button';
    c.setupBtn.title = 'Press A, B, C, Start and Up on your gamepad, one after the other';
    c.setupBtn.addEventListener('click', () => {
      setupSeq = ['A', 'B', 'C', 'Start', ...(yShown(i) ? ['Y'] : []), 'Up'];
      setup = setupSeq.slice(1);
      start({ person: i, kind: 'pad', button: setupSeq[0] });
    });
    c.live = el('p', 'pad-live');
    c.live.setAttribute('aria-hidden', 'true');   // a test for the eyes: not read out on every press
    // The buttons: a table, folded away for several people (a card then stays short).
    c.table = el('table', 'controls');
    c.head = el('thead');
    c.body = el('tbody');
    c.gbody = el('tbody');
    c.gbody.className = 'game-keys';
    c.table.append(c.head, c.body, c.gbody);
    c.custom = el('details', 'card-custom');
    c.custom.open = true;   // one person is where it starts: the table is the card (setPeople folds it for several)
    c.custom.append(el('summary', null, 'Custom buttons'), c.table);
    c.note = el('p', 'controls-note');
    c.note.setAttribute('role', 'status');
    c.resetKeys = el('button', 'link', 'Reset keys');
    c.resetPad = el('button', 'link', 'Reset gamepad');
    c.copyBtn = el('button', 'link', 'Copy layout to everyone');
    for (const b of [c.resetKeys, c.resetPad, c.copyBtn]) b.type = 'button';
    c.resetKeys.onclick = () => {
      const s = waiting ? waiting.set : curSet(i);
      if (s === 1) keys2 = resolveKeys2(DEFAULT_KEYS2, keys); else keys = { ...DEFAULT_KEYS };
      waiting = null; setNote(i, ''); changed();
    };
    c.resetPad.onclick = () => { padB[i] = padFromSaved({}, padNames(i)); waiting = null; setNote(i, ''); changed(i); };
    c.copyBtn.onclick = () => {
      for (let j = 0; j < PEOPLE_MAX; j++) {
        if (j === i) continue;
        for (const [b] of BUTTONS) padB[j][b] = padB[i][b];
        padB[j] = padFromSaved(padB[j], padNames(j));
        padSaved[j] = true; savePad(j, padB[j]);
      }
      setNote(i, 'Everyone has this layout now. It applies from the next game you start.');
      changed(i);
    };
    c.foot = el('div', 'controls-resets');
    c.foot.append(c.resetKeys, c.resetPad, c.copyBtn);
    c.box.append(c.top, ...(extras[i] ? [extras[i]] : []), c.devRow, c.msg, c.setupBtn, c.live, c.custom, c.note, c.foot);
    return c;
  }
  const setNote = (i, text) => { cards[i].note.textContent = text; };
  const curSet = (i) => assign()[i].set;
  const notify = () => onChange();

  // ---- Showing ----
  function currentLayout(i) {
    for (const type of PAD_TYPES) {
      for (const order of ORDERS) {
        const want = layoutBinds(type, order);
        if (['A', 'B', 'C'].every((b) => padB[i][b] === want[b])) return `${type.id}:${order}`;
      }
    }
    return '';
  }
  function renderTable(c, showKeys, showPad, set) {
    const i = c.i;
    c.rows.clear();
    c.btns.clear();
    const row = ([b, label]) => {
      const kw = waiting && waiting.person === i && waiting.kind === 'key' && waiting.button === b;
      const pw = waiting && waiting.person === i && waiting.kind === 'pad' && waiting.button === b;
      const tr = el('tr');
      tr.append(el('td', null, label));
      if (showKeys) {
        const kbtn = el('button', 'key-btn', kw ? 'Press a key…' : keyName(keyObj(set)[b]));
        kbtn.type = 'button';
        kbtn.dataset.person = String(i);
        kbtn.dataset.button = b;
        kbtn.title = `Change the key for ${label}`;
        kbtn.classList.toggle('waiting', kw);
        kbtn.onclick = () => start(kw ? null : { person: i, set, kind: 'key', button: b });
        const k = el('td'); k.append(kbtn);
        tr.append(k);
        c.btns.set(`${i}:key:${b}`, kbtn);
      }
      if (showPad) {
        const pbtn = el('button', 'key-btn pad-btn', pw ? 'Press a button…' : nameOf(i, padB[i][b]));
        pbtn.type = 'button';
        pbtn.dataset.person = String(i);
        pbtn.dataset.padButton = b;
        pbtn.title = `Change the gamepad button for ${label}`;
        pbtn.classList.toggle('waiting', pw);
        pbtn.onclick = () => start(pw ? null : { person: i, kind: 'pad', button: b });
        const p = el('td'); p.append(pbtn);
        tr.append(p);
        c.btns.set(`${i}:pad:${b}`, pbtn);
      }
      c.rows.set(b, tr);
      return tr;
    };
    const head = el('tr');
    for (const h of ['Button', showKeys && 'Keyboard', showPad && 'Gamepad']) if (h) head.append(el('th', null, h));
    c.head.replaceChildren(head);
    c.body.replaceChildren(...shownButtons(i).map(row));
    // Player 1's view hotkeys (changeable), then the keys the game uses itself, in the same columns.
    const ghead = el('tr');
    const gth = el('th', null, 'In the game (only on your screen)');
    gth.colSpan = 3;
    ghead.append(gth);
    const fixed = GAME_KEYS.map(([key, what, padBtn]) => {
      const tr = el('tr');
      const k = el('td'); k.append(el('kbd', null, key));
      tr.append(el('td', null, what));
      if (showKeys) tr.append(k);
      if (showPad) tr.append(el('td', 'pad', padBtn || '–'));
      return tr;
    });
    c.gbody.replaceChildren(ghead, ...(i === 0 ? HOTKEYS.map(row) : []), ...(i === 0 ? fixed : []));
    c.gbody.hidden = i !== 0;
  }

  function renderCard(c, r, pads, all) {
    const i = c.i, multi = n > 1;
    const showKeys = !multi || r.set >= 0, showPad = !multi || !!r.pad;
    const info = infos[i] || {};
    // The header is for several people (one person is just "Controls"): colour, name, seat, corner action.
    c.top.hidden = !multi;
    c.title.hidden = !multi;
    c.title.textContent = names[i];
    c.sub.textContent = info.sub || '';
    c.sub.hidden = !info.sub;
    c.lobby.textContent = info.lobby || '';
    c.lobby.hidden = !info.lobby;
    const act = info.action;
    c.act.hidden = !act;
    if (act) {
      c.act.textContent = act.label;
      c.act.title = act.title || '';
      c.act.setAttribute('aria-label', act.title || act.label);
      c.act.dataset.act = act.act || '';
      c.act.onclick = act.onClick;
    }
    c.box.classList.toggle('solo', !multi);
    c.box.classList.toggle('multi', multi);
    c.custom.classList.toggle('solo', !multi);
    c.dev.hidden = !multi;
    if (multi) {
      const others = all.filter((x, k) => k !== i && x.device === 1).length;
      const key = pads.map((g) => g.index + g.id).join('|') + (r.missing ? 'm' + r.missing.index + r.missing.id : '')
        + (others >= 2 ? 'f' : '') + (r.device === 0 ? 'n' : '');
      if (c.selKey !== key) {   // rebuild the options only when the pads changed, so an open list stays
        c.selKey = key;
        c.sel.replaceChildren();
        const kbOpt = new Option('Keyboard', 'kb');
        if (others >= 2 && r.device !== 1) kbOpt.disabled = true;
        c.sel.add(kbOpt);
        for (const g of pads) c.sel.add(new Option(padDesc(g), String(g.index)));
        if (r.missing) c.sel.add(new Option(`${padLabel(r.missing)} (not connected)`, 'missing'));
        if (r.device === 0) c.sel.add(new Option('No controller', 'none'));
      }
      c.sel.value = r.pad ? String(r.pad.index) : r.missing ? 'missing' : r.device === 0 ? 'none' : 'kb';
      c.sel.setAttribute('aria-label', `${names[i]}: keyboard or gamepad`);
      c.devNote.textContent = r.set >= 0 ? `keys: set ${r.set + 1}` : '';
      // Said here once per person; the page adds one short line near Play / Ready.
      c.msg.textContent = r.device === 0
        ? `No controller${r.missing ? ' (its gamepad is not connected)' : ''}. Connect a gamepad and press a button on it.`
        : r.missing ? 'The chosen gamepad is not connected: press a button on it. Until then this person plays on the keyboard.' : '';
    } else {
      c.msg.textContent = '';
    }
    c.msg.hidden = !c.msg.textContent;
    c.layoutSel.setAttribute('aria-label', `${names[i]}: three-button layout`);
    c.layoutRow.hidden = !showPad;
    c.layoutSel.value = currentLayout(i);
    c.setupBtn.hidden = !(multi ? r.pad : pads.length);
    c.live.hidden = !showPad || !(multi ? r.pad : pads.length);
    c.custom.hidden = !showKeys && !showPad;
    renderTable(c, showKeys, showPad, Math.max(0, r.set));
    c.resetKeys.hidden = !showKeys || (r.set === 1 ? BUTTONS2.every((b) => keys2[b] === DEFAULT_KEYS2[b]) : isDefault(keys));
    c.resetPad.hidden = !showPad || isDefaultPad(padB[i], padNames(i));
    c.copyBtn.hidden = !multi || !showPad;
    c.foot.hidden = c.resetKeys.hidden && c.resetPad.hidden && c.copyBtn.hidden;
  }

  const focusKey = () => {
    const a = typeof document !== 'undefined' ? document.activeElement : null;
    const d = a && a.dataset;
    return d && d.person !== undefined ? `${d.person}:${d.button !== undefined ? 'key:' + d.button : 'pad:' + d.padButton}` : '';
  };
  function render() {
    const r = assign(), pads = sortedPads();
    adopt(r);
    const f = focusKey();
    const multi = n > 1;
    joinBox.hidden = !multi;
    colourNote.hidden = !multi;
    summaryText.textContent = multi || rich || (head && !head.hidden) ? 'Players and controls' : 'Controls (keyboard and gamepad)';
    joinBtn.textContent = joining ? 'Stop (Esc)' : 'Press a button on each gamepad';
    joinBtn.setAttribute('aria-pressed', String(!!joining));
    swapBtn.hidden = n !== 2;
    swapBtn.disabled = !!r[1] && r[0].pad === r[1].pad && !r[0].missing && !r[1].missing;
    cards.forEach((c, i) => {
      c.box.hidden = i >= n;
      if (i < n) renderCard(c, r[i], pads, r);
    });
    if (f) { for (const c of cards) { const b = c.btns.get(f); if (b && b.focus) b.focus(); } }
  }

  // ---- Choosing ----
  function setDevice(i, val) {
    if (val === 'missing' || val === 'none') { render(); return; }
    const r = assign();
    if (val === 'kb' && r.filter((x, k) => k !== i && x.device === 1).length >= 2) { render(); return; }   // two share the keyboard at most
    fix(); auto = false;
    const was = chosen[i];
    const g = val === 'kb' ? null : sortedPads().find((x) => String(x.index) === val);
    const now = g ? { id: g.id, index: g.index } : null;
    // Somebody else playing had that pad: they take the one this person gave up.
    const j = now ? chosen.findIndex((x, k) => k < n && k !== i && x && x.index === now.index) : -1;
    if (j >= 0) chosen[j] = was;
    chosen[i] = now;
    saveDev(); render(); notify();
  }
  // "Press a button on each gamepad": the first button that goes down on a pad not
  // yet taken goes to the first person, the next pad to the next person.
  function startJoin() {
    fix(); auto = false;
    joining = { next: 0, before: chosen.slice(), base: null };
    chosen.fill(null);   // also people not playing now: their old pad is free to join
    joinNote.textContent = `${names[0]}: press a button on your gamepad (Esc stops).`;
    waiting = null; setup = null;
    render(); poll();
  }
  function stopJoin() {
    const j = joining;
    joining = null;
    if (!j.next) { chosen.splice(0, PEOPLE_MAX, ...j.before); joinNote.textContent = 'No gamepad was pressed. Nothing changed.'; }
    else joinNote.textContent = j.next < n ? `Done. ${names.slice(j.next, n).join(', ')} ${n - j.next > 1 ? 'have' : 'has'} no gamepad.` : 'Everyone has a gamepad.';
    saveDev(); render(); notify();
  }
  function joinPress(pads) {
    const now = new Map(pads.map((g) => [g.index, g.buttons.map(pressed)]));
    if (!joining.base) joining.base = now;
    for (const g of pads) {
      const was = joining.base.get(g.index), cur = now.get(g.index);
      if (!was) { joining.base.set(g.index, cur); continue; }
      const down = cur.some((v, k) => v && !was[k]);
      cur.forEach((v, k) => { if (!v) was[k] = false; });
      if (!down || chosen.some((c) => c && c.index === g.index)) continue;
      const who = joining.next++;
      chosen[who] = { id: g.id, index: g.index };
      joining.base = now;
      joinNote.textContent = who + 1 < n ? `${names[who]}: ${padLabel(g)}. ${names[who + 1]}: press a button on your gamepad (Esc stops).`
        : `${names[who]}: ${padLabel(g)}.`;
      if (joining.next >= n) { stopJoin(); joinNote.textContent = `${names[who]}: ${padLabel(g)}. Everyone has a gamepad.`; } else { saveDev(); render(); notify(); }
      return;
    }
  }

  // ---- Changing buttons ----
  function changed(i) {
    keys2 = resolveKeys2(keys2, keys);   // player 1's keys win
    saveKeys(keys); saveKeys2(keys2);
    if (i != null) {
      padSaved[i] = true;
      savePad(i, padB[i]);
      const g = padsFor(i, assign())[0];
      if (g) { saveModel(g.id, padB[i]); models = loadModels(); }
    }
    render(); notify();
  }
  function start(w) {
    waiting = w;
    padBase = null;
    for (let i = 0; i < PEOPLE_MAX; i++) setNote(i, '');
    if (!w) setup = null;
    else if (w.kind === 'key') setNote(w.person, 'Press the new key (Esc cancels).');
    else if (setup) setNote(w.person, setupPrompt(w.button));
    else setNote(w.person, (padsFor(w.person, assign()).length ? 'Press the new gamepad button' : 'Press a button on the gamepad…')
      + ' (Delete: no button, Esc cancels).');
    render();
    poll();
  }

  // "Set up gamepad": the game buttons one after the other, then Up, which
  // shows whether the game can read the d-pad (as the left stick, buttons or
  // the right stick) and, if it is buttons, goes on with Down, Left, Right.
  let setupSeq = ['A', 'B', 'C', 'Start', 'Up'];   // the game buttons (Y when shown), then Up
  const DIRS = ['Up', 'Down', 'Left', 'Right'];
  const setupPrompt = (b) => {
    if (DIRS.includes(b) && b !== 'Up') return `Set-up: press ${b} on the d-pad (Esc stops).`;
    if (b === 'Up') return 'Set-up: press Up on the d-pad. If nothing happens, this browser cannot read your'
      + ' d-pad: use the left stick or the arrow keys (Esc stops).';
    return `Set-up: press ${b} on your gamepad (${setupSeq.indexOf(b) + 1} of ${setupSeq.length - 1}, Esc stops).`;
  };
  function nextSetup(person) {
    if (!setup) return;
    if (!setup.length) { setup = null; setNote(person, 'Gamepad set up.'); return; }
    start({ person, kind: 'pad', button: setup.shift() });
  }

  addEventListener('keydown', (e) => {
    if (joining && e.code === 'Escape') { e.preventDefault(); e.stopPropagation(); stopJoin(); return; }
    const clear = e.code === 'Delete' || e.code === 'Backspace';
    if (!waiting || (waiting.kind !== 'key' && e.code !== 'Escape' && !clear)) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.code === 'Escape') { start(null); return; }
    const { person: p, button: b } = waiting;
    if (waiting.kind === 'pad') {        // Delete / Backspace: this one has no gamepad button
      padB[p][b] = 'none';
      setNote(p, `${b} has no gamepad button now; its key still works.`);
      waiting = null;
      changed(p);
      nextSetup(p);
      return;
    }
    const s = waiting.set;
    if (RESERVED[e.code]) { setNote(p, `${keyName(e.code)} ${RESERVED[e.code]} in the game. Choose another key.`); return; }
    if (!SCANCODE[e.code]) { setNote(p, `${e.code || 'That key'} cannot be used. Choose another key.`); return; }
    // A key belongs to one button, across both key sets and the hotkeys: the
    // button that had it gets this button's old key.
    const mk = keyObj(s);
    let other = null;
    for (const x of ALL) if (!(s === 0 && x === b) && keys[x] === e.code) other = { s: 0, x };
    for (const x of BUTTONS2) if (!(s === 1 && x === b) && keys2[x] === e.code) other = { s: 1, x };
    const ok = other && keyObj(other.s);
    if (other) ok[other.x] = mk[b];
    mk[b] = e.code;
    waiting = null;
    const job = (set, x) => (n > 1 ? `${x} of keys set ${set + 1}` : x);
    // Nobody has asked for a second set: its keys move without a word.
    setNote(p, other && (other.s === 0 || n > 1) ? `${keyName(e.code)} moved from ${job(other.s, other.x)} to ${job(s, b)}; `
      + `${job(other.s, other.x)} is now ${keyName(ok[other.x])}.` : '');
    changed();
  }, true);

  // A gamepad press while rebinding: the first button (or right stick / trigger
  // direction) that goes down after rebinding started, on that person's gamepad.
  const padPress = (pads) => {
    const held = (g) => ({
      buttons: g.buttons.map(pressed),
      axes: [...g.axes].map((v) => (v > 0.7 ? 1 : v < -0.7 ? -1 : Math.abs(v) < 0.3 ? 0 : null)),
    });
    const now = new Map(pads.map((g) => [g.index, held(g)]));
    if (!padBase) { padBase = now; return null; }
    for (const g of pads) {
      const was = padBase.get(g.index);
      const cur = now.get(g.index);
      if (!was) { padBase.set(g.index, cur); continue; }
      for (let i = 0; i < cur.buttons.length; i++) {
        if (cur.buttons[i] && !was.buttons[i]) { padBase = now; return { button: i }; }
        if (!cur.buttons[i]) was.buttons[i] = false;
      }
      for (let i = 0; i < cur.axes.length; i++) {
        if (cur.axes[i] && was.axes[i] === 0) { padBase = now; return { axis: i, dir: cur.axes[i] }; }
        if (cur.axes[i] === 0) was.axes[i] = 0;
      }
    }
    return null;
  };
  const takePad = (press) => {
    const { person: p, button: b } = waiting;
    const pad = padB[p];
    let bind = null;
    if (setup && b === 'Up' && press.axis != null) {
      // A d-pad that is the left stick moves like it already.
      if (press.axis <= 1) {
        waiting = null; setup = null; render();
        setNote(p, press.axis === 1 && press.dir < 0
          ? 'Gamepad set up. The d-pad moves your skater like a left stick.'
          : 'Gamepad set up. Its d-pad seems turned on its side: check Up, Down, Left and Right in a game.');
        return;
      }
      if (press.axis > 3) {
        waiting = null; setup = null; render();
        setNote(p, `Gamepad set up, but the game cannot read this d-pad in the browser (it is axis ${press.axis + 1}).`
          + ' Use the left stick or the arrow keys to move.');
        return;
      }
      setup = ['Down', 'Left', 'Right'];
    }
    if (setup && b === 'Up' && press.button != null) setup = ['Down', 'Left', 'Right'];
    if (press.button != null) bind = FROM_BROWSER[press.button] || null;
    else if (press.axis <= 1) { setNote(p, 'The left stick always moves your skater. Press a button instead.'); return; }
    else if (press.axis <= 3) bind = `axis:${press.axis}:${press.dir > 0 ? '+' : '-'}`;
    if (!bind || !PAD_NAMES[bind]) { setNote(p, 'The game cannot read that button. Choose another one.'); return; }
    if (PAD_RESERVED[bind]) { setNote(p, `${nameOf(p, bind)} ${PAD_RESERVED[bind]} in the game. Choose another button.`); return; }
    // A gamepad button belongs to one game button too: swap, like the keys.
    const other = padNames(p).find((x) => x !== b && pad[x] === bind);
    if (other) pad[other] = pad[b];
    pad[b] = bind;
    waiting = null;
    setNote(p, other ? `${nameOf(p, bind)} moved from ${other} to ${b}; ${other} is now `
      + (pad[other] === 'none' ? 'without a gamepad button.' : `${nameOf(p, pad[other])}.`) : '');
    changed(p);
    nextSetup(p);
  };

  // Whether a gamepad is connected: in the section and on its title.
  let padIds = '';
  const showPads = () => {
    const pads = connectedPads();
    const r = assign();
    const raws = cards.map((c, i) => i < n && !!padsFor(i, r)[0] && !hasLayout(padsFor(i, r)[0]));
    const ids = pads.map((g) => g.index + g.id).join('|') + `|${n}|${raws.join()}`;
    if (ids === padIds && badge.textContent) return pads;
    padIds = ids;
    const rawChanged = raws.some((v, i) => v !== rawPad[i]);
    raws.forEach((v, i) => { rawPad[i] = v; });
    if (rawChanged) render();
    const raw = rawPad.some(Boolean);
    if (pads.length) localStorage.setItem(PAD_SEEN, '1');
    const seen = localStorage.getItem(PAD_SEEN);
    badge.classList.toggle('on', pads.length > 0);
    badge.textContent = pads.length ? 'Gamepad connected' : seen ? 'Gamepad: press a button' : 'No gamepad';
    padStatus.classList.toggle('on', pads.length > 0);
    padStatus.textContent = pads.length
      ? `Gamepad connected: ${pads.map(padLabel).join(', ')}.`
        + (pads.length > 1 && n === 1 ? ' The game uses the first one.' : '')
        + (raw ? ' Your browser does not know a gamepad\'s layout, so its buttons are shown by number'
          + ' and A, B and C may start on the wrong ones. Press “Set up gamepad” and then A, B, C, Start'
          + ' and Up on it.'
          : ' The buttons start in Xbox / PlayStation places. If a gamepad has Sega-style A, B and C buttons,'
          + ' choose it under “Three-button layout”, or press “Set up gamepad” and then A, B, C, Start and Up on it.')
      : (seen ? 'Press any button on your gamepad to connect it.' : 'No gamepad yet. If one is plugged in, press any of its buttons.')
        + ' Browsers keep a gamepad hidden from a page until one of its buttons is pressed, so it cannot show here before that.';
    if (!pads.length && waiting && waiting.kind === 'pad') setNote(waiting.person, 'Press a button on the gamepad…');
    return pads;
  };

  // While the section is open (or a gamepad button is being changed, or people are
  // joining): keep the gamepad status current, light what each pad holds, and take
  // the new button when rebinding. One frame at a time, and only while shown.
  let polling = false;
  function poll() {
    if (polling) return;
    polling = true;
    requestAnimationFrame(function tick() {
      const pads = showPads();
      showRaw(pads);
      const r = assign();
      if (joining) joinPress(sortedPads());
      if (waiting && waiting.kind === 'pad') {
        const press = padPress(padsFor(waiting.person, r));
        if (press) takePad(press);
      }
      for (let i = 0; i < n; i++) {
        const c = cards[i], gs = padsFor(i, r);
        const held = shownButtons(i).map(([b]) => b).filter((b) => gs.some((g) => padHeld(g, padB[i][b]) || (STICK[b] && STICK[b](g))));
        // (the left stick always moves too, like in the game)
        for (const [b, tr] of c.rows) tr.classList.toggle('held', gs.some((g) => padHeld(g, padB[i][b]) || (STICK[b] && STICK[b](g))));
        const text = held.length ? `Pressing: ${held.join(', ')}` : 'Press a button to test this gamepad.';
        if (c.live.textContent !== text) c.live.textContent = text;
      }
      if (root.open || joining || (waiting && waiting.kind === 'pad')) requestAnimationFrame(tick);
      else polling = false;
    });
  }
  root.addEventListener('toggle', () => { if (root.open) poll(); });
  addEventListener('gamepadconnected', () => { showPads(); render(); notify(); poll(); });
  addEventListener('gamepaddisconnected', () => { showPads(); render(); notify(); });

  let wanted = false;   // the panel has more than the controls (several people, or the page says so)
  function setPeople(list, { rich: page = false } = {}) {
    const next = Math.min(PEOPLE_MAX, Math.max(1, list.length));
    const info = [0, 1, 2, 3].map((i) => (list[i] != null && typeof list[i] === 'object' ? list[i] : { name: list[i] }));
    names = info.map((p, i) => (p.name != null && String(p.name)) || `Player ${i + 1}`);
    infos = info;
    if (next !== n) {
      n = next;
      if (joining) { if (!joining.next) chosen.splice(0, PEOPLE_MAX, ...joining.before); joining = null; joinNote.textContent = ''; }
      waiting = null; setup = null; padIds = '';
      cards.forEach((c) => { c.custom.open = n === 1; });   // one person: the table is the card
    }
    rich = page || n > 1;
    if (rich && !wanted) root.open = true;   // opens when it starts to have more in it, not on every change
    wanted = rich;
    render(); showPads();
  }
  setPeople(first);
  if (root.open) poll();
  return {
    setPeople,
    // The cartridge to be played gives the 6-button Y a job (rom_profile.js sixButtonY).
    setY(on) {
      if (!!on === yOn) return;
      yOn = !!on;
      yHelp.hidden = !yOn;
      render();
    },
    launch() {
      const r = assign(), pads = sortedPads();
      adopt(r);
      return {
        devices: r.map((x) => x.device),
        pads: r.map((x) => (x.pad ? String(pads.findIndex((g) => g.index === x.pad.index)) : '-')).join(','),
        fellBack: r.map((x) => !!x.missing),
        missing: r.map((x) => x.device === 0),
        people: r.map((x, i) => ({ device: x.device, keys: x.set >= 0 ? keyObj(x.set) : null, pad: padB[i] })),
      };
    },
  };
}
