// keys.js -- the keyboard keys of your controller (the game's player 1 pad),
// kept in this browser (localStorage) and written into the game's own
// settings.ini ([input.p1] key.<Button> = <SDL scancode>, runner/app_config.c)
// right before each launch, so the game reads them like the desktop
// launcher's bindings. The gamepad buttons work the same way ([input.p1]
// pad.<Button> = button:N / axis:N:+-, SDL_GameController numbering). The
// camera and zoom hotkeys go into nhl94-control.ini [control] camera_key /
// camera_pad / zoom_key / zoom_pad (game/nhl94_view.c).
//
// Keys are stored as KeyboardEvent.code (the physical key, any layout); SDL's
// browser backend reports the same physical key as its scancode.

// What the cartridge does with A, B and C (NHL '94, Genesis): offence / defence.
export const BUTTONS = [
  ['Up', 'Up'], ['Down', 'Down'], ['Left', 'Left'], ['Right', 'Right'],
  ['A', 'A (flip pass / hook)'], ['B', 'B (pass / poke check)'], ['C', 'C (shoot / body check)'], ['Start', 'Start'],
];
// The view hotkeys: not controller buttons, never sent to the other players.
export const HOTKEYS = [
  ['Camera', 'Camera follows you or the puck'], ['Zoom', 'Zoom: 1x, 1.25x, 1.5x, 2x'],
];
const ALL = [...BUTTONS, ...HOTKEYS].map(([b]) => b);
// The game's defaults (runner/input_map.c input_map_init_defaults, game/nhl94_view.c).
export const DEFAULT_KEYS = {
  Up: 'ArrowUp', Down: 'ArrowDown', Left: 'ArrowLeft', Right: 'ArrowRight',
  A: 'KeyZ', B: 'KeyX', C: 'KeyC', Start: 'Enter', Camera: 'KeyG', Zoom: 'KeyF',
};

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
  Comma: ',', Period: '.', Slash: '/', IntlBackslash: '<', PageUp: 'Page Up', PageDown: 'Page Down',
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
  const out = { ...DEFAULT_KEYS };
  for (const b of ALL) if (SCANCODE[saved[b]] && !RESERVED[saved[b]]) out[b] = saved[b];
  // One key, one job: a key saved twice (an older page let F or G be a
  // button) goes back to its default on the later row.
  const seen = new Set();
  for (const b of ALL) { if (seen.has(out[b])) out[b] = DEFAULT_KEYS[b]; seen.add(out[b]); }
  return out;
}
function saveKeys(keys) { localStorage.setItem(STORE, JSON.stringify(keys)); }
export const isDefault = (keys) => ALL.every((b) => keys[b] === DEFAULT_KEYS[b]);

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

// nhl94Boot.prepare(FS): put the keys and gamepad buttons into
// /persist/settings.ini [input.p1] and the camera / zoom hotkeys into
// /persist/nhl94-control.ini [control], leaving every other line (and the
// game's other settings) as it is.
export function writeKeysIni(FS, keys = loadKeys(), pad = loadPad()) {
  const path = '/persist/settings.ini';
  let lines = [];
  try { lines = FS.readFile(path, { encoding: 'utf8' }).split('\n'); } catch (e) { lines = []; }
  setIniKeys(lines, 'input.p1', [
    ...BUTTONS.map(([b]) => [`key.${b}`, String(SCANCODE[keys[b]])]),
    ...BUTTONS.map(([b]) => [`pad.${b}`, pad[b]]),
  ]);
  // The shoulders are the practice game's quicksave (LB) and quickload (RB):
  // a shoulder that is now a game button loses its state shortcut, and gets it
  // back once it is free again (a shortcut set elsewhere is left alone).
  const used = new Set(BUTTONS.map(([b]) => pad[b]));
  const states = [['save', SDL_LB], ['load', SDL_RB]];
  setIniKeys(lines, 'controller.states',
    states.map(([k, btn]) => [k, used.has(`button:${btn}`) ? 'none' : 'original']),
    (k, v) => { const btn = k === 'save' ? SDL_LB : SDL_RB; return used.has(`button:${btn}`) ? v === 'original' : v === 'none'; });
  FS.writeFile(path, lines.join('\n').replace(/\n*$/, '\n'));

  const cpath = '/persist/nhl94-control.ini';
  let clines = [];
  try { clines = FS.readFile(cpath, { encoding: 'utf8' }).split('\n'); } catch (e) { clines = []; }
  setIniKeys(clines, 'control', [
    ['camera_key', String(SCANCODE[keys.Camera])], ['camera_pad', pad.Camera],
    ['zoom_key', String(SCANCODE[keys.Zoom])], ['zoom_pad', pad.Zoom],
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
  A: 'button:1', B: 'button:0', C: 'button:2', Start: 'button:6',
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

const PAD_STORE = 'nhl94.pad';
export function loadPad() {
  let saved = {};
  try { saved = JSON.parse(localStorage.getItem(PAD_STORE) || '{}') || {}; } catch (e) { saved = {}; }
  const out = { ...DEFAULT_PAD };
  for (const b of ALL) if (PAD_NAMES[saved[b]] && !PAD_RESERVED[saved[b]]) out[b] = saved[b];
  const seen = new Set();
  for (const b of ALL) { if (out[b] !== 'none' && seen.has(out[b])) out[b] = 'none'; seen.add(out[b]); }
  return out;
}
function savePad(pad) { localStorage.setItem(PAD_STORE, JSON.stringify(pad)); }
const isDefaultPad = (pad) => ALL.every((b) => pad[b] === DEFAULT_PAD[b]);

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

// The controls section, the same on the lobby and the practice page: one table
// of the game's buttons with their keyboard key and gamepad button (click one,
// then press the new key or gamepad button), whether a gamepad is connected,
// then the keys the game uses itself. `root` is the page's empty
// <details class="card">: it gets its title and the content.
// onChange(keys, pad) runs after every change.
export function initControls(root, onChange = () => {}) {
  let keys = loadKeys();
  let pad = loadPad();
  let waiting = null;          // { kind: 'key' | 'pad', button } being rebound
  let setup = null;            // the buttons still to press in "Set up gamepad"
  let rawPad = false;          // the game's gamepad has no standard layout
  const nameOf = (bind) => (rawPad ? rawPadName(bind) : padName(bind));
  let padBase = null;          // the gamepad buttons / axes held when that started
  const table = el('table', 'controls');
  const head = el('tr');
  for (const h of ['Button', 'Keyboard', 'Gamepad']) head.append(el('th', null, h));
  table.createTHead().append(head);
  const body = table.createTBody();
  // The view hotkeys (changeable), then the keys the game uses itself, in the same columns.
  const gbody = table.createTBody();
  gbody.className = 'game-keys';
  const ghead = el('tr');
  const gth = el('th', null, 'In the game (only on your screen)');
  gth.colSpan = 3;
  ghead.append(gth);
  const fixed = GAME_KEYS.map(([key, what, padBtn]) => {
    const tr = el('tr');
    const k = el('td'); k.append(el('kbd', null, key));
    tr.append(el('td', null, what), k, el('td', 'pad', padBtn || '–'));
    return tr;
  });
  const note = el('p', 'controls-note');
  note.setAttribute('role', 'status');
  const resetKeys = el('button', 'link', 'Reset keys');
  const resetPad = el('button', 'link', 'Reset gamepad');
  resetKeys.type = resetPad.type = 'button';
  const resets = el('span', 'controls-resets');
  resets.append(resetKeys, resetPad);
  const foot = el('div', 'controls-foot');
  foot.append(el('p', 'hint', 'Click a key or gamepad button to change it, then press the new one (for the gamepad, '
    + 'Delete leaves it without a button). The keyboard and the gamepad work at the same time, so anything your '
    + 'gamepad has no button for stays on its key. The left stick always moves too. Your controls stay in this '
    + 'browser and apply from the next game you start.'), resets);

  // Whether a gamepad is connected: in the section and on its title.
  const padStatus = el('p', 'pad-status');
  padStatus.setAttribute('aria-live', 'polite');
  // Three-button layout: pad type and order in one list.
  const layoutRow = el('label', 'pad-layout');
  const layoutSel = el('select');
  layoutSel.add(new Option('Your own buttons (set below)', ''));
  for (const type of PAD_TYPES) {
    const g = document.createElement('optgroup');
    g.label = type.name;
    for (const order of [type.usual, ...ORDERS.filter((o) => o !== type.usual)]) g.append(new Option(layoutName(type, order), `${type.id}:${order}`));
    layoutSel.append(g);
  }
  layoutRow.append(el('span', null, 'Three-button layout'), layoutSel);
  const currentLayout = () => {
    for (const type of PAD_TYPES) {
      for (const order of ORDERS) {
        const want = layoutBinds(type, order);
        if (['A', 'B', 'C'].every((b) => pad[b] === want[b])) return `${type.id}:${order}`;
      }
    }
    return '';
  };
  layoutSel.addEventListener('change', () => {
    if (!layoutSel.value) return;
    const [id, order] = layoutSel.value.split(':');
    const type = PAD_TYPES.find((t) => t.id === id);
    const want = layoutBinds(type, order);
    // A pad button belongs to one game button: any other row using one of these loses it.
    const used = new Set(Object.values(want));
    for (const b of ALL) if (!(b in want) && used.has(pad[b])) pad[b] = 'none';
    Object.assign(pad, want);
    waiting = null; setup = null;
    note.textContent = `${type.name}: ${layoutName(type, order)}. It applies from the next game you start.`;
    changed();
  });
  const setupBtn = el('button', 'link pad-setup', 'Set up gamepad');
  setupBtn.type = 'button';
  setupBtn.title = 'Press A, B, C, Start and Up on your gamepad, one after the other';
  setupBtn.hidden = true;
  // What the browser reports from the gamepad right now, raw: for telling a
  // gamepad the browser cannot read apart from a game that ignores it.
  const padRaw = el('pre', 'hint pad-raw');
  padRaw.hidden = true;
  const updates = new Map();   // gamepad index -> [last timestamp, times it changed]
  const showRaw = (pads) => {
    const lines = pads.map((g) => {
      const u = updates.get(g.index) || [g.timestamp, 0];
      if (g.timestamp !== u[0]) { u[0] = g.timestamp; u[1]++; }
      updates.set(g.index, u);
      const held = [];
      g.buttons.forEach((b, i) => { if (pressed(b) || (b && b.value > 0.05)) held.push(b.value > 0 && b.value < 1 ? `${i + 1} (${b.value.toFixed(2)})` : String(i + 1)); });
      return `Gamepad ${g.index + 1}: ${g.id}\n  layout: ${g.mapping || 'none'}, ${g.buttons.length} buttons, ${g.axes.length} axes, `
        + `updates: ${u[1]}\n  buttons held: ${held.join(', ') || 'none'}\n  axes: ${[...g.axes].map((v) => v.toFixed(2)).join('  ')}`;
    });
    const text = lines.length ? 'What the browser reads from the gamepad (press buttons to test):\n' + lines.join('\n') : '';
    if (padRaw.textContent !== text) padRaw.textContent = text;
    padRaw.hidden = !text;
  };
  const badge = el('span', 'pill pad-badge');
  const summary = el('summary', null, 'Controls (keyboard and gamepad) ');
  summary.append(badge);
  const content = el('div', 'controls-body');
  content.append(padStatus, padRaw, layoutRow, setupBtn, table, note, foot);
  root.replaceChildren(summary, content);

  let padIds = '';
  const showPads = () => {
    const pads = connectedPads();
    const ids = pads.map((g) => g.index + g.id).join('|');
    if (ids === padIds && badge.textContent) return pads;
    padIds = ids;
    const raw = pads.length > 0 && !hasLayout(pads[0]);
    if (raw !== rawPad) { rawPad = raw; render(); }
    setupBtn.hidden = !pads.length;
    if (pads.length) localStorage.setItem(PAD_SEEN, '1');
    const seen = localStorage.getItem(PAD_SEEN);
    badge.classList.toggle('on', pads.length > 0);
    badge.textContent = pads.length ? 'Gamepad connected' : seen ? 'Gamepad: press a button' : 'No gamepad';
    padStatus.classList.toggle('on', pads.length > 0);
    padStatus.textContent = pads.length
      ? `Gamepad connected: ${pads.map(padLabel).join(', ')}.`
        + (pads.length > 1 ? ' The game uses the first one.' : '')
        + (raw ? ' Your browser does not know this gamepad\'s layout, so its buttons are shown by number'
          + ' and A, B and C may start on the wrong ones. Press “Set up gamepad” and then A, B, C, Start'
          + ' and Up on it.'
          : ' The buttons start in Xbox / PlayStation places. If your gamepad has Sega-style A, B and C buttons,'
          + ' choose it under “Three-button layout”, or press “Set up gamepad” and then A, B, C, Start and Up on it.')
      : (seen ? 'Press any button on your gamepad to connect it.' : 'No gamepad yet. If one is plugged in, press any of its buttons.')
        + ' Browsers keep a gamepad hidden from a page until one of its buttons is pressed, so it cannot show here before that.';
    if (!pads.length && waiting && waiting.kind === 'pad') note.textContent = 'Press a button on the gamepad…';
    return pads;
  };

  const rows = new Map();      // button -> its <tr>
  const render = () => {
    rows.clear();
    const row = ([b, label]) => {
      const kw = waiting && waiting.kind === 'key' && waiting.button === b;
      const pw = waiting && waiting.kind === 'pad' && waiting.button === b;
      const kbtn = el('button', 'key-btn', kw ? 'Press a key…' : keyName(keys[b]));
      kbtn.type = 'button';
      kbtn.dataset.button = b;
      kbtn.title = `Change the key for ${label}`;
      kbtn.classList.toggle('waiting', kw);
      kbtn.onclick = () => start(kw ? null : { kind: 'key', button: b });
      const pbtn = el('button', 'key-btn pad-btn', pw ? 'Press a button…' : nameOf(pad[b]));
      pbtn.type = 'button';
      pbtn.dataset.padButton = b;
      pbtn.title = `Change the gamepad button for ${label}`;
      pbtn.classList.toggle('waiting', pw);
      pbtn.onclick = () => start(pw ? null : { kind: 'pad', button: b });
      const tr = el('tr');
      const k = el('td'); k.append(kbtn);
      const p = el('td'); p.append(pbtn);
      tr.append(el('td', null, label), k, p);
      rows.set(b, tr);
      return tr;
    };
    body.replaceChildren(...BUTTONS.map(row));
    gbody.replaceChildren(ghead, ...HOTKEYS.map(row), ...fixed);
    layoutSel.value = currentLayout();
    resetKeys.hidden = isDefault(keys);
    resetPad.hidden = isDefaultPad(pad);
    resets.hidden = resetKeys.hidden && resetPad.hidden;
  };
  const changed = () => { saveKeys(keys); savePad(pad); render(); onChange(keys, pad); };

  function start(w) {
    waiting = w;
    padBase = null;
    if (!w) { setup = null; note.textContent = ''; }
    else if (w.kind === 'key') note.textContent = 'Press the new key (Esc cancels).';
    else if (setup) note.textContent = setupPrompt(w.button);
    else note.textContent = (connectedPads().length ? 'Press the new gamepad button' : 'Press a button on the gamepad…')
      + ' (Delete: no button, Esc cancels).';
    render();
    poll();
  }

  // "Set up gamepad": the game buttons one after the other, then Up, which
  // shows whether the game can read the d-pad (as the left stick, buttons or
  // the right stick) and, if it is buttons, goes on with Down, Left, Right.
  const SETUP = ['A', 'B', 'C', 'Start', 'Up'];
  const DIRS = ['Up', 'Down', 'Left', 'Right'];
  const setupPrompt = (b) => {
    if (DIRS.includes(b) && b !== 'Up') return `Set-up: press ${b} on the d-pad (Esc stops).`;
    if (b === 'Up') return 'Set-up: press Up on the d-pad. If nothing happens, this browser cannot read your'
      + ' d-pad: use the left stick or the arrow keys (Esc stops).';
    return `Set-up: press ${b} on your gamepad (${SETUP.indexOf(b) + 1} of 4, Esc stops).`;
  };
  setupBtn.onclick = () => { setup = SETUP.slice(1); start({ kind: 'pad', button: SETUP[0] }); };
  function nextSetup() {
    if (!setup) return;
    if (!setup.length) { setup = null; note.textContent = 'Gamepad set up.'; return; }
    start({ kind: 'pad', button: setup.shift() });
  }

  addEventListener('keydown', (e) => {
    const clear = e.code === 'Delete' || e.code === 'Backspace';
    if (!waiting || (waiting.kind !== 'key' && e.code !== 'Escape' && !clear)) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.code === 'Escape') { start(null); return; }
    if (waiting.kind === 'pad') {        // Delete / Backspace: this one has no gamepad button
      pad[waiting.button] = 'none';
      note.textContent = `${waiting.button} has no gamepad button now; its key still works.`;
      waiting = null;
      changed();
      nextSetup();
      return;
    }
    const b = waiting.button;
    if (RESERVED[e.code]) { note.textContent = `${keyName(e.code)} ${RESERVED[e.code]} in the game. Choose another key.`; return; }
    if (!SCANCODE[e.code]) { note.textContent = `${e.code || 'That key'} cannot be used. Choose another key.`; return; }
    // A key belongs to one button: the button that had it gets this button's old key.
    const other = ALL.find((x) => x !== b && keys[x] === e.code);
    if (other) keys[other] = keys[b];
    keys[b] = e.code;
    waiting = null;
    note.textContent = other ? `${keyName(e.code)} moved from ${other} to ${b}; ${other} is now ${keyName(keys[other])}.` : '';
    changed();
  }, true);

  // A gamepad press while rebinding: the first button (or right stick / trigger
  // direction) that goes down after rebinding started, on any gamepad.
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
    const b = waiting.button;
    let bind = null;
    if (setup && b === 'Up' && press.axis != null) {
      // A d-pad that is the left stick moves like it already.
      if (press.axis <= 1) {
        waiting = null; setup = null; render();
        note.textContent = press.axis === 1 && press.dir < 0
          ? 'Gamepad set up. The d-pad moves your skater like a left stick.'
          : 'Gamepad set up. Its d-pad seems turned on its side: check Up, Down, Left and Right in a game.';
        return;
      }
      if (press.axis > 3) {
        waiting = null; setup = null; render();
        note.textContent = `Gamepad set up, but the game cannot read this d-pad in the browser (it is axis ${press.axis + 1}).`
          + ' Use the left stick or the arrow keys to move.';
        return;
      }
      setup = ['Down', 'Left', 'Right'];
    }
    if (setup && b === 'Up' && press.button != null) setup = ['Down', 'Left', 'Right'];
    if (press.button != null) bind = FROM_BROWSER[press.button] || null;
    else if (press.axis <= 1) { note.textContent = 'The left stick always moves your skater. Press a button instead.'; return; }
    else if (press.axis <= 3) bind = `axis:${press.axis}:${press.dir > 0 ? '+' : '-'}`;
    if (!bind || !PAD_NAMES[bind]) { note.textContent = 'The game cannot read that button. Choose another one.'; return; }
    if (PAD_RESERVED[bind]) { note.textContent = `${nameOf(bind)} ${PAD_RESERVED[bind]} in the game. Choose another button.`; return; }
    // A gamepad button belongs to one game button too: swap, like the keys.
    const other = ALL.find((x) => x !== b && pad[x] === bind);
    if (other) pad[other] = pad[b];
    pad[b] = bind;
    waiting = null;
    note.textContent = other ? `${nameOf(bind)} moved from ${other} to ${b}; ${other} is now `
      + (pad[other] === 'none' ? 'without a gamepad button.' : `${nameOf(pad[other])}.`) : '';
    changed();
    nextSetup();
  };

  // While the section is open (or a gamepad button is being changed): keep the
  // gamepad status current, light the rows whose buttons are held, and take
  // the new button when rebinding.
  let polling = false;
  function poll() {
    if (polling) return;
    polling = true;
    requestAnimationFrame(function tick() {
      const pads = showPads();
      showRaw(pads);
      if (waiting && waiting.kind === 'pad') {
        const press = padPress(pads);
        if (press) takePad(press);
      }
      // (the left stick always moves too, like in the game)
      const stick = { Up: (g) => g.axes[1] < -0.5, Down: (g) => g.axes[1] > 0.5, Left: (g) => g.axes[0] < -0.5, Right: (g) => g.axes[0] > 0.5 };
      for (const [b, tr] of rows) {
        tr.classList.toggle('held', pads.some((g) => padHeld(g, pad[b]) || (stick[b] && stick[b](g))));
      }
      if (root.open || (waiting && waiting.kind === 'pad')) requestAnimationFrame(tick);
      else polling = false;
    });
  }
  root.addEventListener('toggle', () => { if (root.open) poll(); });
  addEventListener('gamepadconnected', () => { showPads(); poll(); });
  addEventListener('gamepaddisconnected', () => showPads());

  resetKeys.onclick = () => { keys = { ...DEFAULT_KEYS }; waiting = null; note.textContent = ''; changed(); };
  resetPad.onclick = () => { pad = { ...DEFAULT_PAD }; waiting = null; note.textContent = ''; changed(); };
  render();
  showPads();
  if (root.open) poll();
  return { get keys() { return keys; }, get pad() { return pad; } };
}
