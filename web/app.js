// NHL '94 Online: the web front end. Lobby client (recomp-net-server's JSON
// WebSocket protocol, docs/WS_LOBBY.md there), ROM keeping (IndexedDB), and
// the launch of the game module with the match's settings.
//
// A room here is carried by the server's WebSocket relay (match_caps.relay_via
// = "server"): every seat, host included, dials /relay with a ticket.

// web-2: Position lock forces line changes off, rooms carry positions and
// player picks (an older page would run another simulation).
import { MODES, PRESET, CONTROL_HELP, CLASSIC4_SEATS, seatTable, normCaps, seatRoles, picksAllowed, smoothOn, launchEnv, seatName,
  ROSTERS, rosterSet, customRom, ROSTER_PACK_PATH, isLocalRow, launchSeats, peopleSeats, leadPlace, placeOf, modeTitle, LOCAL_MAX,
  roleText, picksText, parseRoleSignal, parsePicksSignal, signalTarget, handoverOf } from './launch_env.js';
import { HAND_KEY } from './practice_plan.js';
import { myPicks as myPicksIn, storePick, validPick as validPickIn, pickName as pickNameIn, initPicker, loadRosterPack } from './picker.js';
import { initPlayers, personDot, noControllerLine } from './keys.js';
import { initRom, keepRom, romBytes, sizeText, profileText, missingModes } from './rom.js';
import { modeAllowed, sha256Hex, sixButtonY } from './rom_profile.js';
import { initMotion, launchGame } from './game.js';
import { initHeader, DEV_HOST, showDialog } from './site.js';
import { createDirect } from './direct.js';

// web-3: server-hosted rooms (launch.server_host shifts every seat's wire slot by one).
// web-4: Smooth play (rooms carry nhl94.timing; every seat sets NHL94_CPU_HEADROOM).
// web-5: wire v9 (server-hosted rooms forward input through the authority).
// web-6: roster sets (rooms carry nhl94.rosters; a pack set's seats load NHL94_ROSTER_PACK).
// web-7: direct connections (match_caps.p2p / .direct; signal types 150-152; path_report from guests).
// web-8: 2 vs 2 rooms run Classic 2v2 (NHL94_SEATS=classic4, four cartridge pads; Take seat = the lobby's seat_move).
// web-9: local players, one to three more people at a member's computer in any room with more
//   than two seats (match_caps.local_players; local_add / local_remove / seat_move with slot; seat rows with local_of;
//   GENESIS_NET_SLOT_PORTS2..4 and GENESIS_LOCAL_PLAYERS / GENESIS_LOCAL_PADS; one controls card per person in keys.js;
//   Position lock signals carry ;seat=N for a local's position and picks); one Classic room (4 seats = wire mode 2v2,
//   2 seats = 1v1); nhl94.lead_place (a player-hosted Classic room's leader may play any pad: GENESIS_NET_SLOT_PORTS);
//   "Play on this computer" (hand-over to offline.html when the room has one computer).
//   Also: the "Players and controls" panel (one card per person, in-game colours); Module.onMatchOver
//   brings the page back to the lobby with the reason; Module.nhl94LinkOk lets a browser host play on.
// web-10: custom ROMs (docs/CUSTOM_ROMS_PLAN.md §2.5): a room may run a hack of the game (caps nhl94.rom,
//   disc_fp = its SHA-256); its leader uploads it (op rom_ticket, PUT /rom) and members who lack it download it
//   (GET /rom) before they can be ready; no roster packs and no player picks on a custom ROM.
const GAME = { game_name: 'nhl94-web', game_version: 'web-10' };
const params = new URLSearchParams(location.search);
// ?lobby= (another lobby server) only on a dev host; the site's CSP allows no other anyway.
const LOBBY_URL = (DEV_HOST && params.get('lobby'))
  || (location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/ws';
const RELAY_BASE = LOBBY_URL.replace(/\/ws$/, '') + '/relay?t=';
// The lobby server's HTTP side (custom ROM upload and download): the same host as the lobby.
const HTTP_BASE = LOBBY_URL.replace(/^ws/, 'http').replace(/\/ws$/, '');

// Lobby signals between a guest and the host (recomp-net's member-data type).
const SIG_PICKS = 140;      // "1;S=<tok>;G=<tok>;R=<set>[;seat=N]": this player's (or its local player's) skater and goalie picks for the room's rosters
const SIG_ROLE = 141;       // "role:home:LW[;seat=N]": this player (or its local player) asks for that position

const $ = (id) => document.getElementById(id);
const pickName = (tok) => pickNameIn(roomRoster(), tok);
const validPick = (tok, goalie) => validPickIn(roomRoster(), tok, goalie);
// The picks of person `person` at this computer (0 = this player, then its local players in seat order).
const myPicks = (person = 0) => myPicksIn(roomSet(), person);
let pickPerson = 0;   // whose pick the open dialog sets
const picker = initPicker({ getRoster: () => roomRoster(), getSet: () => roomSet(), getPerson: () => pickPerson, onChoose: setPick });
const state = {
  ws: null, playerId: null, rom: null, romFp: '', lobby: null, mySlot: -1,
  launched: false, wantReady: false, leaving: false,
  tries: 0,                 // reconnects since the last good connection (backoff)
  roster: null,             // parsed from the ROM (parseRoster)
  library: [],              // the custom ROMs in this browser (rom.js: metadata, no bytes)
  roomRom: null,            // the room's custom ROM here: { sha, name, bytes, phase, error, tries } (null: the original)
  packs: new Map(),         // roster pack id -> { bytes, roster } once loaded, { loading } / { error }
  picks: new Map(),         // host: seat row's player_id (a local player's own) -> { S, G } tokens from SIG_PICKS
  picksSent: new Map(), picksSentAt: new Map(),   // guest: person at this computer -> the last SIG_PICKS text and when
  capacity: null,           // lobby_list.capacity: what a new match could start with now
  rows: [],                 // the last room list (leader_idle_s of our own room)
  leadAt: 0,                // when the pending lead request's countdown was read
  invite: params.get('room'),   // ?room=<lobby id>: an invite link, joined once possible
};

// Direct connections (direct.js): the channels to the host, while a player-hosted room waits.
const direct = createDirect({ send: (o) => send(o), dev: DEV_HOST, onChange: () => renderPaths() });

// ── messages on the page ────────────────────────────────────────────────────
// One line at the top of the lobby (errors, "the room was closed"), instead of
// alert(): it never blocks the page.
function notice(text) {
  const n = $('notice');
  n.querySelector('span').textContent = text;
  n.hidden = !text;
  if (text) n.scrollIntoView({ block: 'nearest' });
}
$('notice').querySelector('button').onclick = () => { notice(''); state.playAfterRom = 0; };

// ── lobby connection ─────────────────────────────────────────────────────────
function send(o) {
  if (!state.ws || state.ws.readyState !== 1) return false;
  state.ws.send(JSON.stringify(o));
  return true;
}
function sendOrSay(o) {
  if (send(o)) return true;
  notice('Not connected to the server right now. Try again in a moment.');
  return false;
}
function myName() {
  return ($('name').value.trim() || 'Player').slice(0, 24);
}
function connect() {
  const ws = new WebSocket(LOBBY_URL);
  state.ws = ws;
  ws.onopen = () => { state.tries = 0; setConn('connected', 'on'); };
  ws.onclose = () => {
    if (state.ws !== ws || state.handOver) return;
    if (state.launched) {
      // The match runs on its own relay connection; only the room's chat is gone.
      setConn('chat offline', 'warn');
      $('chat-input').disabled = true;
      $('chat-input').placeholder = 'Chat is offline (lost the server connection)';
      renderNextMatch();   // its button needs this connection
      return;
    }
    setConn('reconnecting…', 'warn');
    direct.closeAll(false);
    state.pendingJoin = null;
    // A create or join that was never answered: no later room starts or readies by itself.
    state.quickStart = false;
    state.autoReady = false;
    if (state.lobby) {
      showLobby();
      notice('The connection to the server dropped, so you left the room. Join it again when it reconnects.');
    }
    state.lobby = null;
    // Back off (with jitter) so a server restart isn't met by everyone at once.
    const wait = Math.min(30000, 2000 * 2 ** state.tries++) * (0.5 + Math.random());
    setTimeout(connect, wait);
  };
  ws.onmessage = (ev) => {
    try { onMessage(JSON.parse(ev.data)); } catch (e) { console.error('lobby message', e); }
  };
}
function setConn(text, cls) {
  $('conn').textContent = text;
  $('conn').className = `pill ${cls}`;
}

function onMessage(m) {
  switch (m.op) {
    case 'welcome':
      state.playerId = m.player_id;
      // Whether this server can host a room's match itself (a headless authority).
      state.serverHost = !!m.server_host;
      state.welcomed = true;
      // Whether it passes custom ROMs on (rom_cache.rs): without it, rooms are on the original only.
      state.customRoms = !!m.custom_roms;
      $('host-row').hidden = !state.serverHost;
      $('quick-play').hidden = !state.serverHost;
      $('open-create').disabled = !state.rom && !(state.customRoms && state.library.length);
      send({ op: 'hello', display_name: myName(), ...GAME });
      break;
    case 'hello_ok':
      send({ op: 'list', ...GAME });
      break;
    case 'lobby_list':
      state.rows = (m.lobbies || []).filter((r) => r.game_name === GAME.game_name);
      state.listed = true;
      if (m.capacity) state.capacity = m.capacity;
      renderRooms();
      renderServerStatus();
      renderRoomControl();
      followInvite();
      rejoinAfterNewMatch();
      break;
    case 'created':
    case 'joined':
      state.mySlot = m.local_slot;
      // Back in the room after "New match with …": ready at once, the new leader starts it.
      state.wantReady = !!state.autoReady;
      state.autoReady = false;
      state.wasWaiting = false;
      state.p2pConsent = false;   // per room: a guest opts in to direct connections
      state.handOver = false;
      state.roomError = null;
      state.pendingJoin = null;
      notice('');
      showRoom();
      // Both carry the seat table; a lobby_update follows only on a change.
      state.lobby = { ...m, slots: seatTable(m.slots), name: m.name || state.roomName };
      state.leadAt = Date.now();
      state.picks.clear();
      state.picksSent.clear();
      state.hostCaps = null;
      state.hostCapsSent = '';
      state.roomRom = null;   // this room's ROM: found or fetched again (syncRoomRom)
      syncRoomRom();          // before the first render: Ready waits for the ROM from the start
      renderRoom();
      syncRoom();
      // "Play the CPU now": the room is ours, start it (the room's own checks still apply).
      if (state.quickStart && m.op === 'created') {
        setTimeout(() => { if (state.lobby && isLeader() && !state.launched && !$('start').disabled) $('start').click(); }, 400);
      }
      state.quickStart = false;
      break;
    case 'lobby_update': {
      const prev = state.lobby;
      if (!prev) break;   // a late update for a room we already left
      state.lobby = { ...m, slots: seatTable(m.slots), name: m.name || state.roomName };
      state.leadAt = Date.now();
      if (prev.host_player_id !== m.host_player_id) onLeaderChange(prev);
      renderRoom();
      syncRoom();
      renderNextMatch();
      break;
    }
    case 'pong':
      direct.onPong();
      break;
    case 'signal':
      onSignal(m);
      break;
    case 'launch':
      onLaunch(m);
      break;
    case 'relay_ticket':
      onTicket(m);
      break;
    case 'rom_ticket':
      onRomTicket(m);
      break;
    case 'chat':
      addChat(m.system ? null : m.from, m.text);
      break;
    case 'left':
    case 'kicked':
    case 'lobby_closed':
      if (state.handOver) { goPractice(); break; }
      state.lobby = null;
      if (!state.launched) direct.closeAll(false);
      // In a match: the game stays up (only the page can end it); say so.
      if (state.launched) {
        renderNextMatch();
        if (m.op !== 'left') {
          addChat(null, m.op === 'kicked'
            ? 'You were removed from the room. Press Esc to go back to the lobby.'
            : 'The room was closed: the match is over. Press Esc to go back to the lobby.');
        }
        break;
      }
      showLobby();
      if (m.op === 'kicked') notice('The room’s leader removed you from the room.');
      else if (m.op === 'lobby_closed') notice('The room was closed.');
      break;
    case 'error':
      onError(m);
      break;
  }
}

const ERRORS = {
  full: 'The room is full.', need_password: 'This room needs a password.', bad_password: 'Wrong password.',
  disc_mismatch: 'Your game file differs from the room’s.', version_mismatch: 'The room runs another version of this page. Reload the page.',
  need_players: 'A match needs a second computer. Everyone at one computer can play together in Practice.', gone: 'That room is gone.', already_in_lobby: 'You are already in a room.',
  lobby_limit: 'The server has no space for another room. Join one or try again later.',
  game_limit: 'The server is full and can’t start another match of this size now. '
    + 'Your room stays open: Start works again as soon as there is space.',
  server_host_unavailable: 'This server can’t host matches right now. Host it from your browser instead (Room settings).',
  server_host_busy: 'The server can’t host another match right now. You can host it from your browser instead.',
  kicked_recently: 'The room’s leader removed you from that room. You can join it again in a couple of minutes.',
  not_host: 'Only the room’s leader can do that.',
  lead_pending: 'Someone has already asked to lead the room. Wait for the answer.',
  lead_retry_later: 'The leader kept the lead. You can ask again in a minute.',
  in_match: 'That can’t change while the match is running.',
  match_running: 'That can’t change while the match is running.',
  lead_not_movable: 'This room’s lead can’t change hands.',
  already_leader: 'You already lead the room.',
  rate_limited: 'Slow down a little: too many actions at once.',
  too_soon: 'Wait a few seconds before starting again.',
  too_many_attempts: 'Too many wrong passwords. Wait a minute and try again.',
  room_limit: 'You already lead as many rooms as the server allows. Close one first.',
  too_many_connections: 'Too many open game tabs from your network. Close some and reload.',
  server_full: 'The server is full right now. The page keeps trying to connect.',
  bad_game_version: 'This page is out of date. Reload it.',
  local_not_allowed: 'This room doesn’t allow local players.',
  local_limit: 'You already have as many local players in this room as it allows.',
  slot_taken: 'That seat is taken.',
  bad_slot: 'That seat doesn’t exist.',
  room_full: 'The room is full.',
  has_local_player: 'Remove your local players first.',
  is_local_player: 'A local player can’t do that. The person whose computer it is can.',
  no_local_player: 'That is not one of your local players.',
  rom_not_uploaded: 'The room’s ROM isn’t on the server: sending it again. Start when it’s there.',
  rom_mismatch: 'This room’s ROM setting is broken. Leave and create the room again.',
  rom_off: 'This server doesn’t take custom ROMs right now. Leave and create the room with the original game.',
};
// Why the server cannot start more (lobby_list.capacity *_why).
const CAP_WHY = {
  cpu: 'its processor is busy with the matches already running',
  memory: 'it is short of memory',
  hosts: 'it already hosts as many matches as it can',
  matches: 'it already runs as many matches as it can',
};
function onError(m) {
  if (m.capacity) state.capacity = m.capacity;
  if (m.code === 'server_host_busy' && state.lobby && state.lobby.host_player_id === state.playerId) {
    openHostDialog(m.reason);
    return;
  }
  // A join refused for its password: ask for it (again) in the page.
  if ((m.code === 'need_password' || m.code === 'bad_password') && state.pendingJoin && !state.lobby) {
    askPassword(state.pendingJoin, m.code === 'bad_password');
    return;
  }
  // An older lobby does not know the local-player ops and answers with some other error.
  if (state.localReq && Date.now() - state.localReq.at < 5000 && !ERRORS[m.code]) {
    state.noLocal = true;
    state.localReq = null;
    state.roomError = { text: 'This server doesn’t support local players yet.', until: Date.now() + 10000 };
    if (state.lobby) { renderRoom(); renderRoomControl(); }
    return;
  }
  // Start refused: the server lost the room's ROM (or never got it). The leader sends it again.
  if (m.code === 'rom_not_uploaded' && state.roomRom && state.roomRom.bytes) {
    state.roomRom.uploaded = false;
    state.roomRom.retry = 0;
    romAsk(state.roomRom);
  }
  const why = ERRORS[m.code] || m.reason || m.code;
  state.pendingJoin = null;
  // A quick play or a rejoin that was refused: never start or ready a later room by itself.
  if (!state.lobby) { state.quickStart = false; state.autoReady = false; }
  if (state.lobby) {
    // Kept on screen a while: the room's status line is redrawn every second.
    state.roomError = { text: why, until: Date.now() + 10000 };
    renderRoomControl();
  } else notice(why);
}

// ── room list / create / join ────────────────────────────────────────────────
function renderRooms() {
  const tb = $('rooms').querySelector('tbody');
  tb.textContent = '';
  $('rooms-empty').hidden = state.rows.length > 0;
  for (const r of state.rows) {
    const tr = document.createElement('tr');
    const [title, tag] = splitTitle(r.name);
    const name = td(title);
    if (r.has_password) name.append(tagEl('password'));
    if (r.rom) {
      const t = tagEl(`custom ROM: ${r.rom.name || 'unnamed'}`);
      t.classList.add('rom');
      t.title = t.textContent;
      name.append(t);
    }
    // A match the server hosts with a seat free: join now, play from the room's next match.
    const next = !!r.next_match_join;
    if (next) {
      const t = tagEl('playing now · join for the next match');
      t.classList.add('live');
      name.append(t);
    }
    tr.append(name, td(tag), td(`${r.player_count} / ${r.max_slots}`));
    const b = document.createElement('button');
    const busy = (r.in_progress || r.playing) && !next, full = r.player_count >= r.max_slots;
    // playing: a match is running there (its seats are taken until it ends).
    b.textContent = busy ? 'In match' : full ? 'Full' : 'Join';
    // A custom ROM room: the ROM comes from the room when this browser lacks it.
    b.disabled = busy || full || (!r.rom && !state.rom);
    b.onclick = () => joinRoom(r);
    const c = td('');
    c.append(b);
    tr.append(c);
    tb.append(tr);
  }
}
function td(text) {
  const e = document.createElement('td');
  e.textContent = text;
  return e;
}
function tagEl(text) {
  const e = document.createElement('span');
  e.className = 'badge muted';
  e.textContent = text;
  return e;
}
// The list carries no caps, so the mode rides in the room name: "Title [6v6]".
function splitTitle(name) {
  const m = /^(.*) \[([^\]]+)\]$/.exec(name || '');
  if (!m) return [name, ''];
  const mode = Object.hasOwn(MODES, m[2]) && MODES[m[2]];
  return [m[1], mode ? `${modeTitle(m[2])}${mode.control === 'lock' ? ', one position each' : ''}` : m[2]];
}
async function joinRoom(r, password) {
  const rom = r.rom && /^[0-9a-f]{64}$/.test(r.rom.sha) ? r.rom : null;
  if (!rom && !state.rom) { notice('Add your game file first (step 1).'); return; }
  // A custom ROM room: join with its fingerprint; a ROM this browser lacks comes from the room (after joining).
  if (rom && !password && !state.library.some((m) => m.sha === rom.sha)) {
    const ok = await showDialog({
      title: 'This room plays a custom ROM',
      text: `${rom.name || 'A custom ROM'}${rom.size ? ` (${sizeText(rom.size)})` : ''} is a fan-made hack of NHL ’94. `
        + 'Joining downloads it from this server and keeps it in this browser (you can remove it under step 1).',
      ok: 'Download and join', cancel: 'Cancel',
    });
    if (!ok || state.lobby) { state.autoReady = false; return; }
  }
  state.pendingJoin = r;
  state.roomName = r.name;
  send({ op: 'hello', display_name: myName(), ...GAME });
  sendOrSay({ op: 'join', lobby_id: r.lobby_id, disc_fp: rom ? rom.sha : state.romFp, display_name: myName(), password, ...GAME });
}
async function askPassword(r, wrong) {
  const pw = await showDialog({
    title: wrong ? 'Wrong password' : 'This room has a password',
    text: wrong ? 'Try again.' : `Ask the room’s leader for it.`,
    input: { type: 'password', placeholder: 'Password', maxLength: 32 }, ok: 'Join', cancel: 'Cancel',
  });
  if (pw && !state.lobby) joinRoom(r, pw);
  else { state.pendingJoin = null; state.autoReady = false; }
}
// An invite link (?room=<id>): join that room once the list and the ROM are here.
function followInvite() {
  if (!state.invite || !state.listed || state.lobby || state.pendingJoin) return;
  const inv = state.rows.find((x) => x.lobby_id === state.invite);
  if (!state.rom && !(inv && inv.rom)) {
    // Once: the list comes every second, and the notice must stay dismissible.
    if (!state.inviteNoted) notice('You were invited to a room: add your game file (step 1) to join it.');
    state.inviteNoted = true;
    return;
  }
  const r = state.rows.find((x) => x.lobby_id === state.invite);
  state.invite = null;
  history.replaceState(null, '', location.pathname + (DEV_HOST && params.get('lobby') ? `?lobby=${encodeURIComponent(params.get('lobby'))}` : ''));
  if (!r) notice('The room you were invited to is no longer open. Create a new one or pick one below.');
  else if ((r.in_progress || r.playing) && !r.next_match_join) notice('The room you were invited to is already playing a match.');
  else if (r.player_count >= r.max_slots) notice('The room you were invited to is full.');
  else joinRoom(r);
}
function inviteUrl() {
  const u = new URL(location.pathname, location.origin);
  if (DEV_HOST && params.get('lobby')) u.searchParams.set('lobby', params.get('lobby'));
  u.searchParams.set('room', state.lobby.lobby_id);
  return u.href;
}
$('invite').onclick = async () => {
  if (!state.lobby) return;
  const url = inviteUrl();
  try {
    await navigator.clipboard.writeText(url);
    $('invite').textContent = 'Link copied';
    setTimeout(() => { $('invite').textContent = 'Copy invite link'; }, 2500);
  } catch (e) {
    showDialog({ title: 'Invite link', text: 'Copy this link and send it to your friend:', input: { value: url } });
  }
};

// The roster sets (launch_env.js ROSTERS), for the create form and the room.
for (const sel of [$('create-form').rosters, $('rosters-sel')])
  for (const [k, r] of Object.entries(ROSTERS)) sel.append(new Option(r.name, k, k === 'original', k === 'original'));

// The wire's mode id for the form: Classic with 4 seats is '2v2', with 2 seats '1v1'
// (room names, caps and the host script keep those ids).
const wireMode = (f) => (f.mode.value === 'classic' ? (f.cseats.value === '2' ? '1v1' : '2v2') : f.mode.value);
// The create form's custom ROM ('' = the original), its library entry, and what it allows.
const createRom = () => state.library.find((m) => m.sha === $('create-form').cart.value) || null;
function fillCarts() {
  const sel = $('create-form').cart, want = sel.value || localStorage.getItem('nhl94.room.cart') || '';
  sel.textContent = '';
  if (state.rom) sel.add(new Option('NHL ’94 (original)', ''));
  // A server that doesn't pass custom ROMs on (no ROM cache) gets rooms on the original only.
  const lib = state.customRoms ? state.library : [];
  for (const m of lib) sel.add(new Option(`${m.name} (custom ROM)`, m.sha));
  sel.value = [...sel.options].some((o) => o.value === want) ? want : sel.options.length ? sel.options[0].value : '';
  $('cart-row').hidden = !lib.length;
}
function updateCreateHelp() {
  const f = $('create-form');
  // A custom ROM: only the modes its profile allows (rom_profile.js), its own rosters, no player picks.
  const cr = createRom();
  // A choice the ROM can't play stays listed, greyed and saying why.
  const offFor = (o, off) => {
    if (!o.dataset.text) o.dataset.text = o.textContent;
    o.disabled = off;
    o.textContent = off ? `${o.dataset.text} (not with this ROM)` : o.dataset.text;
  };
  for (const o of f.mode.options) offFor(o, !!cr && !modeAllowed(o.value === 'classic' ? '1v1' : o.value, cr.profile.avail));
  if (f.mode.selectedOptions[0] && f.mode.selectedOptions[0].disabled) f.mode.value = 'classic';
  for (const o of f.cseats.options) offFor(o, !!cr && o.value === '4' && !modeAllowed('2v2', cr.profile.avail));
  if (f.cseats.selectedOptions[0] && f.cseats.selectedOptions[0].disabled) f.cseats.value = '2';
  // A custom ROM plays its own rosters: no roster choice.
  $('create-rosters-row').hidden = !!cr;
  if (cr) f.rosters.value = 'original';
  $('cart-help').hidden = !cr;
  const missing = cr ? missingModes(cr.profile) : '';
  $('cart-help').textContent = cr ? `${sizeText(cr.profile.size)} · ${profileText(cr.profile)}.`
    + `${missing ? ` Not with this ROM: ${missing}.` : ''} Players who join without it download it from this server; `
    + 'share only ROMs you may share.' : '';
  const M = MODES[wireMode(f)];
  $('mode-help').textContent = CONTROL_HELP[M.control];
  $('cseats-row').hidden = f.mode.value !== 'classic';
  $('seats-row').hidden = M.control !== 'lock';
  $('picks-row').hidden = M.control !== 'lock' || !!cr;
  f.seats.max = M.seats;
  updateP2pRow();
  if (Number(f.seats.value) > M.seats || f.seats.dataset.auto !== '0') f.seats.value = M.seats;
  renderHostStatus();
}
$('create-form').mode.addEventListener('change', updateCreateHelp);
$('create-form').cart.addEventListener('change', () => { localStorage.setItem('nhl94.room.cart', $('create-form').cart.value); updateCreateHelp(); });
$('create-form').cseats.addEventListener('change', updateCreateHelp);
$('create-form').host.addEventListener('change', renderHostStatus);
$('create-form').host.addEventListener('change', updateP2pRow);
function updateP2pRow() {
  const f = $('create-form');
  const srv = state.serverHost && f.host.value === 'server';
  f.p2p.disabled = srv;
  if (srv) f.p2p.checked = false;
  $('p2p-row').classList.toggle('off', srv);
}
$('create-form').seats.addEventListener('input', renderHostStatus);
$('create-form').seats.addEventListener('input', (e) => { e.target.dataset.auto = '0'; });
$('open-create').onclick = () => {
  if (!state.rom && !(state.customRoms && state.library.length)) { notice('Add your game file first (step 1).'); return; }
  const f = $('create-form');
  fillCarts();
  if (!f.title.value) f.title.value = `${myName()}’s room`;
  updateCreateHelp();
  $('create-dlg').showModal();
};
$('create-cancel').onclick = () => $('create-dlg').close();
// One click to a game: a Classic room (4 seats, CPU in the empty ones) this server hosts, started at once
// against the CPU. It stays in the list; whoever joins waits in a seat and the leader is offered a new match.
$('quick-play').onclick = () => {
  if (state.lobby || state.pendingJoin) return;
  if (!state.rom) { notice('Add your game file first (step 1): then one click starts a game.'); return; }
  const mode = '2v2', M = MODES[mode];
  state.roomName = `${`${myName()}’s room`.slice(0, 40)} [${mode}]`;
  const nhl94 = { mode, format: M.format, control: M.control, seats: M.seats, timing: 'smooth', rosters: rosterSet({ rosters: 'original' }) };
  const caps = { v: 1, relay_via: 'server', host: 'server', nhl94, local_players: Math.min(LOCAL_MAX, M.seats - 1) };
  state.quickStart = true;
  send({ op: 'hello', display_name: myName(), ...GAME });
  if (!sendOrSay({ op: 'create', name: state.roomName, ...GAME, disc_fp: state.romFp, max_slots: M.seats, match_caps: caps, display_name: myName() })) {
    state.quickStart = false;
  }
};
$('create-form').addEventListener('submit', (e) => {
  if (e.submitter?.value !== 'ok') return;
  const f = e.target;
  const mode = wireMode(f);
  const M = MODES[mode];
  const seats = M.control === 'lock' ? Math.max(2, Math.min(Number(f.seats.value) || 2, M.seats)) : M.seats;
  state.roomName = `${f.title.value.trim().slice(0, 40)} [${mode}]`;
  const nhl94 = { mode, format: M.format, control: M.control, seats };
  nhl94.timing = f.timing.value === 'original' ? 'original' : 'smooth';
  nhl94.rosters = rosterSet({ rosters: f.rosters.value });
  // A custom ROM: the room names it (the server and every member check the SHA-256), and plays its own rosters.
  const cr = createRom();
  if (cr) {
    if (!modeAllowed(mode, cr.profile.avail)) { notice(`${cr.name} doesn’t work with that mode.`); return; }
    nhl94.rom = { sha: cr.sha, name: cr.name, size: cr.profile.size, teams: cr.profile.teams };
    nhl94.rosters = 'original';
  } else if (!state.rom) { notice('Add your game file first (step 1).'); return; }
  if (M.control === 'lock') {
    nhl94.roles = PRESET[M.format].slice(0, seats);
    nhl94.builds = nhl94.roles.map(() => '--');
    nhl94.picks = f.picks.value === 'team' || cr ? 'team' : 'any';
  }
  const caps = { v: 1, relay_via: 'server', nhl94 };
  // Local players (more people at a member's computer): up to three, in any room with more than two
  // seats. In a closed 1 vs 1 they would take the seat of the second computer that a match needs.
  if (seats > 2) caps.local_players = Math.min(LOCAL_MAX, seats - 1);
  // Who runs the match authority: this server (no player's connection or tab
  // can stall the room) or the creator's own browser.
  if (state.serverHost) caps.host = f.host.value === 'server' ? 'server' : 'player';
  // Direct connections: only when a player's browser hosts the match.
  if (f.p2p.checked && caps.host !== 'server') caps.p2p = 1;
  send({ op: 'hello', display_name: myName(), ...GAME });
  sendOrSay({
    op: 'create', name: state.roomName, ...GAME, disc_fp: cr ? cr.sha : state.romFp,
    max_slots: seats, password: f.password.value || undefined, match_caps: caps, display_name: myName(),
  });
});

// ── the room's custom ROM (docs/CUSTOM_ROMS_PLAN.md §2.5) ────────────────────
// A room on a custom ROM names it in its caps (launch_env.js customRom); every member joined with its
// SHA-256 as the disc fingerprint. The leader's browser uploads it once (rom_ticket "upload", PUT /rom);
// a member without it downloads it (rom_ticket "download", GET /rom), checks the SHA-256 and keeps it
// (rom.js keepRom). Until then the member can't be ready, and the leader can't start until the upload is in.
// phase: 'load' (from this browser's library), 'get' (downloading), 'put' (uploading), 'ready', 'error'.
const ROM_ASK_WAIT = 10000;   // no answer to a rom_ticket ask in this long: ask again
const ROM_RETRIES = 12;        // transient failures in a row before the page stops and offers "Try again"
// What a server answer means for the player: the words, and whether asking again may help.
// (Codes: rom_cache.rs and handle_rom_ticket in recomp-net-server; HTTP statuses from nginx.)
function romErrorText(code) {
  const busy = ['the server is busy', true];
  const T = {
    rom_off: ['this server doesn’t take custom ROMs right now. Leave and create the room with the original game', false],
    busy, cache_full: busy, 429: busy, 503: busy,
    bad_ticket: ['the server’s go-ahead ran out', true], 403: ['the server’s go-ahead ran out', true],
    timeout: ['it was too slow to arrive', true], 408: ['it was too slow to arrive', true],
    rom_missing: ['the file is no longer on the server. Ask the leader to leave and create the room again', false],
    404: ['the file is no longer on the server. Ask the leader to leave and create the room again', false],
    bad_size: ['the server refused the file (it isn’t a valid NHL ’94 ROM)', false],
    not_a_rom: ['the server refused the file (it isn’t a valid NHL ’94 ROM)', false],
    sha_mismatch: ['the file changed on the way', true],
    too_big: ['the server refused the file (it is too big)', false], 413: ['the server refused the file (it is too big)', false],
    original_rom: ['that is the original NHL ’94, which every player brings: create the room with “NHL ’94 (original)”', false],
    rom_quota: ['the server already keeps as many ROMs from your address as it allows. Close your other custom ROM rooms, then try again', false],
    network: ['the connection dropped', true],
    noanswer: ['the server didn’t answer', true],
    damaged: ['the file that arrived isn’t the room’s ROM (it was damaged on the way)', true],
  };
  if (T[code]) return T[code];
  if (Number(code) >= 500) return ['a server error', true];
  return [`something went wrong (code ${code}). Leave and join the room again`, false];
}
function syncRoomRom() {
  const meta = state.lobby ? customRom(roomCaps()) : null;
  if (!meta) { if (state.roomRom) clearTimeout(state.roomRom.timer); state.roomRom = null; return; }
  const r = state.roomRom;
  if (r && r.sha === meta.sha) {
    // A new leader (the lead moved to this player) sends it: the server answers "have" when this room's is there.
    if (r.bytes && isLeader() && !r.uploaded && r.phase === 'ready') romAsk(r);
    return;
  }
  if (r) clearTimeout(r.timer);
  state.roomRom = { sha: meta.sha, name: meta.name || 'Custom ROM', size: meta.size || 0, bytes: null, phase: 'load',
                    error: '', note: '', retry: 0, waiting: false, uploaded: false, timer: 0, asked: 0 };
  const mine = state.roomRom;
  romBytes(meta.sha).then((b) => {
    if (state.roomRom !== mine) return;
    if (b) { mine.bytes = b; mine.phase = 'ready'; syncY(); }
    romAsk(mine);
  }).catch((e) => { console.warn('nhl94: IndexedDB:', e); if (state.roomRom === mine) romAsk(mine); });
}
// Ask the server for what this page still needs: to send the ROM (the leader, until this room's upload is
// in) or to get it (a member without it). Nothing when neither.
function romAsk(r) {
  if (state.roomRom !== r || !state.lobby) return;
  clearTimeout(r.timer);
  const want = !r.bytes ? 'download' : isLeader() && !r.uploaded ? 'upload' : '';
  if (!want) { r.phase = 'ready'; renderRoomControl(); return; }
  r.phase = want === 'upload' ? 'put' : 'get';
  r.asked = Date.now();
  const asked = r.asked;
  send({ op: 'rom_ticket', want });
  // An older server (unknown_op), the rate limiter or a lost reply: ask again rather than wait forever.
  r.timer = setTimeout(() => { if (state.roomRom === r && r.asked === asked) romFailed(r, 'noanswer'); }, ROM_ASK_WAIT);
  renderRoomControl();
}
// A failure: try again by itself (with a growing pause) when that may help, else stop with "Try again".
function romFailed(r, code) {
  if (state.roomRom !== r) return;
  clearTimeout(r.timer);
  r.asked = 0;
  const [text, again] = romErrorText(code);
  if (again && ++r.retry <= ROM_RETRIES) {
    r.note = text;
    r.timer = setTimeout(() => romAsk(r), Math.min(30000, 2000 * 2 ** Math.min(r.retry - 1, 4)));
  } else {
    r.phase = 'error';
    r.error = text;
  }
  renderRoomControl();
}
$('rom-retry').onclick = () => {
  const r = state.roomRom;
  if (!r) return;
  r.retry = 0; r.error = ''; r.note = '';
  romAsk(r);
};
async function onRomTicket(m) {
  const r = state.roomRom;
  if (!r || !state.lobby || !r.asked) return;
  clearTimeout(r.timer);
  r.asked = 0;
  if (!m.ok) {
    if (m.error === 'rom_pending' && m.want === 'download') {
      // The leader's upload isn't in yet: keep asking while the room names this ROM.
      r.waiting = true;
      r.timer = setTimeout(() => romAsk(r), 3000);
      renderRoomControl();
      return;
    }
    if (m.want === 'upload' && m.error === 'not_host') { r.phase = 'ready'; renderRoomControl(); return; }   // not the leader any more
    romFailed(r, m.error);
    return;
  }
  if (m.sha !== r.sha) return;
  r.waiting = false;
  const url = `${HTTP_BASE}${m.path || '/rom'}?t=${encodeURIComponent(m.ticket || '')}`;
  let res;
  try {
    if (m.want === 'upload') {
      if (!m.have) {
        res = await fetch(url, { method: 'PUT', body: r.bytes, headers: { 'Content-Type': 'application/octet-stream' } });
        const j = await res.json().catch(() => ({}));
        if (!res.ok || !j.ok) { romFailed(r, j.error || res.status); return; }
      }
      r.uploaded = true;
    } else {
      res = await fetch(url, { cache: 'no-store' });
      if (!res.ok) { const j = await res.json().catch(() => ({})); romFailed(r, j.error || res.status); return; }
      const bytes = new Uint8Array(await res.arrayBuffer());
      if (state.roomRom !== r) return;
      if (await sha256Hex(bytes) !== r.sha) { romFailed(r, 'damaged'); return; }
      r.bytes = bytes;
      syncY();
      // Kept in this browser for next time; the match runs from these bytes either way.
      keepRom(bytes, r.name, r.sha).then((got) => {
        if (got.error) console.warn('nhl94: the room’s ROM was not kept:', got.error);
        else romUi.refresh();
      }).catch((e) => console.warn('nhl94: the room’s ROM was not kept:', e));
    }
  } catch (e) {
    console.warn('nhl94: ROM transfer:', e);
    romFailed(r, 'network');
    return;
  }
  if (state.roomRom !== r) return;
  r.retry = 0; r.note = ''; r.error = '';
  r.phase = 'ready';
  // A member who became the leader while downloading: the server answers "have" (nothing moves).
  if (isLeader() && !r.uploaded) { romAsk(r); return; }
  renderRoomControl();
}
// Why this page can't play the room's ROM yet ('' when it can, or the room plays the original).
function romProblem() {
  const r = state.roomRom;
  if (!r) return '';
  const lead = isLeader();
  if (r.phase === 'error') return lead && r.bytes ? `Couldn’t send ${r.name} to the server: ${r.error}. Start needs it there.`
    : `Couldn’t download ${r.name}: ${r.error}.`;
  const again = r.note ? ` (${r.note}; trying again…)` : '';
  if (!r.bytes) {
    if (r.waiting) return `Waiting for ${leaderName()} to send ${r.name} to the server…${again}`;
    return `Downloading ${r.name}${r.size ? ` (${sizeText(r.size)})` : ''}…${again}`;
  }
  if (lead && !r.uploaded) return `Sending ${r.name} to the server…${again}`;
  return '';
}

// ── waiting room ────────────────────────────────────────────────────────────
// A room's nhl94 caps: mode / format / control, and for Position lock `roles`
// (the position of each seat), `builds` (each seat's player pick: a roster
// token, "--" for the team default) and `picks` ("any"; "team" = the host has
// every seat play its team default; a room without it allows picks). The
// host owns them: guests send their picks (SIG_PICKS) and position requests
// (SIG_ROLE), the host folds them in with set_match_caps, and every seat
// launches from the same caps.
function roomCaps(src) {
  return normCaps(src || (state.lobby && state.lobby.match_caps && state.lobby.match_caps.nhl94));
}
const isGoalieRole = (r) => /:G$/.test(r || '');
// The room's rosters (ROSTERS key): the host's own copy can be ahead of the
// last lobby_update.
function roomSet() {
  return rosterSet(isLeader() && state.hostCaps ? state.hostCaps : roomCaps());
}
// The roster the room's picks name: the cartridge's own, or the room's pack
// once loaded (null until then, or when it can't be had).
function roomRoster() {
  if (customRom(isLeader() && state.hostCaps ? state.hostCaps : roomCaps())) return null;   // picks need the original's rosters
  const id = ROSTERS[roomSet()].pack;
  if (!id) return state.roster;
  const p = ensurePack(id);
  return p.roster || null;
}
// The room's pack (picker.js loadRosterPack), with its state for rendering:
// { loading } until it settles, then { bytes, roster } or { error }.
function ensurePack(id) {
  let p = state.packs.get(id);
  if (p) return p;
  p = { loading: true };
  state.packs.set(id, p);
  p.ready = loadRosterPack(id).then((r) => {
    Object.assign(p, r, { loading: false });
    if (state.lobby && !state.launched) { renderRoom(); renderRoomControl(); syncRoom(); }
    return p;
  });
  return p;
}
// Why this page can't play the room's rosters yet ('' when it can).
function rosterProblem() {
  const id = ROSTERS[roomSet()].pack;
  if (!id) return '';
  const p = ensurePack(id);
  return p.loading ? 'Loading the room’s rosters…' : p.error ? `Can’t load the room’s rosters (${p.error}).` : '';
}
const isLeader = () => !!state.lobby && state.lobby.host_player_id === state.playerId;
function seatCount() {
  const l = state.lobby;
  return Math.max(l.max_slots || 0, (l.slots || []).length);
}
function slotOf(pid) {
  return ((state.lobby && state.lobby.slots) || []).findIndex((s) => s && s.player_id === pid);
}
const humans = () => ((state.lobby && state.lobby.slots) || []).filter((s) => s && s.player_id);
// Seats are not computers: a local player (local_of) shares its owner's computer, connection and ready.
// "Who must be ready", "who do I connect to" (direct connections, path badges), the room's capacity
// budget and the Start rule count computers; the seat table, "full" and seat moves count seats.
const computers = () => humans().filter((s) => !isLocalRow(s));
const computerSlots = (slots) => (slots || []).map((s) => (isLocalRow(s) ? null : s));
const seatOpen = (i) => { const s = ((state.lobby && state.lobby.slots) || [])[i]; return !(s && s.player_id); };
// The people at this computer as lobby seats, in person order: mine, then my local players in seat order.
// The controls cards, the pads, the ports at launch and the stored picks all follow this order.
const myPeople = () => (state.lobby ? peopleSeats(state.lobby, state.playerId) : []);
const myLocalSeats = () => myPeople().slice(1);
// How many local players each member may add (the room's match_caps.local_players, 0..3).
const localLimit = () => Math.max(0, Math.min(LOCAL_MAX, Math.floor(Number(((state.lobby || {}).match_caps || {}).local_players) || 0)));
// The room takes local players (the leader's browser creates it with match_caps.local_players) and
// this server knows the ops.
const localAllowed = () => {
  const l = state.lobby;
  return !!l && !state.noLocal && !state.launched && !l.playing && localLimit() >= 1 && slotOf(state.playerId) >= 0;
};
// A player-hosted room's match runs in its leader's browser, which must hold seat 1: a local player can't.
const localSeatOk = (to) => to >= 0 && to < seatCount() && seatOpen(to) && (serverHosted() || to !== 0);
const canAddLocal = (to) => localAllowed() && myLocalSeats().length < localLimit() && localSeatOk(to);
const firstOpenSeat = () => { for (let i = 0; i < seatCount(); i++) if (localSeatOk(i)) return i; return -1; };
// Classic: one of my local players may move to another open seat (Position lock moves by position).
const canMoveLocal = (from, to) => localAllowed() && roomCaps().control !== 'lock' && myLocalSeats().includes(from) && to !== from && localSeatOk(to);
function localOp(o) {
  state.localReq = { at: Date.now() };
  sendOrSay(o);
}
// Where the leader plays in a player-hosted Classic 4 room (caps.lead_place; the leader's own copy can be ahead of
// the last lobby_update) and the pad a lobby seat is (launch_env.js placeOf).
function effLead() {
  const l = state.lobby;
  const mc = l.match_caps || {};
  return leadPlace({ ...mc, nhl94: isLeader() && state.hostCaps ? state.hostCaps : mc.nhl94 }, launchSeats(l));
}
// A seat's label in a Classic room: its pad ("Home – pad 3"), else just a seat number.
function padLabel(i) {
  if (roomCaps().control !== 'classic4') return `Pad ${i + 1}`;
  const p = placeOf(i, effLead());
  return CLASSIC4_SEATS[p] || `Pad ${p + 1}`;
}

// The lobby seats in the order the table lists them: Classic 4 by pad (a leader on another pad
// changes which lobby seat is pad 1), every other mode by seat.
function seatOrder() {
  const lead = roomCaps().control === 'classic4' ? effLead() : 0;
  return Array.from({ length: seatCount() }, (_, p) => placeOf(p, lead));
}
// Classic: "Move…" on one of my local players' rows, listing the open seats (one select per row, so it is
// clear which person moves).
function moveSelect(s, i) {
  const open = seatOrder().filter((j) => canMoveLocal(i, j));
  if (!open.length) return null;
  const sel = document.createElement('select');
  sel.dataset.act = `move:${s.player_id}`;
  sel.setAttribute('aria-label', `Move ${youName(myLocalSeats().indexOf(i) + 1)} to another seat`);
  sel.append(new Option('Move…', ''));
  for (const j of open) sel.append(new Option(padLabel(j), String(j)));
  sel.onchange = () => {
    const to = sel.value === '' ? -1 : Number(sel.value), from = slotOf(s.player_id);
    sel.value = '';
    if (to >= 0 && from >= 0) localOp({ op: 'seat_move', slot: from, to_slot: to });
  };
  return sel;
}
// A person at my computer: "You", then "Player 2"… (a local player's lobby name is "<my name>'s guest").
const youName = (k) => (k === 0 ? 'You' : `Player ${k + 1}`);
const GUEST_NAME = /’s guest( \(\d+\))?$|'s guest( \(\d+\))?$/;
// Who has no controller: one line by Ready / Start (each person's card says it too).
function showLocalWarn() {
  const people = myPeople();
  const line = people.length > 1 ? noControllerLine(people.map((_, k) => youName(k)), controls.launch().missing, roomCaps().control === 'lock') : '';
  $('local-warn').hidden = !line;
  $('local-warn').textContent = line;
}
// The room's custom ROM gives the 6-button Y a job: the controls show the Y row (keys.js setY).
function syncY() {
  const r = state.lobby && state.roomRom;
  if (r && r.bytes && r.sixY === undefined) r.sixY = sixButtonY(r.bytes);
  controls.setY(!!(r && r.sixY));
}
function renderRoom() {
  const l = state.lobby;
  syncY();
  if (!l) return;
  const [title] = splitTitle(l.name || $('room-title').textContent);
  if (l.name) $('room-title').textContent = title;
  const c = roomCaps();
  const lock = c.control === 'lock';
  const c4 = c.control === 'classic4';
  const lead = effLead();
  const n = seatCount();
  const slots = l.slots || [];
  const roles = lock ? seatRoles(c, n) : [];
  const builds = c.builds || [];
  $('room-view').classList.toggle('classic', !lock);
  $('room-help').textContent = CONTROL_HELP[c.control]
    + (lock && c.format === '4v4' ? ' In 4 vs 4 each team has a goalie, a center, a left wing and a left D.' : '')
    + (smoothOn(c) ? ' Game speed: smooth (no slowdown).' : ' Game speed: original (slows down like the console).')
    + (localAllowed() ? ` You can seat up to ${plural(localLimit(), 'more person', 'more people')} at your computer: use “Add local player”`
      + `${lock ? '' : ' on an open seat'}. A match still needs two computers.` : '');
  const isHost = isLeader();
  // The people at this computer (me, then my local players in seat order): their cards, in the order the game will use.
  const people = myPeople();
  const where = (i) => (lock ? seatName(roles[i]) : c4 ? padLabel(i).replace(/ \(.*\)$/, '') : `Seat ${i + 1}`);
  $('local-box').hidden = !(localAllowed() || people.length > 1);
  $('add-local').hidden = !lock || !localAllowed();   // Classic adds on an open seat
  $('add-local').disabled = !canAddLocal(firstOpenSeat());
  const more = localLimit() - (people.length - 1);
  $('local-text').textContent = (more > 0 ? `You can add ${plural(more, 'more person', 'more people')} at this computer, each on a gamepad or the keyboard.`
    : 'That is the most people you can add at this computer.')
    + (lock && people.length > 1 ? ' You all share one view of the ice that follows the puck; your team attacks up the screen.' : '')
    + (lock ? '' : ' Use “Add local player” on an open seat in the table.');
  // On my own computer people are "You" and "Player 2"…; their lobby names ("Amy's guest") only when they say more.
  controls.setPeople(people.map((i, k) => {
    const s = slots[i], lobbyName = k && s && !GUEST_NAME.test(s.display_name) ? s.display_name : '';
    return { name: youName(k), sub: where(i), lobby: lobbyName, action: k && s && !l.playing ? {
      label: 'Remove', act: `remove:${s.player_id}`,
      title: `Remove ${youName(k)}, your local player in seat ${(c4 ? placeOf(i, lead) : i) + 1}, from the room`,
      onClick: () => { const j = slotOf(s.player_id); if (j >= 0) localOp({ op: 'local_remove', slot: j }); },
    } : null };
  }), { rich: localAllowed() });
  showLocalWarn();
  // The host's own copy can be ahead of the last lobby_update.
  const allow = picksAllowed(isHost && state.hostCaps ? state.hostCaps : c);
  // Player picks: the host's setting; the others see what it is.
  $('picks-sel').closest('label').hidden = !isHost;
  $('picks-sel').value = allow ? 'any' : 'team';
  $('picks-text').textContent = isHost
    ? (allow ? '' : 'Everyone plays as their team’s own first-line player.')
    : allow ? 'Player picks: any player in the room’s rosters.' : 'Player picks: off (team defaults).';
  // Rosters: the host's setting; the others see which set it is.
  const set = roomSet();
  const cr = customRom(c);
  $('rosters-sel').closest('label').hidden = !isHost || !!cr;
  $('rosters-sel').value = set;
  $('rosters-text').textContent = cr ? `Rosters: ${cr.name}’s own.`
    : (isHost ? '' : `Rosters: ${ROSTERS[set].name}. `) + rosterProblem();
  $('picks-sel').closest('label').hidden = !isHost || !!cr;
  if (cr) $('picks-text').textContent = 'Player picks: off (custom ROMs use their own rosters).';
  const tb = $('seats').querySelector('tbody');
  // The table is rebuilt on every change: keep the focus on the same button.
  const focusAct = document.activeElement && tb.contains(document.activeElement) ? document.activeElement.dataset.act : null;
  tb.textContent = '';
  let mine = null;
  for (const i of seatOrder()) {
    const s = slots[i] || null;
    const human = !!(s && s.player_id);
    const me = human && s.player_id === state.playerId;
    const local = human && isLocalRow(s);
    const person = people.indexOf(i);   // 0 = me, then my local players; -1 = somebody else's
    const mineLocal = local && s.local_of === state.playerId;
    const owner = local ? humans().find((x) => x.player_id === s.local_of) : null;
    const label = padLabel(i);
    const here = person >= 0 && people.length > 1;   // one of the people at this computer (colour dot, "Player 2")
    const shown = (j) => { const k = people.indexOf(j); return k >= 0 && people.length > 1 ? youName(k) : slots[j].display_name; };
    const tr = document.createElement('tr');
    const pos = td(lock ? seatName(roles[i]) : label);
    const plays = td('');
    plays.className = 'lockcol';
    if (lock && person >= 0) {
      // Your position (or your local player's): any one a human doesn't hold (a CPU seat's is swapped with theirs).
      const sel = document.createElement('select');
      sel.dataset.act = `role:${person}`;
      sel.setAttribute('aria-label', person === 0 ? 'Your position' : `${shown(i)}’s position`);
      for (const r of PRESET[c.format]) {
        const j = roles.indexOf(r);
        const taken = j >= 0 && j !== i && slots[j] && slots[j].player_id;
        const o = new Option(seatName(r) + (taken ? ` (${shown(j)})` : ''), r, false, r === roles[i]);
        o.disabled = !!taken;
        sel.append(o);
      }
      sel.onchange = () => requestRole(sel.value, slotOf(s.player_id));
      pos.textContent = '';
      pos.append(sel);
      const g = isGoalieRole(roles[i]);
      const tok = myPicks(person)[g ? 'G' : 'S'];
      if (!allow) {
        plays.textContent = 'Team default';
      } else {
        const b = document.createElement('button');
        b.type = 'button';
        b.className = 'secondary';
        b.dataset.act = `pick:${person}`;
        b.textContent = `${(validPick(tok, g) && pickName(tok)) || 'Team default'} ▾`;
        b.setAttribute('aria-label', `${person === 0 ? 'Your' : `${shown(i)}’s`} ${g ? 'goalie' : 'skater'}: ${b.textContent.slice(0, -2)}`);
        b.disabled = !roomRoster();
        b.title = roomRoster() ? `Choose the ${g ? 'goalie' : 'skater'} ${person === 0 ? 'you play' : `${shown(i)} plays`} as`
          : rosterProblem() || 'Player picks need the NHL ’94 (USA) rosters in your game file';
        b.onclick = () => { pickPerson = person; picker.open(g); };
        plays.append(b);
      }
    } else if (lock) {
      plays.textContent = human ? ((allow && pickName(builds[i])) || 'Team default') : '';
    }
    const leaderSeat = human && s.player_id === l.host_player_id;
    // The leader's Start is their ready, and their local players'.
    const isReady = human && (s.ready || leaderSeat || (local && s.local_of === l.host_player_id));
    const ready = td(human ? (isReady ? '✓ ready' : 'not yet') : '');
    if (isReady) ready.className = 'ok';
    const who = td(human ? (here ? '' : s.display_name) : lock || c4 ? 'CPU (open)' : 'open');
    if (here) {   // the colour is the person's star and name tag in the game
      const nm = document.createElement('span');
      nm.textContent = youName(person);
      who.append(personDot(person), nm);
      who.title = person ? 'Another person at your computer. They share its connection and ready.' : 'You';
    } else if (local) {
      const b = tagEl(`local, with ${owner ? owner.display_name : 'a player'}`);
      b.title = 'Another person at that computer. They share its connection and ready.';
      who.append(b);
    }
    // Classic 4: taking a seat chooses a team (the leader moves you; seats are only ever moved into empty ones).
    // The leader of a room its browser hosts takes a pad too (caps.lead_place).
    if (!human && c4 && canTakeSeat(i)) {
      who.append(' ', actBtn('Take seat', `Move to this seat: ${label}`, `take:${i}`, () => requestSeat(i)));
    }
    // Another person at your computer: put them in this open seat (Position lock: the Add button above).
    if (!human && !lock && canAddLocal(i)) {
      who.append(' ', actBtn('Add local player', `Seat another person at your computer in this seat: ${label}`,
        `add:${i}`, () => localOp({ op: 'local_add', to_slot: i })));
    }
    if (leaderSeat) {
      const b = tagEl('leader');
      b.className = 'badge';
      b.title = 'The room’s leader sets it up and starts the match';
      who.append(b);
    }
    // The leader's tools for another player: hand over the room, or remove them.
    const act = td('');
    act.className = 'act';
    if (mineLocal && !l.playing) {
      const mv = lock ? null : moveSelect(s, i);
      if (mv) act.append(mv, ' ');   // (Remove is on the person's card in the Players panel)
    } else if (isHost && human && !me && !l.playing) {
      const pid = s.player_id, name = s.display_name;
      const withLocal = !local ? humans().filter((x) => isLocalRow(x) && x.local_of === pid) : [];
      // A local player is no computer to hand the room to; removing any seat removes the computer.
      if (l.lead_movable && !local) act.append(seatButton('Make leader', `Hand the room to ${name}?`, 'Make leader',
        () => send({ op: 'transfer_host', to_player_id: pid })));
      act.append(seatButton('Remove', local ? `Remove ${name} and ${owner ? owner.display_name : 'their computer'} from the room?`
        : `Remove ${name} from the room?`, 'Remove', () => {
        // Kick by the seat the player holds now (it may have changed while asking).
        const j = slotOf(pid);
        if (j >= 0) send({ op: 'kick', slot: j });
      }, local ? `${name} is at ${owner ? owner.display_name : 'another player'}’s computer, so everyone at that computer goes. They can join it again in a couple of minutes.`
        : withLocal.length ? `${withLocal.map((x) => x.display_name).join(', ')} ${withLocal.length > 1 ? 'are' : 'is'} at their computer and go${withLocal.length > 1 ? '' : 'es'} too. They can join it again in a couple of minutes.`
          : 'They can join it again in a couple of minutes.'));
    }
    if (human && !local && p2pActive() && !leaderSeat) {
      const sp = document.createElement('span');
      sp.className = 'badge muted path';
      sp.dataset.pid = s.player_id;
      who.append(sp);
    }
    tr.append(td(String((c4 ? placeOf(i, lead) : i) + 1)), pos, who, plays, ready, act);
    tr.setAttribute('aria-label', `Seat ${(c4 ? placeOf(i, lead) : i) + 1}: ${human ? (here ? youName(person) : s.display_name) : 'open'}`);
    if (person >= 0) tr.className = 'mine';
    if (me) mine = s;
    tb.append(tr);
  }
  if (focusAct && !tb.contains(document.activeElement)) {
    const el = tb.querySelector(`[data-act="${focusAct}"]`) || tb.querySelector('[data-act^="remove:"]') || tb.querySelector('button');
    if (el) el.focus();
  }
  renderPaths();
  renderRoomControl();
}
// A button in the seat table; `act` names it so the focus survives the table being rebuilt.
function actBtn(label, title, act, fn) {
  const b = document.createElement('button');
  b.type = 'button';
  b.className = 'secondary';
  b.textContent = label;
  b.title = title;
  b.dataset.act = act;
  b.setAttribute('aria-label', title);
  b.onclick = fn;
  return b;
}
function seatButton(label, question, ok, act, text = '') {
  const b = document.createElement('button');
  b.type = 'button';
  b.textContent = label;
  // Still the leader once the question is answered (a kick or a closed room may come first).
  b.onclick = async () => { if (await showDialog({ title: question, text, ok, cancel: 'Cancel', danger: ok === 'Remove' }) && isLeader()) act(); };
  return b;
}

// ── server capacity, match host and room lead ───────────────────────────────
// The server budgets running matches by CPU and memory (lobby_list.capacity,
// pushed every second): server_max / player_max are the most players a new
// match could start with now, hosted by the server / by a room's leader.
// server_max_rom: the same for a custom ROM room (its server authority costs more).
// Waiting rooms cost nothing; only Start is checked, so these are live hints.
const capMax = (kind, rom = false) => {
  const c = state.capacity;
  if (!c) return 99;
  if (kind !== 'server') return Math.min(12, c.player_max);
  if (!state.serverHost) return 0;
  return Math.min(12, rom && c.server_max_rom !== undefined ? c.server_max_rom : c.server_max);
};
const fits = (kind, n, rom = false) => capMax(kind, rom) >= Math.max(2, n);
// Why the server can't host more: for a custom ROM room, the custom-ROM reason.
const serverWhy = (rom) => {
  const c = state.capacity || {};
  return rom && c.server_max_rom !== undefined ? c.server_why_rom : c.server_why;
};
const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;
function renderServerStatus() {
  const c = state.capacity;
  const el = $('server-status');
  if (!c) { el.textContent = ''; return; }
  const srv = capMax('server'), ply = capMax('player');
  const best = Math.max(state.serverHost ? srv : 0, ply);
  let t, cls = 'ok';
  if (best >= 12) t = 'Server: plenty of space for new matches.';
  else if (best >= 2) { t = `Server: busy. New matches of up to ${best} players can start now.`; cls = 'warn'; }
  else { t = 'Server: full right now. You can still create a room; it can start as soon as a match ends.'; cls = 'warn'; }
  el.textContent = t;
  el.title = `${plural(c.running, 'match', 'matches')} running, load ${c.load_pct}%`;
  el.className = `hint ${cls}`;
}
// Create dialog: what the chosen host means right now.
function renderHostStatus() {
  const f = $('create-form');
  const el = $('host-status');
  if (!state.serverHost || !state.capacity) { el.textContent = ''; return; }
  const n = Number(f.seats.value) || MODES[wireMode(f)].seats;
  let t = '';
  if (f.host.value === 'server' && !fits('server', n, !!createRom())) {
    t = 'The server is busy right now. You can still create the room: at Start it hosts the match if it has space '
      + 'by then, otherwise you can host it from your browser or wait.';
  } else if (f.host.value !== 'server' && !fits('player', n)) {
    t = 'The server is full right now: you can create the room, and Start works as soon as there is space.';
  }
  el.textContent = t;
  el.classList.toggle('warn', !!t);
}
const serverHosted = () => ((state.lobby && state.lobby.match_caps) || {}).host === 'server';
function leaderName() {
  const l = state.lobby;
  const s = (l.slots || []).find((x) => x && x.player_id === l.host_player_id);
  return s ? s.display_name : 'the leader';
}
// Everything in the room that follows the server's capacity or the clock:
// redrawn on each lobby_update and each (1 Hz) room list, without touching the
// seat table (its selects would close under the pointer).
function renderRoomControl() {
  const l = state.lobby;
  if (!l || state.launched) return;
  const isHost = isLeader();
  const n = computers().length + (l.spectator_count || 0);   // the capacity budget counts computers
  const srv = serverHosted();
  const c = roomCaps();
  $('room-format').textContent = [
    modeTitle(c.mode), c.control === 'lock' ? 'one position each' : c.control === 'classic4' ? 'two per team, CPU fills empty seats' : 'each player runs a team',
    smoothOn(c) ? 'smooth speed' : 'original speed',
    customRom(c) ? `custom ROM: ${customRom(c).name}` : `${ROSTERS[rosterSet(c)].name} rosters`,
    srv ? 'hosted by the server' : `hosted by ${isHost ? 'your' : `${leaderName()}’s`} browser`,
  ].join(' · ');
  // Seats are the scarce thing: local players take one each.
  const taken = humans().length, total = seatCount(), locals = taken - computers().length;
  $('room-seats').textContent = `${taken} of ${plural(total, 'seat', 'seats')} taken${locals ? ` (${locals} local)` : ''}, `
    + `${total - taken} more can join${localAllowed() ? '; a local player takes a seat too' : ''}.`;
  // Match host: the leader chooses (when this server can host at all).
  $('host-pick').hidden = !isHost || !state.serverHost;
  $('host-sel').value = srv ? 'server' : 'player';
  $('host-text').textContent = isHost && state.serverHost ? ''
    : srv ? 'Match host: this server.' : `Match host: ${isHost ? 'your' : `${leaderName()}’s`} browser.`;
  let note = srv
    ? 'The server hosts the match: it goes on if anyone leaves.'
    : `${isHost ? 'Your' : `${leaderName()}’s`} browser hosts the match: if ${isHost ? 'you leave' : 'they leave'} `
      + `or ${isHost ? 'your' : 'their'} connection drops, the match ends for everyone.`;
  let busy = '', startable = true;
  // One computer in a room this server hosts: the match can start against the CPU (the server is the
  // other peer), and whoever joins meanwhile waits in a free seat for the next match.
  const solo = srv && !!state.serverHost && computers().filter((s) => s.player_id !== l.host_player_id).length < 1;
  if (state.capacity && !l.playing) {
    if (solo && !fits('server', n, !!customRom(c))) {
      startable = false;
      busy = isHost ? 'The server is busy right now: play on this computer, or wait a moment.'
        : 'The server is busy: the match can start when another one ends.';
    } else if (srv && !fits('server', n, !!customRom(c))) {
      if (fits('player', n)) {
        busy = isHost ? 'The server is busy: at Start you can host from your browser instead, or wait.'
          : 'The server is busy: the leader can wait or host from their browser.';
      } else {
        startable = false;
        busy = 'The server is full: the match can start when another one ends.';
      }
    } else if (!srv && !fits('player', n)) {
      startable = false;
      busy = 'The server is full: the match can start when another one ends.';
    }
  }
  // Every seat loads the room's rosters before its game starts.
  const packErr = rosterProblem();
  if (packErr && !l.playing) {
    if (isHost) startable = false;
    busy = busy || packErr;
  }
  // A custom ROM room: this browser needs the ROM (a member) or has to have sent it (the leader).
  const romErr = romProblem();
  if (romErr && !l.playing) {
    if (isHost) startable = false;
    busy = romErr + (busy ? ` ${busy}` : '');
  }
  $('host-note').textContent = note;
  renderP2p(isHost);
  renderLead(isHost);
  // Ready: the leader's Start counts as their own ready.
  const me = (l.slots || []).find((s) => s && s.player_id === state.playerId);
  const others = computers().filter((s) => s.player_id !== l.host_player_id);
  const waiting = others.filter((s) => !s.ready).length;
  // A match is on (the leader playing the CPU): a joiner waits for the next one, which needs no Ready.
  $('ready').hidden = isHost || !!l.playing;
  $('ready').setAttribute('aria-pressed', String(!!(me && me.ready)));
  $('ready').textContent = me && me.ready ? '✓ Ready' : 'I’m ready';
  $('ready').disabled = !!romErr && !(me && me.ready);
  // The server clears ready on every join, move and kick: re-arm what the player chose, once this room's
  // ROM is here (as the Ready button would).
  if (me && state.wantReady && !me.ready && !isHost && !l.playing && !(state.roomRom && !state.roomRom.bytes)
      && Date.now() - (state.readySentAt || 0) > 1500) {
    state.readySentAt = Date.now();
    send({ op: 'set_ready', ready: true });
  }
  $('rom-retry').hidden = !(state.roomRom && state.roomRom.phase === 'error') || !!l.playing;
  $('start').hidden = !isHost;
  $('start').disabled = !((others.length >= 1 || solo) && waiting === 0 && startable);
  $('start').textContent = solo && others.length < 1 ? 'Start vs CPU' : 'Start match';
  // Only this computer in the room: a match needs a second one unless this server hosts it, so the
  // leader may play it offline instead (or when the server is too busy to host it).
  const alone = isHost && !l.playing && computers().length === 1 && (!solo || !startable);
  $('play-here').hidden = !alone;   // the room note beside it says what it does
  $('play-here').disabled = !!rosterProblem() || !!(state.roomRom && !state.roomRom.bytes);
  const err = state.roomError && state.roomError.until > Date.now() ? state.roomError.text : '';
  const el = $('room-note');
  el.className = `hint ${err ? 'err' : busy ? 'warn' : ''}`;
  // Waited through someone's match here: said again when the room becomes ours.
  if (!isHost && l.playing) state.wasWaiting = true;
  el.textContent = err || busy || (!isHost && l.playing
    ? `A match is on in this room, and you have a seat in the next one. If ${leaderName()} is playing the CPU alone, `
      + 'they get a button to start a new match with you. Otherwise the next match can start when this one ends.'
    : isHost && solo && others.length < 1 && state.wasWaiting
      ? 'You lead the room now. If the last leader ended their match to play you, they are back in a moment: '
        + 'press “Start match” then. You can also start against the CPU right away.'
    : isHost && solo && others.length < 1
      ? 'Start now against the CPU. The room stays open: when someone joins, you get a button to end your match and play them in a new one.'
    : isHost
    ? (others.length < 1 ? (humans().length > 1 ? 'A match needs a second computer. To play now with everyone here, use “Play on this computer” '
        + '(the same teams in Practice, offline: friends can’t join it).'
      : 'Waiting for someone to join: send them the invite link.')
      : waiting ? `Waiting for ${plural(waiting, 'player', 'players')} to be ready.`
        : 'Everyone is ready: start the match.')
    : me && me.ready ? `Waiting for ${leaderName()} to start the match.`
      : 'Press “I’m ready” when you are.');
}
// ── direct connections (direct.js) ──────────────────────────────────────────
// On in a player-hosted room whose leader (seat 0, the match host) chose it.
const p2pWanted = () => !!state.lobby && !serverHosted() && Number((state.lobby.match_caps || {}).p2p) === 1;
const p2pActive = () => p2pWanted() && slotOf(state.lobby.host_player_id) === 0;
// A guest's browser offers a direct connection (which shows the host its IP
// address) only after the guest ticked “Connect directly”; the leader chose it.
const p2pMine = () => p2pActive() && (isLeader() || !!state.p2pConsent);
function syncDirect() {
  const l = state.lobby;
  if (!l || state.launched) return;
  direct.sync({
    on: p2pMine(), lobbyId: l.lobby_id, me: state.playerId, hostId: l.host_player_id,
    seats: computerSlots(l.slots).map((s) => (s && s.player_id) || null),
  });
}
// The leader's switch, and what direct connections mean for everyone in the room.
function renderP2p(isHost) {
  const srv = serverHosted();
  $('p2p-box').hidden = $('p2p-help').hidden = srv;
  $('p2p-pick').hidden = !isHost || srv;
  $('p2p-sel').checked = p2pWanted();
  $('p2p-consent').hidden = isHost || srv || !p2pWanted();
  $('p2p-consent-sel').checked = !!state.p2pConsent;
  const el = $('p2p-status');
  el.hidden = !p2pWanted();
  if (!p2pWanted()) { $('p2p-text').textContent = srv ? '' : 'Direct connections: off.'; return; }
  $('p2p-text').textContent = isHost
    ? 'Direct connections (beta): on. Players who connect directly see your IP address, and you see theirs.'
    : 'The leader turned on direct connections (beta). Connecting directly shows the leader your IP address; without it you play through the server.';
  const guests = computers().filter((s) => s.player_id !== (state.lobby.host_player_id));
  const ok = guests.filter((s) => s.path === 'direct' && s.path_fresh !== false).length;
  el.className = `hint ${ok === guests.length && guests.length ? 'ok' : ''}`;
  if (!isHost && !state.p2pConsent) { el.className = 'hint'; el.textContent = 'You are not connected directly: your match goes through the server.'; return; }
  el.textContent = !guests.length ? 'Direct connections are on: they are set up as players join.'
    : ok === guests.length ? 'Everyone is connected directly: the match will not go through the server.'
      : `Direct connections: ${ok} of ${plural(guests.length, 'player', 'players')} connected. `
        + (isHost ? 'The match goes through the server unless all of them connect directly.' : 'Setting up…');
}
// Each guest's path in the seat table, updated in place (the table isn't rebuilt for it).
function renderPaths() {
  const l = state.lobby;
  if (!l) return;
  for (const el of document.querySelectorAll('#seats .path')) {
    const pid = el.dataset.pid;
    const s = (l.slots || []).find((x) => x && x.player_id === pid);
    let t = 'checking…', cls = 'badge muted path';
    const ms = (v) => (v == null ? '' : ` ${Math.round(v)} ms`);
    if (pid === state.playerId) {
      const m = direct.mine();
      if (m.path === 'direct') { t = `direct${ms(m.rtt)}`; cls = 'badge path'; }
      else if (m.path === 'fail') t = `via server${ms(m.relay)}`;
    } else if (s && s.path && s.path_fresh !== false) {
      if (s.path === 'direct') { t = `direct${ms(direct.info(pid).rtt)}`; cls = 'badge path'; }
      else t = 'via server';
    }
    el.textContent = t;
    el.className = cls;
    el.title = 'How this player reaches the host: straight from their browser, or through the server';
  }
}
$('p2p-consent-sel').addEventListener('change', (e) => {
  state.p2pConsent = e.target.checked;
  renderRoomControl();
  syncDirect();
});
$('p2p-sel').addEventListener('change', (e) => {
  const l = state.lobby;
  if (!isLeader() || serverHosted()) return;
  const caps = { ...(l.match_caps || {}) };
  delete caps.direct;
  if (e.target.checked) caps.p2p = 1; else delete caps.p2p;
  if (state.hostCaps) caps.nhl94 = state.hostCaps;
  state.lobby = { ...l, match_caps: caps };   // shown now; the update follows
  send({ op: 'set_match_caps', match_caps: caps });
  renderRoomControl();
  syncDirect();
});
// At Start: every guest has proven the direct path (a fresh "direct" in its seat
// row, and the channel is open here), and the host is in seat 0.
function directReady() {
  const l = state.lobby;
  if (!l || !isLeader() || !p2pActive()) return false;
  const guests = computers().filter((s) => s.player_id !== state.playerId);
  return guests.length > 0 && guests.every((s) => s.path === 'direct' && s.path_fresh !== false && direct.hasOpen(s.player_id));
}

// Lead requests: any player may ask to lead; the leader answers within the
// countdown, and no answer passes the lead (an away leader cannot hold a room).
// Shown only while a request runs, or (to the others) when the leader is idle.
function renderLead(isHost) {
  const l = state.lobby;
  const box = $('lead-box'), text = $('lead-text'), btns = $('lead-btns');
  const req = l.lead_request;
  const left = req ? Math.max(0, req.seconds_left - Math.floor((Date.now() - state.leadAt) / 1000)) : 0;
  const row = state.rows.find((r) => r.lobby_id === l.lobby_id);
  const idle = row ? row.leader_idle_s || 0 : 0;
  box.classList.toggle('ask', !!req);
  document.title = req && isHost ? "(!) Lead request – NHL '94 Online" : "NHL '94 Online";
  if (!l.lead_movable || l.playing || computers().length < 2 || (!req && (isHost || idle < 60))) { box.hidden = true; return; }
  box.hidden = false;
  // Redrawn every second for the countdown: the buttons are replaced only when
  // they change, so a click in progress is never lost to a fresh button.
  const want = [];
  const btn = (label, fn, cls = '') => want.push([label, fn, cls]);
  if (req && isHost) {
    text.textContent = `${req.name} asks to lead the room. With no answer in ${left} s, the lead passes to them.`;
    btn('Keep the lead', () => send({ op: 'lead_answer', accept: false }), 'secondary');
    btn(`Give the lead to ${req.name}`, () => send({ op: 'lead_answer', accept: true }));
  } else if (req) {
    text.textContent = req.player_id === state.playerId
      ? `You asked to lead the room. ${leaderName()} has ${left} s to answer; with no answer the lead passes to you.`
      : `${req.name} asked to lead the room (${left} s left for ${leaderName()} to answer).`;
  } else {
    text.textContent = `${leaderName()} (the leader) has been idle for ${Math.floor(idle / 60)} min.`;
    btn('Ask to lead the room', () => send({ op: 'lead_request' }), 'secondary');
  }
  const key = want.map(([label]) => label).join('\n');
  if (btns.dataset.key === key) return;
  btns.dataset.key = key;
  btns.textContent = '';
  for (const [label, fn, cls] of want) {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = cls;
    b.textContent = label;
    b.onclick = fn;
    btns.append(b);
  }
}
// The lead changed hands: the room's caps are the new leader's to keep now.
// In a room the leader hosts, the server moved the new leader into seat 0
// (the match hub's seat), swapping with seat 0's player or into the seat the
// old leader left: the new leader swaps the two seats' positions back, so
// nobody's position changes.
function onLeaderChange(prev) {
  state.hostCaps = null;
  state.hostCapsSent = '';
  const l = state.lobby;
  if (l.host_player_id === state.playerId) {
    // Keep everyone's player picks: seed them from the caps the room showed
    // (by the seats as they were) until each guest re-sends its own.
    const c = roomCaps();
    const roles = seatRoles(c, seatCount());
    (prev.slots || []).forEach((s, i) => {
      const tok = (c.builds || [])[i];
      if (!s || !s.player_id || !tok || tok === '--' || s.player_id === state.playerId || s.local_of === state.playerId) return;
      state.picks.set(s.player_id, isGoalieRole(roles[i]) ? { S: '--', G: tok } : { S: tok, G: '--' });
    });
    const was = (prev.slots || []).findIndex((s) => s && s.player_id === state.playerId);
    if (c.control === 'lock' && was > 0 && slotOf(state.playerId) === 0) {
      const r = [...roles];
      [r[0], r[was]] = [r[was], r[0]];
      state.hostCaps = { ...c, roles: r };
    }
  } else {
    state.picksSent.clear();   // the new leader gets them again (syncRoom)
  }
}
// The leader switches who hosts the match (the room shows it to everyone).
$('host-sel').addEventListener('change', (e) => setMatchHost(e.target.value));
function setMatchHost(host) {
  const l = state.lobby;
  if (!isLeader()) return null;
  const caps = { ...(l.match_caps || {}), host };
  delete caps.direct;
  if (host === 'server') delete caps.p2p;
  if (state.hostCaps) caps.nhl94 = state.hostCaps;
  // A server-hosted Classic room plays any seat already: the leader's pad choice is dropped.
  if (host === 'server' && caps.nhl94 && caps.nhl94.lead_place !== undefined) {
    caps.nhl94 = { ...caps.nhl94 };
    delete caps.nhl94.lead_place;
    if (state.hostCaps) state.hostCaps = caps.nhl94;
  }
  state.lobby = { ...l, match_caps: caps };   // shown now; the update follows
  send({ op: 'set_match_caps', match_caps: caps });
  renderRoomControl();
  return caps;
}
// Start refused with server_host_busy: the leader chooses to wait or to host.
function openHostDialog(reason) {
  const c = state.capacity || {};
  $('host-dlg-why').textContent = `The server can’t host another match right now: ${CAP_WHY[reason] || 'it is busy'}`
    + ` (${plural(c.running || 0, 'match', 'matches')} running).`;
  const dlg = $('host-dlg');
  dlg.returnValue = '';
  dlg.onclose = () => {
    if (dlg.returnValue !== 'player') return;
    const caps = setMatchHost('player');
    if (caps) startMatch(caps);
  };
  dlg.showModal();
}
// The leader's idle time (shown to the others) counts from the last thing
// they did on the page. At most one note every 15 s.
let lastActiveSent = 0;
for (const type of ['pointerdown', 'pointermove', 'keydown', 'wheel', 'touchstart']) {
  addEventListener(type, () => {
    if (!state.lobby || state.launched || Date.now() - lastActiveSent < 15000) return;
    lastActiveSent = Date.now();
    send({ op: 'active' });
  }, { capture: true, passive: true });
}

// Called on every room change: the host folds everything into the caps, a
// guest makes sure the host has its picks.
function syncRoom() {
  syncRoomRom();
  syncDirect();
  const l = state.lobby;
  if (!l || state.launched || roomCaps().control !== 'lock') return;
  if (isLeader()) hostSync();
  else sendPicks(false);
}
// Guest: tell the leader the picks of everyone at this computer (mine as before; a local player's
// carries its seat). Sent again when stale: the room still shows another pick than the one chosen.
function sendPicks(force) {
  const l = state.lobby;
  const people = myPeople();
  if (!l || !people.length || isLeader()) return;
  const c = roomCaps();
  if (!picksAllowed(c)) return;   // the host ignores them; picks are kept for the next room
  const roles = seatRoles(c, seatCount());
  people.forEach((i, person) => {
    const p = myPicks(person);
    const text = picksText(p, roomSet(), person ? i : null);
    const want = isGoalieRole(roles[i]) ? p.G : p.S;
    const shown = (c.builds || [])[i] || '--';
    const stale = shown !== want && Date.now() - (state.picksSentAt.get(person) || 0) > 3000;
    if (!force && text === state.picksSent.get(person) && !stale) return;
    state.picksSent.set(person, text);
    state.picksSentAt.set(person, Date.now());
    send({ op: 'signal', lobby_id: l.lobby_id, to_player_id: l.host_player_id, type: SIG_PICKS, flag: 0, text });
  });
}
// Host: the caps it last sent are the truth (a lobby_update may lag behind them).
function hostSync(req) {
  const l = state.lobby;
  if (!isLeader()) return;
  const caps = l.match_caps || {};
  if (!state.hostCaps) state.hostCaps = roomCaps(caps.nhl94);
  const c = state.hostCaps;
  if (c.control !== 'lock') return;
  const n = seatCount();
  const slots = l.slots || [];
  const roles = seatRoles(c, n);
  if (req && req.slot >= 0 && req.slot < n && PRESET[c.format].includes(req.role)) {
    const j = roles.indexOf(req.role);
    if (j < 0) roles[req.slot] = req.role;
    else if (j !== req.slot && !(slots[j] && slots[j].player_id)) {
      roles[j] = roles[req.slot];
      roles[req.slot] = req.role;
    }
  }
  const people = myPeople();
  const builds = roles.map((r, i) => {
    const s = slots[i];
    if (!s || !s.player_id || !picksAllowed(c)) return '--';
    // My own picks (and my local players') are read from this browser; the others' came as signals.
    const person = people.indexOf(i);
    const p = person >= 0 ? myPicks(person) : state.picks.get(s.player_id);
    if (p && p.R && p.R !== rosterSet(c)) return '--';   // picks for other rosters: the guest re-sends
    const tok = p && (isGoalieRole(r) ? p.G : p.S);
    return tok && validPick(tok, isGoalieRole(r)) ? tok : '--';
  });
  sendHostCaps({ ...c, roles, builds });
}
// Host: these caps are the room's now (sent unless shown or on their way).
function sendHostCaps(next) {
  const caps = state.lobby.match_caps || {};
  state.hostCaps = next;
  const key = JSON.stringify(next);
  if (key === JSON.stringify(roomCaps(caps.nhl94)) || key === state.hostCapsSent) return;   // shown, or on its way
  state.hostCapsSent = key;
  send({ op: 'set_match_caps', match_caps: { ...caps, nhl94: next } });
}
// Host: turn player picks on or off for the whole room.
$('picks-sel').addEventListener('change', (e) => {
  const l = state.lobby;
  if (!isLeader()) return;
  if (!state.hostCaps) state.hostCaps = roomCaps((l.match_caps || {}).nhl94);
  state.hostCaps = { ...state.hostCaps, picks: e.target.value === 'team' ? 'team' : 'any' };
  hostSync();
  renderRoom();
});
// Host: the room's rosters. Picks name roster slots, so each set has its own:
// the host folds in its own at once and every guest re-sends theirs.
$('rosters-sel').addEventListener('change', (e) => {
  const l = state.lobby;
  if (!isLeader()) return;
  if (!state.hostCaps) state.hostCaps = roomCaps((l.match_caps || {}).nhl94);
  state.hostCaps = { ...state.hostCaps, rosters: rosterSet({ rosters: e.target.value }) };
  if (state.hostCaps.control === 'lock') hostSync(); else sendHostCaps(state.hostCaps);
  renderRoom();
  renderRoomControl();
});
function onSignal(m) {
  if (direct.onSignal(m)) return;
  if (!isLeader()) return;
  // A signal speaks for its sender's own seat, or (";seat=N") for one of the sender's local players: the
  // leader accepts a seat only when that row's local_of is the sender.
  if (m.type === SIG_PICKS) {
    const p = parsePicksSignal(m.text);
    const t = p && signalTarget(state.lobby.slots, m.from_player_id, p.seat);
    if (!t) return;
    state.picks.set(t.pid, { S: p.S, G: p.G, R: p.R });
    hostSync();
  } else if (m.type === SIG_ROLE) {
    const r = parseRoleSignal(m.text);
    const t = r && signalTarget(state.lobby.slots, m.from_player_id, r.seat);
    if (t) hostSync({ slot: t.seat, role: r.role });
  }
}
// Classic 4: a player moves ITSELF into an empty seat (the lobby's seat_move; taking a seat is choosing
// a team). The lobby clears every ready and the mover's wire slot changes; the relay ticket is asked again
// at launch. A browser-hosted room's match runs in the leader's browser, which the lobby only accepts at seat
// 1 (its relay_ticket refuses a host elsewhere): there the leader stays in lobby seat 1 and takes another pad
// through the room's caps (lead_place, which swaps the pads of lobby seat 1 and that seat), and the others
// take the other lobby seats.
function canTakeSeat(to) {
  const l = state.lobby;
  if (!l || state.launched || l.playing || roomCaps().control !== 'classic4') return false;
  const from = slotOf(state.playerId), slots = l.slots || [];
  if (from < 0 || to < 0 || to >= seatCount() || to === from || (slots[to] && slots[to].player_id)) return false;
  if (serverHosted()) return true;
  if (!isLeader()) return to !== 0;
  // The leader's new pad changes the pad of lobby seat `to` and of the seat that has pad 0 now: nobody else may sit there.
  const lead = effLead();
  return lead === 0 || seatOpen(lead);
}
function requestSeat(to) {
  if (!canTakeSeat(to)) return;
  if (!isLeader() || serverHosted()) { send({ op: 'seat_move', to_slot: to }); return; }
  setLeadPlace(placeOf(to, effLead()));
}
// Leader: play logical player `q` (0 = the first pad) in a browser-hosted Classic 4 room. The field is sent
// only when it is not 0: an older page ignores it and would refuse the match.
function setLeadPlace(q) {
  const l = state.lobby;
  if (!isLeader()) return;
  const next = { ...(state.hostCaps || roomCaps((l.match_caps || {}).nhl94)) };
  if (q) next.lead_place = q; else delete next.lead_place;
  sendHostCaps(next);
  renderRoom();
}
// Position lock: ask for a position for the person in lobby seat `seat` (mine, or one of my local players').
function requestRole(role, seat) {
  const l = state.lobby;
  if (!l || seat < 0) return;
  if (isLeader()) hostSync({ slot: seat, role });
  else send({ op: 'signal', lobby_id: l.lobby_id, to_player_id: l.host_player_id, type: SIG_ROLE, flag: 0,
             text: roleText(role, seat === slotOf(state.playerId) ? null : seat) });
}
function setPick(cls, tok) {
  storePick(cls, tok, roomSet(), pickPerson);
  renderRoom();
  if (isLeader()) hostSync();
  else sendPicks(true);
}

$('ready').addEventListener('click', () => {
  const me = computers().find((s) => s.player_id === state.playerId);
  state.wantReady = !(me && me.ready);
  send({ op: 'set_ready', ready: state.wantReady });
});
// The host's own copy of the caps can be ahead of the last lobby_update.
function startMatch(caps) {
  send({ op: 'set_ready', ready: true });   // the leader's Start is its ready
  // Direct connections: decided here, once, from what the seat rows show. The
  // lobby echoes the caps in `launch`, so every seat sees the same decision.
  // set_match_caps first (same socket, so in order), then start.
  const want = directReady();
  const had = Number(((state.lobby && state.lobby.match_caps) || {}).direct) === 1;
  caps = { ...caps };
  if (want) caps.direct = 1; else delete caps.direct;
  if (want || had) send({ op: 'set_match_caps', match_caps: caps });
  if (p2pWanted()) console.log('[direct] start:', want ? 'direct' : 'through the server');
  send({ op: 'start', match_caps: caps });
}
$('start').onclick = () => {
  const l = state.lobby;
  if (!l) return;
  const caps = l.match_caps || {};
  const rom = !!customRom(roomCaps());
  if (serverHosted() && !fits('server', computers().length + (l.spectator_count || 0), rom)) {
    openHostDialog(serverWhy(rom));
    return;
  }
  // The server checks again and answers server_host_busy if it has filled up meanwhile.
  startMatch(state.hostCaps ? { ...caps, nhl94: state.hostCaps } : caps);
};
$('leave').onclick = () => { direct.closeAll(false); send({ op: 'leave' }); };
// Position lock: another person at my computer, in the first open seat.
$('add-local').onclick = () => {
  const to = firstOpenSeat();
  if (to >= 0 && canAddLocal(to)) localOp({ op: 'local_add', to_slot: to });
};
// The room has one computer, so no match can start: the leader plays the same teams offline (practice_plan.js
// parseHandover reads this once on offline.html). Leaves the room first; friends can't join that game.
function playHere() {
  const l = state.lobby;
  if (!l || !isLeader() || l.playing || computers().length !== 1 || state.handOver) return;
  const c = state.hostCaps || roomCaps();
  const slots = l.slots || [];
  const people = myPeople().map((seat, person) => ({ name: slots[seat].display_name, seat, picks: myPicks(person) }));
  try {
    sessionStorage.setItem(HAND_KEY, JSON.stringify(handoverOf(c, seatCount(), effLead(), people, validPick)));
    // Practice runs the room's cartridge: a custom ROM is in this browser's library by now.
    const cr = customRom(c);
    localStorage.setItem('nhl94.practice.cart', cr ? cr.sha : '');
  } catch (e) {
    notice('This browser won’t pass the room’s settings on to Practice. Open Practice and set the same teams there.');
    return;
  }
  state.leaving = true;
  state.handOver = true;
  if (!send({ op: 'leave' })) goPractice();
  else setTimeout(goPractice, 1500);   // the lobby's answer normally gets us there first
}
let wentPractice = false;
function goPractice() {
  if (wentPractice) return;
  wentPractice = true;
  direct.closeAll(false);
  location.href = 'offline.html';
}
$('play-here').onclick = playHere;
$('chat-form').addEventListener('submit', (e) => {
  e.preventDefault();
  const t = $('chat-input').value.trim();
  if (t) send({ op: 'chat', text: t });
  $('chat-input').value = '';
  if (state.launched) $('canvas').focus();   // in a match: said it, back to the game
});
function addChat(from, text) {
  const d = document.createElement('div');
  if (from == null) d.className = 'sys';
  d.textContent = from == null ? text : `${from}: ${text}`;
  $('chat-log').append(d);
  $('chat-log').scrollTop = 1e9;
  if (!state.launched) return;
  // In a match, room news ("Bob has left.") shows over the picture for a while.
  if (from == null) gameBanner(text);
  if (document.body.classList.contains('chat-hidden')) {
    state.chatUnread += 1;
    state.showGameChat(false);
  }
}
let bannerTimer = 0;
function gameBanner(text) {
  const el = $('game-status');
  el.textContent = text;
  el.classList.add('banner');
  clearTimeout(bannerTimer);
  bannerTimer = setTimeout(() => { el.textContent = ''; el.classList.remove('banner'); }, 8000);
}

function showLobby() {
  $('lobby-view').insertBefore($('controls'), $('create-dlg'));   // the players and controls card lives in the room too
  $('lobby-view').insertBefore($('display-opts'), $('create-dlg'));
  $('lobby-view').hidden = false;
  $('room-view').hidden = true;
  syncY();
  $('game-view').hidden = true;
  document.title = "NHL '94 Online";
}
function showRoom() {
  $('room-view').insertBefore($('controls'), $('chat-card'));
  $('room-view').insertBefore($('display-opts'), $('chat-card'));
  $('lobby-view').hidden = true;
  $('room-view').hidden = false;
  $('chat-log').textContent = '';
}
// Closing or reloading the tab leaves the room (or the match): ask first.
addEventListener('beforeunload', (e) => {
  if (state.leaving || !(state.lobby || state.launched)) return;
  e.preventDefault();
  e.returnValue = '';
});

// ── launch ───────────────────────────────────────────────────────────────────
function onLaunch(m) {
  if (state.launched) return;   // a repeated launch (late join) for a match already running
  // A match that runs on direct connections can't be joined once it has started:
  // the channel to the host is made in the waiting room.
  if (m.late && isDirectLaunch(m)) {
    notice('This match runs on direct connections, so it can’t be joined once it has started.');
    return;
  }
  state.launch = m;
  send({ op: 'relay_ticket' });
}
// A launch that runs on direct connections: player-hosted, and the lobby echoed direct:1.
const isDirectLaunch = (m) => !m.server_host && (m.match_caps || {}).host !== 'server' && Number((m.match_caps || {}).direct) === 1;
function onTicket(t) {
  if (state.launched || !state.launch) return;
  if (!t.ok) {
    state.roomError = { text: `Can’t join the match (${t.error}).`, until: Date.now() + 30000 };
    renderRoomControl();
    return;
  }
  // Direct match (the lobby echoed direct:1 to everyone): the engine's transport
  // is the host's hub or a guest's channel, and the open channels go to the game.
  let dc = null, transport;
  if (isDirectLaunch(state.launch)) {
    transport = t.slot === 0 ? 'dchub' : 'dc';
    const r = direct.release(computerSlots(seatTable(state.launch.slots)), state.playerId);
    dc = { channels: r.channels };
    console.log('[direct] launch:', transport, 'channels', Object.keys(r.channels), r.missing.length ? `missing ${r.missing.join(',')}` : '');
    if (r.missing.length) {
      addChat(null, t.slot === 0
        ? 'Some direct connections are not open: those players will be played by the CPU.'
        : 'Your direct connection to the host closed before the match started, so you can’t play in this match.');
    }
  } else {
    direct.closeAll(false);
  }
  const env = launchEnv(state.launch, { slot: t.slot, relayUrl: RELAY_BASE + t.ticket, sessionId: t.session_id, transport });
  // Several people at this computer (the launch's seat rows decide, as for everyone, in ascending seat order,
  // the order of the ports above): who plays which pad is ours alone.
  state.people = null;
  const ps = peopleSeats(state.launch, state.playerId);
  if (ps.length > 1) {
    controls.setPeople(ps.map((k, i) => youName(i)));   // the cards follow the launch
    const dv = controls.launch();
    env.GENESIS_LOCAL_PLAYERS = String(ps.length);
    env.GENESIS_LOCAL_PADS = dv.pads;
    state.people = dv.people;
  }
  // A custom ROM room: this computer runs the room's ROM (checked by SHA-256 when it was kept).
  const meta = customRom(normCaps(state.launch.match_caps && state.launch.match_caps.nhl94));
  if (meta && !(state.roomRom && state.roomRom.sha === meta.sha && state.roomRom.bytes)) {
    state.roomError = { text: `Can’t join the match: ${meta.name || 'the room’s ROM'} hasn’t finished downloading. Try again when it has.`, until: Date.now() + 30000 };
    renderRoomControl();
    return;
  }
  state.launchRom = meta ? state.roomRom.bytes : state.rom;
  state.launched = true;
  // The room's rosters: a pack set's file goes into the game's file system.
  const id = ROSTERS[rosterSet(normCaps(state.launch.match_caps && state.launch.match_caps.nhl94))].pack;
  if (!id) { startGame(env, undefined, dc); return; }
  ensurePack(id).ready.then((p) => {
    if (p.bytes) { startGame(env, (FS) => FS.writeFile(ROSTER_PACK_PATH, p.bytes), dc); return; }
    state.launched = false;
    state.roomError = { text: `Can’t join the match: can’t load the room’s rosters (${p.error}).`, until: Date.now() + 30000 };
    renderRoomControl();
  });
}

// The game (game.js) with this match's settings; the relay ticket travels in
// env only (never in a URL).
function startGame(env, prepare, directBoot) {
  $('lobby-view').hidden = true;
  $('room-view').hidden = true;
  $('game-view').hidden = false;
  $('game-status').textContent = 'Loading the game…';
  initGameChat();
  launchGame({
    page: 'online', env, rom: state.launchRom || state.rom, prepare, people: state.people, direct: directBoot,
    // 'auto': keep ticking while the tab is hidden (runner/web_host.js); a
    // stopped peer would stall the whole match.
    pacer: 'auto',
    onStatus: (t) => { $('game-status').textContent = t; },
    onReady: () => { gameBanner('Esc: leave the match · Chat: top right'); },
    onExit: () => { comeBackForWaiters(); backToLobby(); },
    onMatchOver: (why) => {
      if (why) sessionStorage.setItem(MATCH_OVER_KEY, why);
      comeBackForWaiters();
      backToLobby();
    },
    linkOk: () => !!state.ws && state.ws.readyState === 1,
    leave: {
      label: 'Leave match', question: 'Leave the match?',
      // Who keeps the match clock decides what leaving does to the others.
      note: () => (soloMatch()
        ? (waitingJoiners().length
          ? `Your match against the CPU ends, and ${waitingJoiners().map((s) => s.display_name || 'Someone').join(', ')}, who `
            + 'waited to play, gets the room without you. To play them, close this and use “New match with …” instead.'
          : 'Your match against the CPU ends and its room closes. You go back to the lobby.')
        : state.launch.server_host || !state.lobby || state.lobby.host_player_id !== state.playerId
        ? 'You go back to the lobby. The others keep playing; you can’t rejoin this match.'
        : 'Your browser hosts this match: leaving ends it for everyone and closes the room.'),
      onLeave: () => { send({ op: 'leave' }); backToLobby(); },
    },
    measure: { mode: env.NHL94_SEATS === 'off' ? 'classic' : env.NHL94_SEATS === 'classic4' ? 'classic4' : 'lock', format: env.NHL94_FORMAT || '',
               seats: state.launch.max_slots, server_host: !!state.launch.server_host },
  });
  $('chat-toggle').style.right = `${$('leave-game').offsetWidth + 20}px`;   // beside Leave
}
// The room's chat stays up during a match: its card moves beside the canvas,
// which takes the rest of the window (the game keeps its own 4:3 inside).
// Hidden, the game fills the window, centred. The choice is this browser's
// (nhl94.gamechat); until one is made the chat shows when it fits beside a
// full-height picture.
const GAME_CHAT_KEY = 'nhl94.gamechat';
const GAME_CHAT_W = 300;   // style.css body.playing #chat-card
function initGameChat() {
  document.body.append($('chat-card'));   // out of the room view, which stays hidden
  const btn = document.createElement('button');
  btn.id = 'chat-toggle';
  btn.type = 'button';
  btn.className = 'secondary';
  document.body.append(btn);
  state.chatUnread = 0;
  state.showGameChat = (on, remember) => {
    document.body.classList.toggle('chat-hidden', !on);
    if (on) state.chatUnread = 0;
    btn.textContent = on ? 'Hide chat' : state.chatUnread ? `Chat (${state.chatUnread})` : 'Chat';
    if (remember) localStorage.setItem(GAME_CHAT_KEY, on ? 'show' : 'hide');
  };
  btn.onclick = () => {
    state.showGameChat(document.body.classList.contains('chat-hidden'), true);
    $('canvas').focus();
  };
  const saved = localStorage.getItem(GAME_CHAT_KEY);
  state.showGameChat(saved ? saved === 'show' : innerWidth - innerHeight * 4 / 3 >= GAME_CHAT_W - 60, false);
  // Keys typed into the chat stay out of the game. Registered before the game
  // and game.js's Leave listener, so it runs first; Esc goes back to the game.
  for (const type of ['keydown', 'keyup', 'keypress']) {
    addEventListener(type, (e) => {
      if (document.activeElement !== $('chat-input')) return;
      e.stopImmediatePropagation();
      if (type === 'keydown' && e.code === 'Escape') { e.preventDefault(); $('canvas').focus(); }
    }, true);
  }
}
// ── a new match with whoever joined ──────────────────────────────────────────
// The leader plays the CPU alone in a room this server hosts; someone who joins sits in a free seat and
// waits (the lobby gives them no part in this match). The leader gets a bar over the game: "New match
// with …" ends this match (match_state false stops the authority), leaves and reloads -- the only clean
// reset of the game module -- and the fresh page joins the room again, ready. The joiner, now the room's
// leader, starts the new match.
const REJOIN_KEY = 'nhl94.rejoin';
// The computers seated in the room that are not in the running match (they wait for the next one).
function roomWaiters() {
  const l = state.lobby, m = state.launch;
  if (!l || !m || !state.launched || !m.server_host) return [];
  const inMatch = new Set(seatTable(m.slots).filter(Boolean).map((s) => s.player_id));
  return computers().filter((s) => !inMatch.has(s.player_id));
}
// A match this server hosts that this computer plays alone (against the CPU).
function soloMatch() {
  const m = state.launch;
  return !!(m && state.launched && m.server_host && computerSlots(seatTable(m.slots)).filter(Boolean).length === 1);
}
function waitingJoiners() {
  // Only a match this computer plays alone: ending it must not end anyone else's game. And only over a
  // live lobby connection, which the button's messages need.
  if (!isLeader() || !soloMatch() || !state.ws || state.ws.readyState !== 1) return [];
  return roomWaiters();
}
// The match ended by itself while someone waits in the room for the next one: the fresh page goes back
// to the room, ready, as after "New match with …" (not to the room list, leaving them alone).
function comeBackForWaiters() {
  if (!roomWaiters().length || !state.ws || state.ws.readyState !== 1) return;
  try { sessionStorage.setItem(REJOIN_KEY, JSON.stringify({ lobby_id: state.lobby.lobby_id, at: Date.now() })); } catch (e) { /* by hand, then */ }
}
function renderNextMatch() {
  const who = waitingJoiners();
  const key = who.map((s) => s.player_id).join();
  let bar = document.getElementById('next-match');
  if (!who.length) { if (bar) bar.hidden = true; return; }
  if (!bar) {
    bar = document.createElement('div');
    bar.id = 'next-match';
    bar.setAttribute('role', 'status');
    bar.innerHTML = '<p></p><div class="row"><button type="button" class="go"></button>'
      + '<button type="button" class="secondary later">Keep playing</button></div>';
    bar.querySelector('.go').onclick = newMatchWithJoiners;
    // "Keep playing" folds the bar into one small button in the corner: the offer stays within reach.
    bar.querySelector('.later').onclick = () => { state.nextMatchDismissed = bar.dataset.key; bar.classList.add('mini'); $('canvas').focus(); };
    document.body.append(bar);
  }
  const names = who.map((s) => s.display_name || 'Someone');
  bar.dataset.key = key;
  bar.classList.toggle('mini', state.nextMatchDismissed === key);
  bar.querySelector('p').textContent = `${names.join(', ')} joined your room and ${names.length === 1 ? 'is' : 'are'} waiting to play. `
    + `A new match ends this one and takes you ${names.length === 1 ? 'both' : 'all'} back to the room.`;
  bar.querySelector('.go').textContent = names.length === 1 ? `New match with ${names[0]}` : 'New match with them';
  bar.hidden = false;
}
function newMatchWithJoiners() {
  const l = state.lobby;
  if (!l || !send({ op: 'match_state', running: false })) { renderNextMatch(); return; }
  try { sessionStorage.setItem(REJOIN_KEY, JSON.stringify({ lobby_id: l.lobby_id, at: Date.now() })); } catch (e) { /* the room stays; join it by hand */ }
  send({ op: 'leave' });
  backToLobby();
}
// The fresh page after "New match with …": join that room again once the list (and the game file) is here.
function rejoinAfterNewMatch() {
  if (state.lobby || state.pendingJoin || !state.listed) return;
  let r = null;
  try { r = JSON.parse(sessionStorage.getItem(REJOIN_KEY) || 'null'); } catch (e) { r = null; }
  if (!r) return;
  const row = state.rows.find((x) => x.lobby_id === r.lobby_id);
  // The game file (or the custom ROM library) is still loading: the next list tries again.
  if (row && Date.now() - r.at <= 120000
      && (row.rom ? !state.library.some((m) => m.sha === row.rom.sha) : !state.rom)) return;
  // The room's match is still stopping (no seat to wait in either): the next list tries again.
  if (row && Date.now() - r.at <= 120000 && (row.in_progress || row.playing) && !row.next_match_join) return;
  sessionStorage.removeItem(REJOIN_KEY);
  if (Date.now() - r.at > 120000) return;
  if (!row) { notice('That room closed before you got back to it.'); return; }
  state.autoReady = true;
  joinRoom(row);
}

// Why the engine ended the match, shown once the fresh page is up (backToLobby reloads).
const MATCH_OVER_KEY = 'nhl94.matchover';
function backToLobby() {
  // A fresh page is the cleanest reset of the game module; the ROM stays in IndexedDB.
  state.leaving = true;
  location.reload();
}

// ── the front page ──────────────────────────────────────────────────────────
// A phone or tablet (touch only, nothing to point with) can't play: say so first, and offer to send the
// link on (the share sheet: mail, messages, notes) or copy it, so the visit isn't wasted.
const touchOnly = matchMedia('(pointer: coarse)').matches && !matchMedia('(any-pointer: fine)').matches;
if (touchOnly) {
  $('phone-card').hidden = false;
  const said = (t) => { $('phone-said').textContent = t; };
  const link = `${location.origin}${location.pathname}`;
  $('phone-share').hidden = !navigator.share;
  $('phone-share').onclick = () => navigator.share({ title: 'NHL ’94 Online', text: 'NHL ’94 online in the browser: open this on a computer.', url: link })
    .catch(() => {});
  $('phone-copy').onclick = async () => {
    try { await navigator.clipboard.writeText(link); said('Copied. Paste it into a message or note to yourself.'); }
    catch (e) { said(link); }
  };
}
// The demo video. Until a click it is our own poster, so a visit sends nothing to YouTube; the click
// swaps in YouTube's no-cookie player (the CSP's frame-src allows only that).
const DEMO_VIDEO = 'qaYnTQPv9F0';
$('video-play').onclick = () => {
  const f = document.createElement('iframe');
  f.src = `https://www.youtube-nocookie.com/embed/${DEMO_VIDEO}?autoplay=1&rel=0&playsinline=1`;
  f.title = 'NHL ’94 Online: the demo';
  f.allow = 'autoplay; encrypted-media; picture-in-picture; fullscreen';
  f.allowFullscreen = true;
  f.referrerPolicy = 'strict-origin-when-cross-origin';
  $('video-play').replaceWith(f);
  f.focus();
};
// The big button: a game against the CPU now (the same as "Play the CPU now" by the rooms). Without the
// game file yet, it points at step 1 and starts once the file is in.
$('hero-play').onclick = () => {
  if (!state.welcomed) { notice('Still connecting to the server: try again in a moment.'); return; }
  if (!state.serverHost) { location.href = 'offline.html'; return; }
  if (!state.rom) {
    state.playAfterRom = Date.now();
    notice('Add your game file (step 1): the game starts as soon as it’s in.');
    $('me-card').scrollIntoView({ behavior: 'smooth', block: 'start' });
    const pick = $('rom').querySelector('.rom-pick');
    if (pick) pick.focus({ preventScroll: true });
    return;
  }
  $('quick-play').click();
};

// ── boot ─────────────────────────────────────────────────────────────────────
// A name of one's own from the start, so a room is not full of "Player"s.
if (!localStorage.getItem('nhl94.name')) localStorage.setItem('nhl94.name', `Skater ${100 + Math.floor(Math.random() * 900)}`);
$('name').value = localStorage.getItem('nhl94.name');
$('name').addEventListener('change', () => {
  localStorage.setItem('nhl94.name', myName());
  send({ op: 'hello', display_name: myName(), ...GAME });
});
{
  const dl = $('modes-help').querySelector('dl');
  for (const [term, control] of [['Classic', 'classic4'], ['4 vs 4 and 6 vs 6', 'lock']]) {
    const dt = document.createElement('dt'), dd = document.createElement('dd');
    dt.textContent = term;
    dd.textContent = CONTROL_HELP[control];
    dl.append(dt, dd);
  }
}
{
  const why = sessionStorage.getItem(MATCH_OVER_KEY);
  sessionStorage.removeItem(MATCH_OVER_KEY);
  if (why) notice(`The match ended: ${why}`);
}
connect();

initHeader('lobby');
const romUi = initRom($('rom'), (r) => {
  state.rom = r.bytes; state.roster = r.roster; state.romFp = r.fp;
  state.library = r.library || [];
  $('open-create').disabled = !state.rom && !(state.customRoms && state.library.length);
  $('rooms-gate').hidden = !!state.rom;
  renderRooms();
  followInvite();
  rejoinAfterNewMatch();
  // Only soon after the button was pressed: a file added much later starts nothing by itself.
  if (state.playAfterRom && state.rom) {
    const soon = Date.now() - state.playAfterRom < 300000;
    state.playAfterRom = 0;
    if (soon && !state.lobby && !state.pendingJoin) { notice(''); $('quick-play').click(); }
  }
});

// Keyboard keys (keys.js): edited here, written into the game's settings.ini at
// launch. Motion (game.js) is this browser's display setting, shared with practice.
// Who plays with what, for a local player at this computer, is on its cards (setPeople in the room);
// the "add local player" box (#local-box) is the top of the same panel.
const controls = initPlayers($('controls'), { head: $('local-box'), online: true, onChange: () => showLocalWarn() });
initMotion($('motion-row'));
