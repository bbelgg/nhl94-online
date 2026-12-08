// NHL '94 Online: the web front end. Lobby client (recomp-net-server's JSON
// WebSocket protocol, docs/WS_LOBBY.md there), ROM keeping (IndexedDB), and
// the launch of the game module with the match's settings.
//
// A room here is carried by the server's WebSocket relay (match_caps.relay_via
// = "server"): every seat, host included, dials /relay with a ticket.

// web-2: Position lock forces line changes off, rooms carry positions and
// player picks (an older page would run another simulation).
import { MODES, PRESET, CONTROL_HELP, normCaps, seatRoles, picksAllowed, smoothOn, launchEnv, seatName,
  ROSTERS, rosterSet, ROSTER_PACK_PATH } from './launch_env.js';
import { myPicks as myPicksIn, storePick, validPick as validPickIn, pickName as pickNameIn, initPicker, loadRosterPack } from './picker.js';
import { initControls } from './keys.js';
import { initRom } from './rom.js';
import { initMotion, launchGame } from './game.js';
import { initHeader, DEV_HOST, showDialog } from './site.js';

// web-3: server-hosted rooms (launch.server_host shifts every seat's wire slot by one).
// web-4: Smooth play (rooms carry nhl94.timing; every seat sets NHL94_CPU_HEADROOM).
// web-5: wire v9 (server-hosted rooms forward input through the authority).
// web-6: roster sets (rooms carry nhl94.rosters; a pack set's seats load NHL94_ROSTER_PACK).
const GAME = { game_name: 'nhl94-web', game_version: 'web-6' };
const params = new URLSearchParams(location.search);
// ?lobby= (another lobby server) only on a dev host; the site's CSP allows no other anyway.
const LOBBY_URL = (DEV_HOST && params.get('lobby'))
  || (location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/ws';
const RELAY_BASE = LOBBY_URL.replace(/\/ws$/, '') + '/relay?t=';

// Lobby signals between a guest and the host (recomp-net's member-data type).
const SIG_PICKS = 140;      // "1;S=<tok>;G=<tok>;R=<set>": this player's skater and goalie picks for the room's rosters
const SIG_ROLE = 141;       // "role:home:LW": this player asks for that position

const $ = (id) => document.getElementById(id);
const pickName = (tok) => pickNameIn(roomRoster(), tok);
const validPick = (tok, goalie) => validPickIn(roomRoster(), tok, goalie);
const myPicks = () => myPicksIn(roomSet());
const picker = initPicker({ getRoster: () => roomRoster(), getSet: () => roomSet(), onChoose: setPick });
const state = {
  ws: null, playerId: null, rom: null, romFp: '', lobby: null, mySlot: -1,
  launched: false, wantReady: false, leaving: false,
  tries: 0,                 // reconnects since the last good connection (backoff)
  roster: null,             // parsed from the ROM (parseRoster)
  packs: new Map(),         // roster pack id -> { bytes, roster } once loaded, { loading } / { error }
  picks: new Map(),         // host: player_id -> { S, G } tokens from SIG_PICKS
  picksSent: '', picksSentAt: 0,
  capacity: null,           // lobby_list.capacity: what a new match could start with now
  rows: [],                 // the last room list (leader_idle_s of our own room)
  leadAt: 0,                // when the pending lead request's countdown was read
  invite: params.get('room'),   // ?room=<lobby id>: an invite link, joined once possible
};

// ── messages on the page ────────────────────────────────────────────────────
// One line at the top of the lobby (errors, "the room was closed"), instead of
// alert(): it never blocks the page.
function notice(text) {
  const n = $('notice');
  n.querySelector('span').textContent = text;
  n.hidden = !text;
  if (text) n.scrollIntoView({ block: 'nearest' });
}
$('notice').querySelector('button').onclick = () => notice('');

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
    if (state.ws !== ws) return;
    if (state.launched) {
      // The match runs on its own relay connection; only the room's chat is gone.
      setConn('chat offline', 'warn');
      $('chat-input').disabled = true;
      $('chat-input').placeholder = 'Chat is offline (lost the server connection)';
      return;
    }
    setConn('reconnecting…', 'warn');
    state.pendingJoin = null;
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
      $('host-row').hidden = !state.serverHost;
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
      break;
    case 'created':
    case 'joined':
      state.mySlot = m.local_slot;
      state.wantReady = false;
      state.roomError = null;
      state.pendingJoin = null;
      notice('');
      showRoom();
      // Both carry the seat table; a lobby_update follows only on a change.
      state.lobby = { ...m, name: m.name || state.roomName };
      state.leadAt = Date.now();
      state.picks.clear();
      state.picksSent = '';
      state.hostCaps = null;
      state.hostCapsSent = '';
      renderRoom();
      syncRoom();
      break;
    case 'lobby_update': {
      const prev = state.lobby;
      if (!prev) break;   // a late update for a room we already left
      state.lobby = { ...m, name: m.name || state.roomName };
      state.leadAt = Date.now();
      if (prev.host_player_id !== m.host_player_id) onLeaderChange(prev);
      renderRoom();
      syncRoom();
      break;
    }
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
      // In a match: the game stays up (only the page can end it); say so.
      if (state.launched) {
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
  need_players: 'At least two players are needed.', gone: 'That room is gone.', already_in_lobby: 'You are already in a room.',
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
  const why = ERRORS[m.code] || m.reason || m.code;
  state.pendingJoin = null;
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
    tr.append(name, td(tag), td(`${r.player_count} / ${r.max_slots}`));
    const b = document.createElement('button');
    const busy = r.in_progress || r.playing, full = r.player_count >= r.max_slots;
    // playing: a match is running there (its seats are taken until it ends).
    b.textContent = busy ? 'In match' : full ? 'Full' : 'Join';
    b.disabled = busy || full || !state.rom;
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
  return [m[1], mode ? `${mode.name}${mode.control === 'lock' ? ', one position each' : ''}` : m[2]];
}
function joinRoom(r, password) {
  if (!state.rom) { notice('Add your game file first (step 1).'); return; }
  state.pendingJoin = r;
  state.roomName = r.name;
  send({ op: 'hello', display_name: myName(), ...GAME });
  sendOrSay({ op: 'join', lobby_id: r.lobby_id, disc_fp: state.romFp, display_name: myName(), password, ...GAME });
}
async function askPassword(r, wrong) {
  const pw = await showDialog({
    title: wrong ? 'Wrong password' : 'This room has a password',
    text: wrong ? 'Try again.' : `Ask the room’s leader for it.`,
    input: { type: 'password', placeholder: 'Password', maxLength: 32 }, ok: 'Join', cancel: 'Cancel',
  });
  if (pw && !state.lobby) joinRoom(r, pw);
  else state.pendingJoin = null;
}
// An invite link (?room=<id>): join that room once the list and the ROM are here.
function followInvite() {
  if (!state.invite || !state.listed || state.lobby || state.pendingJoin) return;
  if (!state.rom) {
    // Once: the list comes every second, and the notice must stay dismissible.
    if (!state.inviteNoted) notice('You were invited to a room: add your game file (step 1) to join it.');
    state.inviteNoted = true;
    return;
  }
  const r = state.rows.find((x) => x.lobby_id === state.invite);
  state.invite = null;
  history.replaceState(null, '', location.pathname + (DEV_HOST && params.get('lobby') ? `?lobby=${encodeURIComponent(params.get('lobby'))}` : ''));
  if (!r) notice('The room you were invited to is no longer open. Create a new one or pick one below.');
  else if (r.in_progress || r.playing) notice('The room you were invited to is already playing a match.');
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

function updateCreateHelp() {
  const f = $('create-form');
  const M = MODES[f.mode.value];
  $('mode-help').textContent = CONTROL_HELP[M.control];
  $('seats-row').hidden = M.control !== 'lock';
  $('picks-row').hidden = M.control !== 'lock';
  f.seats.max = M.seats;
  if (Number(f.seats.value) > M.seats || f.seats.dataset.auto !== '0') f.seats.value = M.seats;
  renderHostStatus();
}
$('create-form').mode.addEventListener('change', updateCreateHelp);
$('create-form').host.addEventListener('change', renderHostStatus);
$('create-form').seats.addEventListener('input', renderHostStatus);
$('create-form').seats.addEventListener('input', (e) => { e.target.dataset.auto = '0'; });
$('open-create').onclick = () => {
  if (!state.rom) { notice('Add your game file first (step 1).'); return; }
  const f = $('create-form');
  if (!f.title.value) f.title.value = `${myName()}’s room`;
  updateCreateHelp();
  $('create-dlg').showModal();
};
$('create-cancel').onclick = () => $('create-dlg').close();
$('create-form').addEventListener('submit', (e) => {
  if (e.submitter?.value !== 'ok') return;
  const f = e.target;
  const mode = f.mode.value;
  const M = MODES[mode];
  const seats = M.control === 'lock' ? Math.max(2, Math.min(Number(f.seats.value) || 2, M.seats)) : M.seats;
  state.roomName = `${f.title.value.trim().slice(0, 40)} [${mode}]`;
  const nhl94 = { mode, format: M.format, control: M.control, seats };
  nhl94.timing = f.timing.value === 'original' ? 'original' : 'smooth';
  nhl94.rosters = rosterSet({ rosters: f.rosters.value });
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
  sendOrSay({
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
const isGoalieRole = (r) => /:G$/.test(r || '');
// The room's rosters (ROSTERS key): the host's own copy can be ahead of the
// last lobby_update.
function roomSet() {
  return rosterSet(isLeader() && state.hostCaps ? state.hostCaps : roomCaps());
}
// The roster the room's picks name: the cartridge's own, or the room's pack
// once loaded (null until then, or when it can't be had).
function roomRoster() {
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

function renderRoom() {
  const l = state.lobby;
  if (!l) return;
  const [title] = splitTitle(l.name || $('room-title').textContent);
  if (l.name) $('room-title').textContent = title;
  const c = roomCaps();
  const lock = c.control === 'lock';
  $('room-view').classList.toggle('classic', !lock);
  $('room-help').textContent = CONTROL_HELP[c.control]
    + (lock && c.format === '4v4' ? ' In 4 vs 4 each team has a goalie, a center, a left wing and a left D.' : '')
    + (smoothOn(c) ? ' Game speed: smooth (no slowdown).' : ' Game speed: original (slows down like the console).');
  const isHost = isLeader();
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
  $('rosters-sel').closest('label').hidden = !isHost;
  $('rosters-sel').value = set;
  $('rosters-text').textContent = (isHost ? '' : `Rosters: ${ROSTERS[set].name}. `) + rosterProblem();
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
      sel.setAttribute('aria-label', 'Your position');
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
        b.className = 'secondary';
        b.textContent = `${(validPick(tok, g) && pickName(tok)) || 'Team default'} ▾`;
        b.disabled = !roomRoster();
        b.title = roomRoster() ? `Choose the ${g ? 'goalie' : 'skater'} you play as`
          : rosterProblem() || 'Player picks need the NHL ’94 (USA) rosters in your game file';
        b.onclick = () => picker.open(g);
        plays.append(b);
      }
    } else if (lock) {
      plays.textContent = human ? ((allow && pickName(builds[i])) || 'Team default') : '';
    }
    const leaderSeat = human && s.player_id === l.host_player_id;
    const ready = td(human ? (s.ready || leaderSeat ? '✓ ready' : 'not yet') : '');
    if (human && (s.ready || leaderSeat)) ready.className = 'ok';
    const who = td(human ? s.display_name : lock ? 'CPU (open)' : 'open');
    if (leaderSeat) {
      const b = tagEl('leader');
      b.className = 'badge';
      b.title = 'The room’s leader sets it up and starts the match';
      who.append(b);
    }
    // The leader's tools for another player: hand over the room, or remove them.
    const act = td('');
    act.className = 'act';
    if (isHost && human && !me && !l.playing) {
      const pid = s.player_id, name = s.display_name;
      if (l.lead_movable) act.append(seatButton('Make leader', `Hand the room to ${name}?`, 'Make leader',
        () => send({ op: 'transfer_host', to_player_id: pid })));
      act.append(seatButton('Remove', `Remove ${name} from the room?`, 'Remove', () => {
        // Kick by the seat the player holds now (it may have changed while asking).
        const j = slotOf(pid);
        if (j >= 0) send({ op: 'kick', slot: j });
      }, 'They can join it again in a couple of minutes.'));
    }
    tr.append(td(String(i + 1)), pos, who, plays, ready, act);
    if (me) {
      tr.className = 'mine';
      mine = s;
    }
    tb.append(tr);
  }
  // The server clears ready on every join, move and kick: re-arm what the player chose.
  if (mine && state.wantReady && !mine.ready) send({ op: 'set_ready', ready: true });
  renderRoomControl();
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
// Waiting rooms cost nothing; only Start is checked, so these are live hints.
const capMax = (kind) => {
  const c = state.capacity;
  if (!c) return 99;
  return Math.min(12, kind === 'server' ? (state.serverHost ? c.server_max : 0) : c.player_max);
};
const fits = (kind, n) => capMax(kind) >= Math.max(2, n);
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
  const n = Number(f.seats.value) || MODES[f.mode.value].seats;
  let t = '';
  if (f.host.value === 'server' && !fits('server', n)) {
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
  const n = l.player_count + (l.spectator_count || 0);
  const srv = serverHosted();
  const c = roomCaps();
  $('room-format').textContent = [
    MODES[c.mode].name, c.control === 'lock' ? 'one position each' : 'each player runs a team',
    smoothOn(c) ? 'smooth speed' : 'original speed',
    `${ROSTERS[rosterSet(c)].name} rosters`,
    srv ? 'hosted by the server' : `hosted by ${isHost ? 'your' : `${leaderName()}’s`} browser`,
  ].join(' · ');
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
  if (state.capacity && !l.playing) {
    if (srv && !fits('server', n)) {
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
  $('host-note').textContent = note;
  renderLead(isHost);
  // Ready: the leader's Start counts as their own ready.
  const me = (l.slots || []).find((s) => s && s.player_id === state.playerId);
  const others = humans().filter((s) => s.player_id !== l.host_player_id);
  const waiting = others.filter((s) => !s.ready).length;
  $('ready').hidden = isHost;
  $('ready').setAttribute('aria-pressed', String(!!(me && me.ready)));
  $('ready').textContent = me && me.ready ? '✓ Ready' : 'I’m ready';
  $('start').hidden = !isHost;
  $('start').disabled = !(others.length >= 1 && waiting === 0 && startable);
  const err = state.roomError && state.roomError.until > Date.now() ? state.roomError.text : '';
  const el = $('room-note');
  el.className = `hint ${err ? 'err' : busy ? 'warn' : ''}`;
  el.textContent = err || busy || (isHost
    ? (others.length < 1 ? 'Waiting for someone to join: send them the invite link.'
      : waiting ? `Waiting for ${plural(waiting, 'player', 'players')} to be ready.`
        : 'Everyone is ready: start the match.')
    : me && me.ready ? `Waiting for ${leaderName()} to start the match.`
      : 'Press “I’m ready” when you are.');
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
  if (!l.lead_movable || l.playing || l.player_count < 2 || (!req && (isHost || idle < 60))) { box.hidden = true; return; }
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
      if (!s || !s.player_id || !tok || tok === '--' || s.player_id === state.playerId) return;
      state.picks.set(s.player_id, isGoalieRole(roles[i]) ? { S: '--', G: tok } : { S: tok, G: '--' });
    });
    const was = (prev.slots || []).findIndex((s) => s && s.player_id === state.playerId);
    if (c.control === 'lock' && was > 0 && slotOf(state.playerId) === 0) {
      const r = [...roles];
      [r[0], r[was]] = [r[was], r[0]];
      state.hostCaps = { ...c, roles: r };
    }
  } else {
    state.picksSent = '';   // the new leader gets them again (syncRoom)
  }
}
// The leader switches who hosts the match (the room shows it to everyone).
$('host-sel').addEventListener('change', (e) => setMatchHost(e.target.value));
function setMatchHost(host) {
  const l = state.lobby;
  if (!isLeader()) return null;
  const caps = { ...(l.match_caps || {}), host };
  if (state.hostCaps) caps.nhl94 = state.hostCaps;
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
  const l = state.lobby;
  if (!l || state.launched || roomCaps().control !== 'lock') return;
  if (isLeader()) hostSync();
  else sendPicks(false);
}
function sendPicks(force) {
  const l = state.lobby;
  const i = slotOf(state.playerId);
  if (!l || i < 0 || isLeader()) return;
  const c = roomCaps();
  if (!picksAllowed(c)) return;   // the host ignores them; picks are kept for the next room
  const p = myPicks();
  const text = `1;S=${p.S};G=${p.G};R=${roomSet()}`;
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
  const builds = roles.map((r, i) => {
    const s = slots[i];
    if (!s || !s.player_id || !picksAllowed(c)) return '--';
    const p = s.player_id === state.playerId ? myPicks() : state.picks.get(s.player_id);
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
  if (!isLeader()) return;
  if (m.type === SIG_PICKS) {
    const p = /^1;S=([0-9A-V]{2}|--);G=([0-9A-V]{2}|--)(?:;R=([a-z0-9]{1,16}))?$/.exec(m.text || '');
    if (!p) return;
    state.picks.set(m.from_player_id, { S: p[1], G: p[2], R: p[3] || 'original' });
    hostSync();
  } else if (m.type === SIG_ROLE) {
    const r = /^role:((?:home|away):(?:C|LW|RW|LD|RD|G))$/.exec(m.text || '');
    if (r) hostSync({ slot: slotOf(m.from_player_id), role: r[1] });
  }
}
function requestRole(role) {
  const l = state.lobby;
  if (!l) return;
  if (isLeader()) hostSync({ slot: slotOf(state.playerId), role });
  else send({ op: 'signal', lobby_id: l.lobby_id, to_player_id: l.host_player_id, type: SIG_ROLE, flag: 0, text: `role:${role}` });
}
function setPick(cls, tok) {
  storePick(cls, tok, roomSet());
  renderRoom();
  if (isLeader()) hostSync();
  else sendPicks(true);
}

$('ready').addEventListener('click', () => {
  const me = humans().find((s) => s.player_id === state.playerId);
  state.wantReady = !(me && me.ready);
  send({ op: 'set_ready', ready: state.wantReady });
});
// The host's own copy of the caps can be ahead of the last lobby_update.
function startMatch(caps) {
  send({ op: 'set_ready', ready: true });   // the leader's Start is its ready
  send({ op: 'start', match_caps: caps });
}
$('start').onclick = () => {
  const l = state.lobby;
  if (!l) return;
  const caps = l.match_caps || {};
  if (serverHosted() && !fits('server', l.player_count + (l.spectator_count || 0))) {
    openHostDialog(state.capacity && state.capacity.server_why);
    return;
  }
  // The server checks again and answers server_host_busy if it has filled up meanwhile.
  startMatch(state.hostCaps ? { ...caps, nhl94: state.hostCaps } : caps);
};
$('leave').onclick = () => { send({ op: 'leave' }); };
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
  $('lobby-view').hidden = false;
  $('room-view').hidden = true;
  $('game-view').hidden = true;
  document.title = "NHL '94 Online";
}
function showRoom() {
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
  state.launch = m;
  send({ op: 'relay_ticket' });
}
function onTicket(t) {
  if (state.launched || !state.launch) return;
  if (!t.ok) {
    state.roomError = { text: `Can’t join the match (${t.error}).`, until: Date.now() + 30000 };
    renderRoomControl();
    return;
  }
  const env = launchEnv(state.launch, { slot: t.slot, relayUrl: RELAY_BASE + t.ticket, sessionId: t.session_id });
  state.launched = true;
  // The room's rosters: a pack set's file goes into the game's file system.
  const id = ROSTERS[rosterSet(normCaps(state.launch.match_caps && state.launch.match_caps.nhl94))].pack;
  if (!id) { startGame(env); return; }
  ensurePack(id).ready.then((p) => {
    if (p.bytes) { startGame(env, (FS) => FS.writeFile(ROSTER_PACK_PATH, p.bytes)); return; }
    state.launched = false;
    state.roomError = { text: `Can’t join the match: can’t load the room’s rosters (${p.error}).`, until: Date.now() + 30000 };
    renderRoomControl();
  });
}

// The game (game.js) with this match's settings; the relay ticket travels in
// env only (never in a URL).
function startGame(env, prepare) {
  $('lobby-view').hidden = true;
  $('room-view').hidden = true;
  $('game-view').hidden = false;
  $('game-status').textContent = 'Loading the game…';
  initGameChat();
  launchGame({
    page: 'online', env, rom: state.rom, prepare,
    // 'auto': keep ticking while the tab is hidden (runner/web_host.js); a
    // stopped peer would stall the whole match.
    pacer: 'auto',
    onStatus: (t) => { $('game-status').textContent = t; },
    onReady: () => { gameBanner('Esc: leave the match · Chat: top right'); },
    onExit: () => backToLobby(),
    leave: {
      label: 'Leave match', question: 'Leave the match?',
      // Who keeps the match clock decides what leaving does to the others.
      note: () => (state.launch.server_host || !state.lobby || state.lobby.host_player_id !== state.playerId
        ? 'You go back to the lobby. The others keep playing; you can’t rejoin this match.'
        : 'Your browser hosts this match: leaving ends it for everyone and closes the room.'),
      onLeave: () => { send({ op: 'leave' }); backToLobby(); },
    },
    measure: { mode: env.NHL94_SEATS !== 'off' ? 'lock' : 'classic', format: env.NHL94_FORMAT || '',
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
function backToLobby() {
  // A fresh page is the cleanest reset of the game module; the ROM stays in IndexedDB.
  state.leaving = true;
  location.reload();
}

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
  for (const [term, control] of [['1 vs 1', 'classic'], ['4 vs 4 and 6 vs 6', 'lock']]) {
    const dt = document.createElement('dt'), dd = document.createElement('dd');
    dt.textContent = term;
    dd.textContent = CONTROL_HELP[control];
    dl.append(dt, dd);
  }
}
connect();

initHeader('lobby');
initRom($('rom'), (r) => {
  state.rom = r.bytes; state.roster = r.roster; state.romFp = r.fp;
  $('open-create').disabled = !state.rom;
  $('rooms-gate').hidden = !!state.rom;
  renderRooms();
  followInvite();
});

// Keyboard keys (keys.js): edited here, written into the game's settings.ini at
// launch. Motion (game.js) is this browser's display setting, shared with practice.
initControls($('controls'));
{
  const label = document.createElement('label');
  label.className = 'motion-row';
  $('controls').append(label);
  initMotion(label);
}
