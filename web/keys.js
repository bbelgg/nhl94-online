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

// One line for the Controls help: "Move ↑ ↓ ← →, A = Z (pass / check), ...".
export function keysSummaryHtml(keys = loadKeys()) {
  const k = (b) => `<kbd>${escapeHtml(keyName(keys[b]))}</kbd>`;
  return `Move: ${k('Up')} ${k('Down')} ${k('Left')} ${k('Right')}. A = ${k('A')} (pass / check), `
    + `B = ${k('B')} (shoot / hook), C = ${k('C')}, Start = ${k('Start')}.`;
}
function escapeHtml(s) { return String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c])); }

// The editor: a row per button (click, then press the new key), and a reset.
// `root` gets the rows; onChange(keys) runs after every change.
export function initKeysEditor(root, onChange = () => {}) {
  let keys = loadKeys();
  let waiting = null;          // the button being rebound
  const note = document.createElement('p');
  note.className = 'hint';
  const grid = document.createElement('div');
  grid.className = 'keys-grid';
  const reset = document.createElement('button');
  reset.type = 'button';
  reset.textContent = 'Reset to defaults';
  root.replaceChildren(grid, note, reset);

  const render = () => {
    grid.replaceChildren(...BUTTONS.flatMap(([b, label]) => {
      const name = document.createElement('span');
      name.textContent = label;
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'key-btn';
      btn.dataset.button = b;
      btn.textContent = waiting === b ? 'Press a key…' : keyName(keys[b]);
      btn.classList.toggle('waiting', waiting === b);
      btn.onclick = () => { waiting = waiting === b ? null : b; note.textContent = waiting ? 'Press the new key (Esc cancels).' : ''; render(); };
      return [name, btn];
    }));
    reset.disabled = isDefault(keys);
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
