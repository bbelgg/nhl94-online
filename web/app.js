// NHL '94 Online: the web front end. Lobby client (recomp-net-server's JSON
// WebSocket protocol, docs/WS_LOBBY.md there), ROM keeping (IndexedDB), and
// the launch of the game module with the match's settings.
//
// A room here is carried by the server's WebSocket relay (match_caps.relay_via
// = "server"): every seat, host included, dials /relay with a ticket.

// web-2: Position lock forces line changes off, rooms carry positions and
// player picks (an older page would run another simulation).
import { MODES, PRESET, normCaps, seatRoles, picksAllowed, smoothOn, launchEnv, seatName } from './launch_env.js';
import { myPicks, storePick, validPick as validPickIn, pickName as pickNameIn, initPicker } from './picker.js';
import { initControls } from './keys.js';
import { initRom } from './rom.js';
import { initMotion, launchGame } from './game.js';
import { initHeader } from './site.js';

// web-3: server-hosted rooms (launch.server_host shifts every seat's wire slot by one).
// web-4: Smooth play (rooms carry nhl94.timing; every seat sets NHL94_CPU_HEADROOM).
const GAME = { game_name: 'nhl94-web', game_version: 'web-4' };
const LOBBY_URL = (() => {
  const q = new URLSearchParams(location.search).get('lobby');
  if (q) return q;
  return (location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/ws';
})();
const RELAY_BASE = LOBBY_URL.replace(/\/ws$/, '') + '/relay?t=';


// MODES, PRESET and the caps helpers live in launch_env.js (shared with the
// server-hosted room's launcher).
const HELP = {
  classic: 'Classic: like playing on one console. Each player runs a whole team and the pad switches to the '
    + 'skater nearest the puck. Pick your side on the game’s controller screen; teams, period length, '
    + 'penalties and line changes are set in the game’s own menus.',
  lock: 'Position lock: each player controls one position for the whole game and the CPU plays the empty ones. '
    + 'Line changes are off, so the same players stay on the ice all game (no fatigue). In the room, everyone '
    + 'chooses a position and the NHL ’94 player they play as. With a teammate on the puck, B calls for a pass.',
};
// Lobby signals between a guest and the host (recomp-net's member-data type, as on the desktop).
const SIG_PICKS = 140;      // "1;S=<tok>;G=<tok>": this player's skater and goalie picks
const SIG_ROLE = 141;       // "role:home:LW": this player asks for that position

const $ = (id) => document.getElementById(id);
const pickName = (tok) => pickNameIn(state.roster, tok);
const validPick = (tok, goalie) => validPickIn(state.roster, tok, goalie);
const picker = initPicker({ getRoster: () => state.roster, onChoose: setPick });
const openPicker = (goalie) => picker.open(goalie);
const state = {
  ws: null, playerId: null, rom: null, romFp: '', lobby: null, mySlot: -1,
  launched: false, wantReady: false,
  roster: null,             // parsed from the ROM (parseRoster)
  picks: new Map(),         // host: player_id -> { S, G } tokens from SIG_PICKS
  picksSent: '', picksSentAt: 0,
};

// ── lobby connection ─────────────────────────────────────────────────────────
function send(o) {
  if (state.ws && state.ws.readyState === 1) state.ws.send(JSON.stringify(o));
}
function myName() {
  return ($('name').value.trim() || 'Player').slice(0, 24);
}
function connect() {
  const ws = new WebSocket(LOBBY_URL);
  state.ws = ws;
  ws.onopen = () => setConn('connected', true);
  ws.onclose = () => {
    setConn('offline – reconnecting', false);
    if (state.lobby && !state.launched) showLobby();
    state.lobby = null;
    if (!state.launched) setTimeout(connect, 2000);
  };
  ws.onmessage = (ev) => onMessage(JSON.parse(ev.data));
}
function setConn(text, on) {
  $('conn').textContent = text;
  $('conn').classList.toggle('on', on);
}

function onMessage(m) {
  switch (m.op) {
    case 'welcome':
      state.playerId = m.player_id;
      // Whether this server can host a room's match itself (a headless authority).
      state.serverHost = !!m.server_host;
      $('host-row').hidden = !state.serverHost;
      send({ op: 'hello', display_name: myName(), ...GAME });
      break;
    case 'hello_ok':
      send({ op: 'list', ...GAME });
      break;
    case 'lobby_list':
      renderRooms(m.lobbies || []);
      break;
    case 'created':
    case 'joined':
      state.mySlot = m.local_slot;
      state.wantReady = false;
      $('ready').checked = false;
      showRoom();
      // Both carry the seat table; a lobby_update follows only on a change.
      state.lobby = { ...m, name: m.name || state.roomName };
      state.picks.clear();
      state.picksSent = '';
      state.hostCaps = null;
      state.hostCapsSent = '';
      renderRoom();
      syncRoom();
      break;
    case 'lobby_update':
      state.lobby = { ...m, name: m.name || state.roomName };
      renderRoom();
      syncRoom();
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
    case 'chat':
      addChat(m.system ? null : m.from, m.text);
      break;
    case 'left':
    case 'kicked':
    case 'lobby_closed':
      state.lobby = null;
      showLobby();
      if (m.op !== 'left') alert(m.op === 'kicked' ? 'You were removed from the room.' : 'The room was closed.');
      break;
    case 'error':
      onError(m);
      break;
  }
}

const ERRORS = {
  full: 'The room is full.', need_password: 'This room needs a password.', bad_password: 'Wrong password.',
  disc_mismatch: 'Your ROM differs from the host’s.', version_mismatch: 'The room runs another version.',
  need_players: 'At least two players are needed.', gone: 'That room is gone.', already_in_lobby: 'You are already in a room.',
  lobby_limit: 'The server is full (2 rooms at most). Join a room or try again later.',
  server_host_unavailable: 'This server cannot host matches right now. Create the room hosted by you instead.',
};
function onError(m) {
  const why = ERRORS[m.code] || m.reason || m.code;
  if (m.request_op === 'join' && m.code === 'need_password') {
    const pw = prompt('Room password');
    if (pw != null && state.pendingJoin) send({ op: 'join', lobby_id: state.pendingJoin, password: pw, disc_fp: state.romFp, ...GAME });
    return;
  }
  if (state.lobby) $('room-note').textContent = why;
  else alert(why);
}

// ── room list / create / join ────────────────────────────────────────────────
function needRom() {
  if (state.rom) return false;
  alert('Choose your NHL Hockey ’94 ROM first.');
  return true;
}
function renderRooms(rows) {
  const tb = $('rooms').querySelector('tbody');
  tb.textContent = '';
  rows = rows.filter((r) => r.game_name === GAME.game_name);
  $('rooms-empty').hidden = rows.length > 0;
  for (const r of rows) {
    const tr = document.createElement('tr');
    const [title, tag] = splitTitle(r.name);
    tr.append(td(title + (r.has_password ? ' 🔒' : '')), td(tag), td(`${r.player_count} / ${r.max_slots}`));
    const b = document.createElement('button');
    b.textContent = r.in_progress ? 'In progress' : 'Join';
    b.disabled = !!r.in_progress || r.player_count >= r.max_slots;
    b.onclick = () => {
      if (needRom()) return;
      state.pendingJoin = r.lobby_id;
      state.roomName = r.name;
      send({ op: 'hello', display_name: myName(), ...GAME });
      send({ op: 'join', lobby_id: r.lobby_id, disc_fp: state.romFp, display_name: myName(), ...GAME });
    };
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
// The list carries no caps, so the mode rides in the room name: "Title [6v6]".
function splitTitle(name) {
  const m = /^(.*) \[([^\]]+)\]$/.exec(name || '');
  if (!m) return [name, ''];
  const mode = MODES[m[2]];
  return [m[1], mode ? `${mode.name}, ${mode.control === 'lock' ? 'Position lock' : 'Classic'}` : m[2]];
}
function updateCreateHelp() {
  const f = $('create-form');
  const M = MODES[f.mode.value];
  $('mode-help').textContent = HELP[M.control];
  $('seats-row').hidden = M.control !== 'lock';
  $('picks-row').hidden = M.control !== 'lock';
  f.seats.max = M.seats;
  if (Number(f.seats.value) > M.seats || f.seats.dataset.auto !== '0') f.seats.value = M.seats;
}
$('create-form').mode.addEventListener('change', updateCreateHelp);
$('create-form').seats.addEventListener('input', (e) => { e.target.dataset.auto = '0'; });
$('open-create').onclick = () => {
  if (needRom()) return;
  const f = $('create-form');
  if (!f.title.value) f.title.value = `${myName()}’s room`;
  updateCreateHelp();
  $('create-dlg').showModal();
};
$('create-form').addEventListener('submit', (e) => {
  if (e.submitter?.value !== 'ok') return;
  const f = e.target;
  const mode = f.mode.value;
  const M = MODES[mode];
  const seats = M.control === 'lock' ? Math.max(2, Math.min(Number(f.seats.value) || 2, M.seats)) : M.seats;
  state.roomName = `${f.title.value.trim().slice(0, 40)} [${mode}]`;
  const nhl94 = { mode, format: M.format, control: M.control, seats };
  nhl94.timing = f.timing.value === 'original' ? 'original' : 'smooth';
  if (M.control === 'lock') {
    nhl94.roles = PRESET[M.format].slice(0, seats);
    nhl94.builds = nhl94.roles.map(() => '--');
    nhl94.picks = f.picks.value === 'team' ? 'team' : 'any';
  }
  const caps = { v: 1, relay_via: 'server', nhl94 };
  // Who runs the match authority: this server (no player's connection or tab
  // can stall the room) or the creator's own browser.
  if (state.serverHost) caps.host = f.host.value === 'server' ? 'server' : 'player';
  send({ op: 'hello', display_name: myName(), ...GAME });
  send({
    op: 'create', name: state.roomName, ...GAME, disc_fp: state.romFp,
    max_slots: seats, password: f.password.value || undefined, match_caps: caps, display_name: myName(),
  });
});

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
// Every seat one distinct position of the format: the caps' roles, repaired.
const isGoalieRole = (r) => /:G$/.test(r || '');
function seatCount() {
  const l = state.lobby;
  return Math.max(l.max_slots || 0, (l.slots || []).length);
}
function slotOf(pid) {
  return ((state.lobby && state.lobby.slots) || []).findIndex((s) => s && s.player_id === pid);
}

function renderRoom() {
  const l = state.lobby;
  if (!l) return;
  const [title] = splitTitle(l.name || $('room-title').textContent);
  if (l.name) $('room-title').textContent = title;
  const c = roomCaps();
  const lock = c.control === 'lock';
  $('room-view').classList.toggle('classic', !lock);
  $('room-format').textContent = `${MODES[c.mode].name}, ${lock ? 'Position lock' : 'Classic'}`
    + (lock && c.format === '4v4' ? ' (goalie, center, left wing and left D per team)' : '')
    + (smoothOn(c) ? '. Smooth play' : '. Original timing (with the console’s slowdown frames)')
    + ((l.match_caps || {}).host === 'server' ? '. The server hosts the match.' : '');
  $('room-help').textContent = HELP[c.control];
  const isHost = l.host_player_id === state.playerId;
  // The host's own copy can be ahead of the last lobby_update.
  const allow = picksAllowed(isHost && state.hostCaps ? state.hostCaps : c);
  // Player picks: the host's setting; the others see what it is.
  $('picks-sel').closest('label').hidden = !isHost;
  $('picks-sel').value = allow ? 'any' : 'team';
  $('picks-text').textContent = isHost
    ? (allow ? '' : 'Everyone plays as their team’s own first-line player.')
    : allow ? 'Player picks: any NHL ’94 player.' : 'Player picks: off. The host has everyone play as their team’s own first-line player.';
  const tb = $('seats').querySelector('tbody');
  tb.textContent = '';
  let mine = null;
  const n = seatCount();
  const slots = l.slots || [];
  const roles = lock ? seatRoles(c, n) : [];
  const builds = c.builds || [];
  for (let i = 0; i < n; i++) {
    const s = slots[i] || null;
    const human = !!(s && s.player_id);
    const me = human && s.player_id === state.playerId;
    const tr = document.createElement('tr');
    const pos = td(lock ? seatName(roles[i]) : `Pad ${i + 1}`);
    const plays = td('');
    plays.className = 'lockcol';
    if (lock && me) {
      // Your position: any one a human doesn't hold (a CPU seat's is swapped with yours).
      const sel = document.createElement('select');
      for (const r of PRESET[c.format]) {
        const j = roles.indexOf(r);
        const taken = j >= 0 && j !== i && slots[j] && slots[j].player_id;
        const o = new Option(seatName(r) + (taken ? ` (${slots[j].display_name})` : ''), r, false, r === roles[i]);
        o.disabled = !!taken;
        sel.append(o);
      }
      sel.onchange = () => requestRole(sel.value);
      pos.textContent = '';
      pos.append(sel);
      const g = isGoalieRole(roles[i]);
      const tok = myPicks()[g ? 'G' : 'S'];
      if (!allow) {
        plays.textContent = 'Team default';
      } else {
        const b = document.createElement('button');
        b.type = 'button';
        b.textContent = `${(validPick(tok, g) && pickName(tok)) || 'Team default'} ▾`;
        b.disabled = !state.roster;
        b.title = state.roster ? `Choose the ${g ? 'goalie' : 'skater'} you play as`
          : 'Player picks need the NHL ’94 (USA) rosters in your ROM';
        b.onclick = () => openPicker(g);
        plays.append(b);
      }
    } else if (lock) {
      plays.textContent = human ? ((allow && pickName(builds[i])) || 'Team default') : '';
    }
    const ready = td(human ? (s.ready ? 'ready' : '–') : '');
    if (human && s.ready) ready.className = 'ok';
    tr.append(td(String(i + 1)), pos, td(human ? s.display_name : lock ? 'CPU (open)' : 'open'), plays, ready);
    if (me) {
      tr.className = 'mine';
      mine = s;
    }
    tb.append(tr);
  }
  // The server clears ready on every join, move and kick: re-arm what the player chose.
  if (mine && state.wantReady && !mine.ready) send({ op: 'set_ready', ready: true });
  $('start').hidden = !isHost;
  $('start').disabled = !(l.all_ready && l.player_count >= 2);
  $('room-note').textContent = isHost
    ? (l.player_count < 2 ? 'Waiting for players…' : l.all_ready ? 'Everyone is ready.' : 'Waiting for everyone to be ready.')
    : 'The host starts the match when everyone is ready.';
}

// Called on every room change: the host folds everything into the caps, a
// guest makes sure the host has its picks.
function syncRoom() {
  const l = state.lobby;
  if (!l || state.launched || roomCaps().control !== 'lock') return;
  if (l.host_player_id === state.playerId) hostSync();
  else sendPicks(false);
}
function sendPicks(force) {
  const l = state.lobby;
  const i = slotOf(state.playerId);
  if (!l || i < 0 || l.host_player_id === state.playerId) return;
  const c = roomCaps();
  if (!picksAllowed(c)) return;   // the host ignores them; picks are kept for the next room
  const p = myPicks();
  const text = `1;S=${p.S};G=${p.G}`;
  const want = isGoalieRole(seatRoles(c, seatCount())[i]) ? p.G : p.S;
  const shown = (c.builds || [])[i] || '--';
  const stale = shown !== want && Date.now() - state.picksSentAt > 3000;
  if (!force && text === state.picksSent && !stale) return;
  state.picksSent = text;
  state.picksSentAt = Date.now();
  send({ op: 'signal', lobby_id: l.lobby_id, to_player_id: l.host_player_id, type: SIG_PICKS, flag: 0, text });
}
// Host: the caps it last sent are the truth (a lobby_update may lag behind them).
function hostSync(req) {
  const l = state.lobby;
  if (!l || l.host_player_id !== state.playerId) return;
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
  const builds = roles.map((r, i) => {
    const s = slots[i];
    if (!s || !s.player_id || !picksAllowed(c)) return '--';
    const p = s.player_id === state.playerId ? myPicks() : state.picks.get(s.player_id);
    const tok = p && (isGoalieRole(r) ? p.G : p.S);
    return tok && validPick(tok, isGoalieRole(r)) ? tok : '--';
  });
  const next = { ...c, roles, builds };
  state.hostCaps = next;
  const key = JSON.stringify(next);
  if (key === JSON.stringify(roomCaps(caps.nhl94)) || key === state.hostCapsSent) return;   // shown, or on its way
  state.hostCapsSent = key;
  send({ op: 'set_match_caps', match_caps: { ...caps, nhl94: next } });
}
// Host: turn player picks on or off for the whole room.
$('picks-sel').addEventListener('change', (e) => {
  const l = state.lobby;
  if (!l || l.host_player_id !== state.playerId) return;
  if (!state.hostCaps) state.hostCaps = roomCaps((l.match_caps || {}).nhl94);
  state.hostCaps = { ...state.hostCaps, picks: e.target.value === 'team' ? 'team' : 'any' };
  hostSync();
  renderRoom();
});
function onSignal(m) {
  const l = state.lobby;
  if (!l || l.host_player_id !== state.playerId) return;
  if (m.type === SIG_PICKS) {
    const p = /^1;S=([0-9A-V]{2}|--);G=([0-9A-V]{2}|--)$/.exec(m.text || '');
    if (!p) return;
    state.picks.set(m.from_player_id, { S: p[1], G: p[2] });
    hostSync();
  } else if (m.type === SIG_ROLE) {
    const r = /^role:((?:home|away):(?:C|LW|RW|LD|RD|G))$/.exec(m.text || '');
    if (r) hostSync({ slot: slotOf(m.from_player_id), role: r[1] });
  }
}
function requestRole(role) {
  const l = state.lobby;
  if (!l) return;
  if (l.host_player_id === state.playerId) hostSync({ slot: slotOf(state.playerId), role });
  else send({ op: 'signal', lobby_id: l.lobby_id, to_player_id: l.host_player_id, type: SIG_ROLE, flag: 0, text: `role:${role}` });
}
function setPick(cls, tok) {
  storePick(cls, tok);
  renderRoom();
  if (state.lobby && state.lobby.host_player_id === state.playerId) hostSync();
  else sendPicks(true);
}

$('ready').addEventListener('change', (e) => {
  state.wantReady = e.target.checked;
  send({ op: 'set_ready', ready: state.wantReady });
});
// The host's own copy of the caps can be ahead of the last lobby_update.
$('start').onclick = () => {
  const caps = state.lobby.match_caps || {};
  send({ op: 'start', match_caps: state.hostCaps ? { ...caps, nhl94: state.hostCaps } : caps });
};
$('leave').onclick = () => send({ op: 'leave' });
$('chat-form').addEventListener('submit', (e) => {
  e.preventDefault();
  const t = $('chat-input').value.trim();
  if (t) send({ op: 'chat', text: t });
  $('chat-input').value = '';
});
function addChat(from, text) {
  const d = document.createElement('div');
  if (from == null) d.className = 'sys';
  d.textContent = from == null ? text : `${from}: ${text}`;
  $('chat-log').append(d);
  $('chat-log').scrollTop = 1e9;
}

function showLobby() {
  $('lobby-view').hidden = false;
  $('room-view').hidden = true;
  $('game-view').hidden = true;
}
function showRoom() {
  $('lobby-view').hidden = true;
  $('room-view').hidden = false;
  $('chat-log').textContent = '';
}

// ── launch ───────────────────────────────────────────────────────────────────
function onLaunch(m) {
  state.launch = m;
  send({ op: 'relay_ticket' });
}
function onTicket(t) {
  if (!t.ok) {
    $('room-note').textContent = `Cannot join the match relay (${t.error}).`;
    return;
  }
  const env = launchEnv(state.launch, { slot: t.slot, relayUrl: RELAY_BASE + t.ticket, sessionId: t.session_id });
  state.launched = true;
  startGame(env);
}

// The game (game.js) with this match's settings; the relay ticket travels in
// env only (never in a URL).
function startGame(env) {
  $('lobby-view').hidden = true;
  $('room-view').hidden = true;
  $('game-view').hidden = false;
  $('game-status').textContent = 'Loading the game…';
  launchGame({
    page: 'online', env, rom: state.rom,
    // 'auto': keep ticking while the tab is hidden (runner/web_host.js); a
    // stopped peer would stall the whole match.
    pacer: 'auto',
    onStatus: (t) => { $('game-status').textContent = t; },
    onReady: () => { $('game-status').textContent = ''; },
    onExit: () => backToLobby(),
    measure: { mode: env.NHL94_SEATS ? 'lock' : 'classic', format: env.NHL94_FORMAT || '',
               seats: state.launch.max_slots, server_host: !!state.launch.server_host },
  });
}
function backToLobby() {
  // A fresh page is the cleanest reset of the game module; the ROM stays in IndexedDB.
  location.reload();
}

// ── boot ─────────────────────────────────────────────────────────────────────
$('name').value = localStorage.getItem('nhl94.name') || '';
$('name').addEventListener('change', () => {
  localStorage.setItem('nhl94.name', myName());
  send({ op: 'hello', display_name: myName(), ...GAME });
});
connect();

initHeader('lobby');
initMotion($('motion'));   // this browser's setting, shared with the practice page (game.js)
initRom($('rom'), (r) => { state.rom = r.bytes; state.roster = r.roster; state.romFp = r.fp; });

// Keyboard keys (keys.js): edited in the lobby, written into the game's settings.ini at launch.
initControls($('controls'));
