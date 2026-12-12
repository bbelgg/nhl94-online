// offline.js -- the offline.html page (kept out of the HTML for the Content-Security-Policy).
import { myPicks, storePick, validPick, pickName, initPicker, loadRosterPack } from './picker.js';
import { initPlayers, setIniKeys, noControllerLine } from './keys.js';
import { initRom, romBytes } from './rom.js';
import { F } from './rom_profile.js';
import { initMotion, launchGame } from './game.js';
import { initHeader, loadJson } from './site.js';
import { PRESET, seatName, timingEnv, ROSTERS, ROSTER_PACK_PATH } from './launch_env.js';
import { HAND_KEY, PEOPLE_MAX, normalizeSettings, practicePlan, parseHandover, fixSides, fixSeats } from './practice_plan.js';
initHeader('practice');
const $ = (id) => document.getElementById(id);
const status = (msg, cls) => { const s = $('status'); s.textContent = msg; s.className = cls || ''; };
let rom = null, romRoster = null;   // the original cartridge image (rom.js) and its own rosters
let library = [];                   // the custom ROMs (rom.js library: metadata)
// The cartridge practice runs: '' = the original, or a custom ROM's SHA-256 (this browser's choice).
const CART_KEY = 'nhl94.practice.cart';
const custom = () => library.find((m) => m.sha === $('cart').value) || null;
const packs = {};                   // pack id -> { bytes, roster } or { error } (picker.js loadRosterPack)

// ---- Settings (localStorage); written into nhl94-control.ini at launch ----
// Whatever was stored, only known values go on to the game (practice_plan.js).
const KEY = 'nhl94.web.settings';
const settings = normalizeSettings(loadJson(KEY, {}));
const names = Array.from({ length: PEOPLE_MAX }, (_, i) => `Player ${i + 1}`);   // the cards' names (the room's own names are not shown)
const visitPick = [];               // the room's picks, for this visit only (a pick made here replaces one)

// The room page's hand-over (practice_plan.js parseHandover): read once, then gone.
// It is this visit's settings; Play is still a click (sound needs one).
let fromRoom = false;
try {
  const text = sessionStorage.getItem(HAND_KEY);
  if (text !== null) sessionStorage.removeItem(HAND_KEY);
  const h = text !== null ? parseHandover(text) : null;
  if (h) {
    Object.assign(settings, normalizeSettings({ ...settings, ...h.settings }));
    h.picks.forEach((p, i) => { visitPick[i] = p; });
    fromRoom = true;
  }
} catch (e) { /* no session storage: no hand-over */ }
const n = () => settings.players;

// ---- Rosters (launch_env.js ROSTERS): the cartridge's own, or a pack our
// server serves. The picks are kept per roster set, as in the lobby.
const packId = () => ROSTERS[settings.rosters].pack;
// The rosters the picker lists: null while a pack loads or when it can't be had.
function roster() {
  if (custom()) return null;   // player picks need the original's rosters (decision D5)
  const id = packId();
  return id ? (packs[id] && packs[id].roster) || null : romRoster;
}
function rosterProblem() {
  const c = custom();
  if (c) {
    // What the plan needs of the ROM (rom_profile.js): Position lock, 4 vs 4, the four-pad Classic.
    const p = plan(), a = c.profile.avail;
    if (p.mode === 'lock' && !(a & F.LOCK)) return `${c.name} can’t play 4 vs 4 or 6 vs 6 with one position each.`;
    if (p.mode === 'lock' && p.format === '4v4' && !(a & F.FMT4V4)) return `${c.name} can’t play 4 vs 4.`;
    // The four-pad Classic also seats two people on one team, or two at 6 vs 6 (practice_plan.js).
    if (p.mode === 'classic4' && !(a & F.CLASSIC4)) {
      return `${c.name} can’t seat two players on one team. With 2 players, put them on different teams and set Skaters to 4 on 4.`;
    }
    return '';
  }
  const id = packId();
  if (!id) return '';
  return !packs[id] ? 'Loading the rosters…' : packs[id].error ? `Can’t load the rosters (${packs[id].error}).` : '';
}
function loadRosters() {
  const id = packId();
  if (id && !packs[id]) loadRosterPack(id).then((r) => { packs[id] = r; showRosters(); });
  showRosters();
}
function showRosters() {
  const bad = rosterProblem();
  $('rosters').closest('label').hidden = !!custom();   // a custom ROM plays its own rosters
  $('play').disabled = (!rom && !custom()) || !!bad;
  const none = !rom && !custom() ? 'Add your game file or import a custom ROM above.' : '';
  status(bad || none, bad && !bad.startsWith('Loading') ? 'err' : '');
  showPicks();
}
for (const [k, r] of Object.entries(ROSTERS)) $('rosters').add(new Option(r.name, k));
$('rosters').value = settings.rosters;
$('rosters').addEventListener('change', (e) => { settings.rosters = e.target.value; saveSettings(); loadRosters(); });
function saveSettings() { localStorage.setItem(KEY, JSON.stringify(settings)); }

// ---- Who is playing: Players 1-4, each with a side (Classic) or a position and a pick (Position lock) ----
// Classic: one person runs the home team. Two on different sides in 4 vs 4 are the
// game's two-pad Classic; any other line-up uses its four-pad mode (classic4), which
// is 6 vs 6 only and seats them by itself. Position lock: everyone has their own
// position and shares one view of the ice. The plan (practice_plan.js) has the rest.
const plan = () => practicePlan(settings, Array.from({ length: n() }, (_, i) => currentPick(i)));
const lock = () => settings.mode === 'lock';
const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
};
// One block per person, made once and shown or hidden (so a focused list stays); it goes
// into that person's card in the Players panel (keys.js extras).
const people = Array.from({ length: PEOPLE_MAX }, (_, i) => {
  const r = { box: el('div', 'person-extra') };
  r.box.setAttribute('role', 'group');
  r.sideText = el('span', null, 'Team');
  r.side = el('select');
  r.sideRow = el('label');
  r.sideRow.append(r.sideText, r.side);
  r.seatText = el('span', null, 'Position');
  r.seat = el('select');
  r.seatRow = el('label');
  r.seatRow.append(r.seatText, r.seat);
  r.pickText = el('span', null, 'Plays as');
  r.pick = el('button', 'secondary');
  r.pick.type = 'button';
  r.pickRow = el('label');
  r.pickRow.append(r.pickText, r.pick);
  r.box.append(r.sideRow, r.seatRow, r.pickRow);
  r.side.addEventListener('change', () => { settings.sides[i] = r.side.value; settings.sides = fixSides(settings.sides, n()); saveSettings(); showPlayers(); });
  r.seat.addEventListener('change', () => { settings.seats[i] = r.seat.value; settings.seats = fixSeats(settings.seats, settings.format); saveSettings(); showPlayers(); });
  r.pick.addEventListener('click', () => { pickPerson = i; picker.open(seatIsGoalie(i)); });
  return r;
});
function showPeople() {
  const multi = n() > 1;
  const seats = ['home', 'away'].flatMap((side) => PRESET[settings.format].filter((x) => x.startsWith(side)));
  people.forEach((r, i) => {
    r.box.hidden = i >= n() || !(lock() || multi);
    if (r.box.hidden) return;
    r.box.setAttribute('aria-label', names[i]);
    // Classic: each person's side, two a side at most (the cartridge's four pads).
    r.sideRow.hidden = lock() || !multi;
    r.side.setAttribute('aria-label', `${names[i]}: team`);
    const full = (side) => settings.sides.slice(0, n()).filter((x, k) => k !== i && x === side).length >= 2;
    r.side.replaceChildren(...['home', 'away'].map((side) => { const o = new Option(side === 'home' ? 'Home' : 'Away', side); o.disabled = full(side); return o; }));
    r.side.value = settings.sides[i];
    // Position lock: own position (nobody else's), and the player they play as.
    r.seatRow.hidden = !lock();
    r.pickRow.hidden = !lock();
    r.seat.setAttribute('aria-label', `${names[i]}: position`);
    r.seat.replaceChildren(...seats.map((seat) => {
      const o = new Option(seatName(seat), seat);
      o.disabled = settings.seats.slice(0, n()).some((x, k) => k !== i && x === seat);
      return o;
    }));
    r.seat.value = settings.seats[i];
  });
  showPicks();
}
// What each card says under the name: the position (Position lock), or the side and the game's pad (Classic).
function seatText(p, i) {
  if (lock()) return seatName(settings.seats[i]);
  return n() > 1 ? `${settings.sides[i] === 'home' ? 'Home' : 'Away'}${p.ports ? ` – pad ${p.ports[i] + 1}` : ''}` : '';
}
function showPlayers() {
  const p = plan();
  $('players').value = String(n());
  // 4 vs 4 has no four-pad mode: with this line-up the game needs 6 vs 6 (the format chosen is kept).
  $('mode').value = modeValue();
  $('format-row').hidden = lock();
  $('format').disabled = p.forced6;
  $('format').value = p.format;
  showPeople();
  $('mode-help').textContent = lock()
    ? 'Each person plays one position for the whole game and the CPU plays everyone else. No line changes, no fatigue.' +
      (n() > 1 ? ' You share one view that follows the puck: Player 1’s team attacks up the screen, and anyone on the '
        + 'other team steers by the screen too (their pad is turned around to match).' : '')
    : 'Classic: ' + (n() > 1 ? 'each person runs a team, or shares one, ' : 'you run the whole team ') +
      'and the pad switches to the skater nearest the puck, as on the cartridge. ' +
      // Without the four-pad mode the game's menu starts at "One - Home": player 2 would have no team.
      'Line changes are set in the game’s own menus.' + (p.menu ? ' There, set Players to “Two - Head to Head”.' : '') +
      (p.forced6 ? ' 4 vs 4 is not available with this line-up: it needs the game’s four-pad mode, which is 6 vs 6 only.' : '');
  // The Players panel: opens with several people, or in Position lock (the position and "plays as" are in it).
  controls.setPeople(names.slice(0, n()).map((name, i) => ({ name, sub: lock() ? '' : seatText(p, i) })), { rich: lock() });
  showWarn();
  if (custom()) showRosters();   // what a custom ROM allows depends on the mode and the line-up
}
// Who has no controller: one short line by Play (each person's card says it too); the game still starts.
function showWarn() {
  const line = noControllerLine(names.slice(0, n()), controls.launch().missing, lock());
  $('controls-warn').hidden = !line;
  $('controls-warn').textContent = line;
}
$('players').addEventListener('change', (e) => {
  settings.players = Math.min(PEOPLE_MAX, Math.max(1, +e.target.value || 1));
  settings.sides = fixSides(settings.sides, n());
  saveSettings(); showPlayers();
});
// Mode: Classic, or one position each in 4 vs 4 / 6 vs 6 (settings.mode 'lock' + its own format).
// Classic's 6 on 6 / 4 on 4 is kept apart from the position modes' format.
const modeValue = () => (settings.mode === 'lock' ? (settings.fmtLock === '4v4' ? 'lock4' : 'lock6') : 'classic');
function setFormat(f) {
  settings[settings.mode === 'lock' ? 'fmtLock' : 'fmtClassic'] = f;
  settings.format = f;
  settings.seats = fixSeats(settings.seats, settings.format);
}
$('mode').value = modeValue();
$('mode').addEventListener('change', (e) => {
  const v = e.target.value;
  settings.mode = v === 'classic' ? 'classic' : 'lock';
  if (v !== 'classic') settings.fmtLock = v === 'lock4' ? '4v4' : '6v6';
  setFormat(settings.mode === 'lock' ? settings.fmtLock : settings.fmtClassic);
  saveSettings(); showPlayers();
});
$('format').addEventListener('change', (e) => { setFormat(e.target.value === '4v4' ? '4v4' : '6v6'); saveSettings(); showPlayers(); });
// Smooth play: twice the console's CPU time on the ice, no slowdown frames (game/nhl94_spec.c).
$('timing').value = settings.timing;
$('timing').addEventListener('change', (e) => { settings.timing = e.target.value === 'original' ? 'original' : 'smooth'; saveSettings(); });
// Motion (game.js): this browser's, for practice and online alike.
initMotion($('motion'));
// Clock (SMOOTH_PLAY_PLAN.md lever C): practice only; online rooms always run 60 Hz.
$('clock').value = localStorage.getItem('nhl94.clock') === 'console' ? 'console' : '60';
$('clock').addEventListener('change', (e) => localStorage.setItem('nhl94.clock', e.target.value));

// ---- Player pick (loadout): the same picker and stored picks as the lobby, one set per person ----
// A goalie seat plays as the goalie pick, every other seat as the skater pick.
let pickPerson = 0;
const seatIsGoalie = (i) => settings.seats[i].endsWith(':G');
const pickOf = (i, cls) => (visitPick[i] !== undefined ? visitPick[i] : myPicks(settings.rosters, i)[cls]);
function currentPick(i) {
  const g = seatIsGoalie(i), tok = pickOf(i, g ? 'G' : 'S');
  return validPick(roster(), tok, g) ? tok : '--';
}
function showPicks() {
  people.forEach((r, i) => {
    const b = r.pick;
    const g = seatIsGoalie(i), tok = currentPick(i);
    b.textContent = `${(tok !== '--' && pickName(roster(), tok)) || 'Team default'} ▾`;
    b.disabled = !roster();
    b.title = roster() ? `Choose the ${g ? 'goalie' : 'skater'} ${n() > 1 ? names[i] + ' plays' : 'you play'} as`
      : custom() ? 'Player picks are off with custom ROMs.' : rosterProblem() || 'Player picks need the NHL ’94 (USA) rosters in your ROM';
  });
}
const picker = initPicker({ getRoster: () => roster(), getSet: () => settings.rosters, getPerson: () => pickPerson,
                            getCurrent: (cls) => pickOf(pickPerson, cls),
                            onChoose: (cls, tok) => {
                              storePick(cls, tok, settings.rosters, pickPerson);
                              delete visitPick[pickPerson];
                              showPicks();
                              people[pickPerson].pick.focus();
                            } });

// Merge the plan's seats into the persisted nhl94-control.ini [control] (other
// keys, e.g. the build picks the game itself saves, are kept).
function writeControlIni(FS, p) {
  const path = '/persist/nhl94-control.ini';
  let lines = [];
  try { lines = FS.readFile(path, { encoding: 'utf8' }).split('\n'); } catch (e) { lines = []; }
  // Always written, so an older value never sticks. classic4 exists only in 6 vs 6
  // (game/nhl94_mode.c falls back to Classic in 4 vs 4). CPU everywhere else (offline).
  setIniKeys(lines, 'control', [['mode', p.mode], ['format', p.format], ...p.seats.map((s, i) => ['seat' + (i + 1), s])]);
  FS.writeFile(path, lines.join('\n').replace(/\n*$/, '\n'));
}

// ---- Launch (game.js): the Play click is the user gesture that lets sound start ----
$('play').addEventListener('click', async () => {
  const c = custom();
  const id = c ? undefined : packId();   // a custom ROM plays its own rosters
  if ((!rom && !c) || (id && !(packs[id] && packs[id].bytes)) || rosterProblem()) return;
  const bytes = c ? await romBytes(c.sha) : rom;
  if (!bytes) { status('That custom ROM is no longer in this browser.', 'err'); return; }
  const env = {};
  const p = plan();
  // A pack set: the game maps the pack beside the cartridge (docs/ROSTER_SETS.md).
  if (id) env.NHL94_ROSTER_PACK = ROSTER_PACK_PATH;
  // Position lock: each person's seat plays as their pick ("default" spelled out, so an
  // older pick saved in the game's own ini is not used instead).
  if (p.builds) env.NHL94_BUILDS = p.builds;
  // Several people: which pad each plays (GENESIS_LOCAL_PADS) and which player of the game each is.
  const dv = controls.launch();
  if (n() > 1) {
    env.GENESIS_LOCAL_PLAYERS = String(n());
    env.GENESIS_LOCAL_PADS = dv.pads;
    env.GENESIS_LOCAL_PORTS = p.ports.join(',');
  }
  Object.assign(env, timingEnv({ timing: settings.timing, clock: localStorage.getItem('nhl94.clock') || '60' }));
  const prepare = (FS) => { writeControlIni(FS, p); if (id) FS.writeFile(ROSTER_PACK_PATH, packs[id].bytes); };
  launchGame({ page: 'practice', env, rom: bytes, prepare, people: dv.people, pacer: 'raf',
               onStatus: (t, err) => status(t, err ? 'err' : ''), measure: { mode: p.mode, format: p.format } });
});

const controls = initPlayers($('controls'), { names: names.slice(0, n()), extras: people.map((r) => r.box), onChange: () => showWarn() });   // keys and gamepads (keys.js), written into the game's settings.ini at launch
if (fromRoom) {
  $('handover').hidden = false;
  $('handover').textContent = 'These settings came from your room.';
}
showPlayers();
// The chosen custom ROM gives the 6-button Y a job: the controls show the Y row (keys.js setY).
const syncY = () => controls.setY(!!(custom() && custom().profile.sixY));
$('cart').addEventListener('change', () => { localStorage.setItem(CART_KEY, $('cart').value); syncY(); loadRosters(); });
// The choice is the stored one (the change handler and a room's "Play on this computer" keep it): the
// original and the library arrive separately, so the list is filled more than once.
function showCarts() {
  const sel = $('cart'), want = localStorage.getItem(CART_KEY) || '';
  sel.textContent = '';
  if (rom) sel.add(new Option('NHL ’94 (original)', ''));
  for (const m of library) sel.add(new Option(`${m.name} (custom ROM)`, m.sha));
  sel.value = library.some((m) => m.sha === want) ? want : rom || !library.length ? '' : library[0].sha;
  $('cart-row').hidden = !library.length;
  syncY();
}
initRom($('rom'), (r) => { rom = r.bytes; romRoster = r.roster; library = r.library || []; showCarts(); loadRosters(); });
