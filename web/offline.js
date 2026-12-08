// offline.js -- the offline.html page (kept out of the HTML for the Content-Security-Policy).
import { myPicks, storePick, validPick, pickName, initPicker, loadRosterPack } from './picker.js';
import { initControls, setIniKeys } from './keys.js';
import { initRom } from './rom.js';
import { initMotion, launchGame } from './game.js';
import { initHeader, loadJson } from './site.js';
import { PRESET, seatName, timingEnv, ROSTERS, rosterSet, ROSTER_PACK_PATH } from './launch_env.js';
initHeader('practice');
const $ = (id) => document.getElementById(id);
const status = (msg, cls) => { const s = $('status'); s.textContent = msg; s.className = cls || ''; };
let rom = null, romRoster = null;   // the cartridge image (rom.js) and its own rosters
const packs = {};                   // pack id -> { bytes, roster } or { error } (picker.js loadRosterPack)

// ---- Settings (localStorage); written into nhl94-control.ini at launch ----
const KEY = 'nhl94.web.settings';
const settings = Object.assign({ mode: 'classic', format: '6v6', seat: 'home:C', timing: 'smooth', rosters: 'original' }, loadJson(KEY, {}));
// Whatever was stored, only known values go on to the game.
if (!['classic', 'lock'].includes(settings.mode)) settings.mode = 'classic';
if (!Object.hasOwn(PRESET, settings.format)) settings.format = '6v6';
if (!PRESET[settings.format].includes(settings.seat)) settings.seat = 'home:C';
settings.rosters = rosterSet(settings);

// ---- Rosters (launch_env.js ROSTERS): the cartridge's own, or a pack our
// server serves. The picks are kept per roster set, as in the lobby.
const packId = () => ROSTERS[settings.rosters].pack;
// The rosters the picker lists: null while a pack loads or when it can't be had.
function roster() {
  const id = packId();
  return id ? (packs[id] && packs[id].roster) || null : romRoster;
}
function rosterProblem() {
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
  $('play').disabled = !rom || !!bad;
  status(bad, bad && !bad.startsWith('Loading') ? 'err' : '');
  showPick();
}
for (const [k, r] of Object.entries(ROSTERS)) $('rosters').add(new Option(r.name, k));
$('rosters').value = settings.rosters;
$('rosters').addEventListener('change', (e) => { settings.rosters = rosterSet({ rosters: e.target.value }); saveSettings(); loadRosters(); });
function fillSeats() {
  const sel = $('seat'); sel.textContent = '';
  // The format's positions (launch_env.js PRESET), home side first.
  const seats = ['home', 'away'].flatMap((side) => PRESET[settings.format].filter((x) => x.startsWith(side)));
  for (const seat of seats) sel.add(new Option(seatName(seat), seat));
  if (!seats.includes(settings.seat)) settings.seat = (settings.seat.startsWith('away') ? 'away' : 'home') + ':C';
  sel.value = settings.seat;
  // Classic: you run the whole team, so there is no position or player to pick.
  $('seat-row').hidden = settings.mode !== 'lock';
  $('pick-row').hidden = settings.mode !== 'lock';
  showPick();
  $('mode-help').textContent = settings.mode === 'lock'
    ? 'Position lock: you play one position for the whole game and the CPU plays everyone else. ' +
      'Line changes are off: the same players stay on the ice, with no fatigue.'
    : 'Classic: you run the whole team and the pad switches to the skater nearest the puck, as on the cartridge. ' +
      'Line changes and the other options are set in the game’s own menus.';
}
function saveSettings() { localStorage.setItem(KEY, JSON.stringify(settings)); }
$('mode').value = settings.mode; $('format').value = settings.format; fillSeats();
$('mode').addEventListener('change', (e) => { settings.mode = e.target.value; fillSeats(); saveSettings(); });
$('format').addEventListener('change', (e) => { settings.format = e.target.value; fillSeats(); saveSettings(); });
$('seat').addEventListener('change', (e) => { settings.seat = e.target.value; showPick(); saveSettings(); });
// Smooth play: twice the console's CPU time on the ice, no slowdown frames (game/nhl94_spec.c).
$('timing').value = settings.timing === 'original' ? 'original' : 'smooth';
$('timing').addEventListener('change', (e) => { settings.timing = e.target.value; saveSettings(); });
// Motion (game.js): this browser's, for practice and online alike.
initMotion($('motion'));
// Clock (SMOOTH_PLAY_PLAN.md lever C): practice only; online rooms always run 60 Hz.
$('clock').value = localStorage.getItem('nhl94.clock') === 'console' ? 'console' : '60';
$('clock').addEventListener('change', (e) => localStorage.setItem('nhl94.clock', e.target.value));

// ---- Player pick (loadout): the same picker and stored picks as the lobby ----
// A goalie seat plays as the goalie pick, every other seat as the skater pick.
function seatIsGoalie() { return settings.seat.endsWith(':G'); }
function currentPick() {
  const g = seatIsGoalie(), tok = myPicks(settings.rosters)[g ? 'G' : 'S'];
  return validPick(roster(), tok, g) ? tok : '--';
}
function showPick() {
  const b = $('pick-btn');
  const g = seatIsGoalie(), tok = currentPick();
  b.textContent = `${(tok !== '--' && pickName(roster(), tok)) || 'Team default'} ▾`;
  b.disabled = !roster();
  b.title = roster() ? `Choose the ${g ? 'goalie' : 'skater'} you play as`
    : rosterProblem() || 'Player picks need the NHL ’94 (USA) rosters in your ROM';
}
const picker = initPicker({ getRoster: () => roster(), getSet: () => settings.rosters,
                            onChoose: (cls, tok) => { storePick(cls, tok, settings.rosters); showPick(); } });
$('pick-btn').addEventListener('click', () => picker.open(seatIsGoalie()));

// Merge the page's keys into the persisted nhl94-control.ini [control] (other
// keys, e.g. the build picks the game itself saves, are kept).
function writeControlIni(FS) {
  const path = '/persist/nhl94-control.ini';
  let lines = [];
  try { lines = FS.readFile(path, { encoding: 'utf8' }).split('\n'); } catch (e) { lines = []; }
  const set = [['mode', settings.mode], ['format', settings.format], ['seat1', settings.mode === 'lock' ? settings.seat : 'home:C']];
  for (let i = 2; i <= 12; i++) set.push(['seat' + i, 'none']);   // CPU everywhere else (offline)
  setIniKeys(lines, 'control', set);
  FS.writeFile(path, lines.join('\n').replace(/\n*$/, '\n'));
}

// ---- Launch (game.js): the Play click is the user gesture that lets sound start ----
$('play').addEventListener('click', () => {
  const id = packId();
  if (!rom || (id && !(packs[id] && packs[id].bytes))) return;
  const env = {};
  // A pack set: the game maps the pack beside the cartridge (docs/ROSTER_SETS.md).
  if (id) env.NHL94_ROSTER_PACK = ROSTER_PACK_PATH;
  // Position lock: your seat plays as your pick ("default" spelled out, so an
  // older pick saved in the game's own ini is not used instead).
  if (settings.mode === 'lock') {
    const tok = currentPick();
    env.NHL94_BUILDS = `${settings.seat}=${tok === '--' ? 'default' : '@' + tok}`;
  }
  Object.assign(env, timingEnv({ timing: settings.timing, clock: localStorage.getItem('nhl94.clock') || '60' }));
  const prepare = (FS) => { writeControlIni(FS); if (id) FS.writeFile(ROSTER_PACK_PATH, packs[id].bytes); };
  launchGame({ page: 'practice', env, rom, prepare, pacer: 'raf',
               onStatus: (t, err) => status(t, err ? 'err' : ''), measure: { mode: settings.mode, format: settings.format } });
});

initControls($('controls'));   // keyboard keys (keys.js), written into the game's settings.ini at launch
initRom($('rom'), (r) => { rom = r.bytes; romRoster = r.roster; loadRosters(); });
