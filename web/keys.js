// keys.js -- the keyboard keys of your controller (the game's player 1 pad),
// kept in this browser (localStorage) and written into the game's own
// settings.ini ([input.p1] key.<Button> = <SDL scancode>, runner/app_config.c)
// right before each launch, so the game reads them like the desktop
// launcher's bindings. Gamepads keep their own mapping.
//
// Keys are stored as KeyboardEvent.code (the physical key, any layout); SDL's
// browser backend reports the same physical key as its scancode.

export const BUTTONS = [
  ['Up', 'Up'], ['Down', 'Down'], ['Left', 'Left'], ['Right', 'Right'],
  ['A', 'A (pass / check)'], ['B', 'B (shoot / hook)'], ['C', 'C'], ['Start', 'Start'],
];
// The game's defaults (runner/input_map.c input_map_init_defaults).
export const DEFAULT_KEYS = {
  Up: 'ArrowUp', Down: 'ArrowDown', Left: 'ArrowLeft', Right: 'ArrowRight',
  A: 'KeyZ', B: 'KeyX', C: 'KeyC', Start: 'Enter',
};

// Keys the game uses for itself: never a controller button.
const RESERVED = {
  Escape: 'leaves the game', Tab: 'is the turbo key', KeyF: 'changes the zoom', KeyG: 'switches the camera',
};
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
  for (const [b] of BUTTONS) if (SCANCODE[saved[b]] && !RESERVED[saved[b]]) out[b] = saved[b];
  return out;
}
function saveKeys(keys) { localStorage.setItem(STORE, JSON.stringify(keys)); }
export const isDefault = (keys) => BUTTONS.every(([b]) => keys[b] === DEFAULT_KEYS[b]);

// nhl94Boot.prepare(FS): put the keys into /persist/settings.ini [input.p1],
// leaving every other line (and the game's other settings) as it is.
export function writeKeysIni(FS, keys = loadKeys()) {
  const path = '/persist/settings.ini';
  let lines = [];
  try { lines = FS.readFile(path, { encoding: 'utf8' }).split('\n'); } catch (e) { lines = []; }
  let start = lines.findIndex((l) => l.trim().toLowerCase() === '[input.p1]');
  if (start < 0) {
    if (lines.length && lines[lines.length - 1] !== '') lines.push('');
    lines.push('[input.p1]');
    start = lines.length - 1;
  }
  let end = start + 1;
  while (end < lines.length && !/^\s*\[/.test(lines[end])) end++;
  const want = new Map(BUTTONS.map(([b]) => [`key.${b}`, String(SCANCODE[keys[b]])]));
  for (let i = start + 1; i < end; i++) {
    const m = /^\s*(key\.[A-Za-z]+)\s*=/.exec(lines[i]);
    if (m && want.has(m[1])) { lines[i] = `${m[1]} = ${want.get(m[1])}`; want.delete(m[1]); }
  }
  lines.splice(start + 1, 0, ...[...want].map(([k, v]) => `${k} = ${v}`));
  FS.writeFile(path, lines.join('\n').replace(/\n*$/, '\n'));
}

function escapeHtml(s) { return String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c])); }

// The gamepad's button for each game button (the game's own pad mapping).
const PAD = {
  Up: 'D-pad or left stick', Down: 'D-pad or left stick', Left: 'D-pad or left stick', Right: 'D-pad or left stick',
  A: 'B / Circle', B: 'A / Cross', C: 'X / Square', Start: 'Start',
};
// Keys the game itself uses (not changeable), with their gamepad buttons.
const GAME_KEYS = [
  ['F', 'Zoom: 1x, 1.25x, 1.5x, 2x', 'Right stick click'],
  ['G', 'Camera follows you or the puck', 'Left stick click'],
  ['F3', 'Performance display on / off', ''],
];

const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
};

// The controls section, the same on the lobby and the practice page: one table
// of the game's buttons with their keyboard key (click it, then press the new
// key) and gamepad button, then the keys the game uses itself. `root` is the
// page's empty <details class="card">: it gets its title and the content.
// onChange(keys) runs after every change.
export function initControls(root, onChange = () => {}) {
  let keys = loadKeys();
  let waiting = null;          // the button being rebound
  const table = el('table', 'controls');
  const head = el('tr');
  for (const h of ['Button', 'Keyboard', 'Gamepad']) head.append(el('th', null, h));
  table.createTHead().append(head);
  const body = table.createTBody();
  // The keys the game uses itself, in the same columns.
  const gbody = table.createTBody();
  gbody.className = 'game-keys';
  const ghead = el('tr');
  const gth = el('th', null, 'In the game (fixed keys)');
  gth.colSpan = 3;
  ghead.append(gth);
  gbody.append(ghead);
  for (const [key, what, pad] of GAME_KEYS) {
    const tr = el('tr');
    const k = el('td'); k.append(el('kbd', null, key));
    tr.append(el('td', null, what), k, el('td', 'pad', pad || '–'));
    gbody.append(tr);
  }
  const note = el('p', 'controls-note');
  note.setAttribute('role', 'status');
  const reset = el('button', 'link', 'Reset keys to defaults');
  reset.type = 'button';
  const foot = el('div', 'controls-foot');
  foot.append(el('p', 'hint', 'Click a key to change it, then press the new key. Your keys stay in this browser '
    + 'and apply from the next game you start.'), reset);

  const padHint = el('p', 'hint', 'A gamepad works once you press one of its buttons: the browser only shows a '
    + 'gamepad to the page after that.');
  const content = el('div', 'controls-body');
  content.append(table, note, foot, padHint);
  root.replaceChildren(el('summary', null, 'Controls (keyboard and gamepad)'), content);

  const render = () => {
    body.replaceChildren(...BUTTONS.map(([b, label]) => {
      const btn = el('button', 'key-btn', waiting === b ? 'Press a key…' : keyName(keys[b]));
      btn.type = 'button';
      btn.dataset.button = b;
      btn.title = `Change the key for ${label}`;
      btn.classList.toggle('waiting', waiting === b);
      btn.onclick = () => { waiting = waiting === b ? null : b; note.textContent = waiting ? 'Press the new key (Esc cancels).' : ''; render(); };
      const tr = el('tr');
      const k = el('td'); k.append(btn);
      tr.append(el('td', null, label), k, el('td', 'pad', PAD[b]));
      return tr;
    }));
    reset.hidden = isDefault(keys);
  };
  const changed = () => { saveKeys(keys); render(); onChange(keys); };

  addEventListener('keydown', (e) => {
    if (!waiting) return;
    e.preventDefault();
    e.stopPropagation();
    const b = waiting;
    if (e.code === 'Escape') { waiting = null; note.textContent = ''; render(); return; }
    if (RESERVED[e.code]) { note.textContent = `${keyName(e.code)} ${RESERVED[e.code]} in the game. Choose another key.`; return; }
    if (!SCANCODE[e.code]) { note.textContent = `${e.code || 'That key'} cannot be used. Choose another key.`; return; }
    // A key belongs to one button: the button that had it gets this button's old key.
    const other = BUTTONS.map(([x]) => x).find((x) => x !== b && keys[x] === e.code);
    if (other) keys[other] = keys[b];
    keys[b] = e.code;
    waiting = null;
    note.textContent = other ? `${keyName(e.code)} moved from ${other} to ${b}; ${other} is now ${keyName(keys[other])}.` : '';
    changed();
  }, true);
  reset.onclick = () => { keys = { ...DEFAULT_KEYS }; waiting = null; note.textContent = ''; changed(); };
  render();
  return { get keys() { return keys; } };
}
