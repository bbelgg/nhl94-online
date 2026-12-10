// direct.js -- direct connections between browsers (W2, docs/W2_DIRECT_PLAN.md).
//
// In a player-hosted room with "Direct connections" on, each guest opens a
// WebRTC DataChannel to the host (the seat-0 player) while the room waits. The
// lobby carries the one-message-each-way offer/answer (signal types 150-152,
// no trickle). Both ends ping each other over the channel and the lobby; the
// host sends its lobby round trip to the guest over the channel, and the two
// lobby round trips added stand for the relay path. The guest reports path_report "direct" only
// when its channel is open and no slower than that. At Start the leader's page
// (app.js) decides from the seat rows; at launch the open channels are handed to
// the game through nhl94Boot.direct (release()).
//
//   const d = createDirect({ send, dev, onChange })
//   d.sync({ on, lobbyId, me, hostId, seats })   every room change
//   d.onSignal(m) -> bool                        150-152 handled here
//   d.onPong()                                   the lobby's reply to our ping
//   d.info(pid)                                  { open, rtt } of that player's channel
//   d.mine()                                     a guest's own { state, rtt, relay, path }
//   d.hasOpen(pid)
//   d.release(slots, me)                         -> { channels, missing } and hands the channels over
//   d.closeAll(notify)

export const SIG_OFFER = 150;   // guest -> host: JSON {sdp, gen}
export const SIG_ANSWER = 151;  // host -> guest: JSON {sdp, gen}
export const SIG_CLOSE = 152;   // either way: this exchange is over

const ICE_WAIT_MS = 5000;       // wait this long for candidates, then send what there is
const CONNECT_MS = 25000;       // from the offer to an open channel
const SDP_MAX = 3800;           // the lobby takes 4096 bytes of text
const RETRY_MS = [3000, 6000, 12000, 24000, 48000, 60000];
const REPORT_MS = 60000;        // the lobby keeps a path 120 s
const MARGIN_JOIN_MS = 5;       // direct counts when no more than this slower than the server path
const MARGIN_KEEP_MS = 15;      // ...and keeps counting until it is this much slower
const PING_MS = 1000;
const DEAD_MS = 8000;           // an open channel that answers nothing this long counts as down

const median = (a) => {
  if (!a.length) return null;
  const s = [...a].sort((x, y) => x - y);
  return s[s.length >> 1];
};
const now = () => performance.now();

function gathered(pc) {
  return new Promise((resolve) => {
    if (pc.iceGatheringState === 'complete') { resolve(); return; }
    const done = () => { clearTimeout(t); pc.removeEventListener('icegatheringstatechange', on); resolve(); };
    const on = () => { if (pc.iceGatheringState === 'complete') done(); };
    const t = setTimeout(done, ICE_WAIT_MS);
    pc.addEventListener('icegatheringstatechange', on);
  });
}

// The message text for an SDP, small enough for a signal: TCP candidates go
// first, then IPv6 ones. null when it still doesn't fit.
export function fitSdp(sdp, gen) {
  let lines = sdp.split('\r\n');
  const text = () => JSON.stringify({ sdp: lines.join('\r\n'), gen });
  const size = () => new TextEncoder().encode(text()).length;
  const cand = (l) => l.startsWith('a=candidate:') ? l.split(' ') : null;
  for (const drop of [(f) => f[2].toLowerCase() === 'tcp', (f) => (f[4] || '').includes(':')]) {
    if (size() <= SDP_MAX) break;
    lines = lines.filter((l) => { const f = cand(l); return !(f && drop(f)); });
  }
  return size() <= SDP_MAX ? text() : null;
}

function parseSdpText(text) {
  try {
    const o = JSON.parse(text);
    if (o && typeof o.sdp === 'string' && o.sdp.startsWith('v=0') && o.sdp.length <= 8000 && Number.isFinite(o.gen)) return o;
  } catch (e) { /* not ours */ }
  return null;
}

export function createDirect({ send, dev = false, onChange = () => {} }) {
  const iceServers = dev ? [] : [{ urls: `stun:${location.hostname}:3478` }];
  const S = {
    key: '', on: false, lobbyId: '', me: '', hostId: '', role: 'off', seated: '',
    peers: new Map(),            // pid -> Peer (host: one per guest; guest: one, the host)
    relay: [],                   // lobby round trips (ms)
    relaySent: 0, lobbyPingN: 0,
    reported: '', reportedAt: 0,
    attempts: 0, retryAt: 0,     // guest: failed attempts in a row, and when to try again
    genBase: Date.now(), timer: 0, handed: false,
  };
  const kept = [];               // peer connections handed to the game: must not be collected

  const log = (...a) => console.log('[direct]', ...a);
  const change = () => { try { onChange(); } catch (e) { console.error(e); } };

  function newPeer(pid) {
    return { pid, pc: null, dc: null, gen: 0, state: 'new', startedAt: now(), openAt: 0, rtts: [], hostRelay: null, pingN: 0, pingTick: 0, pings: new Map(), lastPong: 0 };
  }
  function teardown(p, keepPeer) {
    if (p.dc) { p.dc.onopen = p.dc.onclose = p.dc.onmessage = p.dc.onerror = null; try { p.dc.close(); } catch (e) { /* closed */ } }
    if (p.pc) { p.pc.onconnectionstatechange = p.pc.ondatachannel = null; try { p.pc.close(); } catch (e) { /* closed */ } }
    p.dc = p.pc = null;
    p.rtts = []; p.pings.clear(); p.lastPong = 0;
    if (!keepPeer) S.peers.delete(p.pid);
  }
  function fail(p, why) {
    if (p.state === 'failed') return;
    log('channel to', p.pid, 'failed:', why);
    teardown(p, true);
    p.state = 'failed';
    if (S.role === 'guest') {
      S.attempts += 1;
      S.retryAt = now() + RETRY_MS[Math.min(S.attempts - 1, RETRY_MS.length - 1)];
    }
    change();
  }
  function wireChannel(p, dc) {
    p.dc = dc;
    dc.binaryType = 'arraybuffer';
    dc.onopen = () => {
      if (p.dc !== dc) return;
      p.state = 'open';
      p.openAt = now();
      p.lastPong = now();
      if (S.role === 'guest') S.attempts = 0;
      log('channel open to', p.pid);
      pingPeer(p);
      change();
    };
    dc.onclose = () => { if (p.dc === dc && p.state !== 'failed') fail(p, 'channel closed'); };
    dc.onmessage = (ev) => {
      if (typeof ev.data !== 'string') return;
      if (ev.data.startsWith('ping:')) { try { dc.send('pong:' + ev.data.slice(5)); } catch (e) { /* shed */ } }
      else if (ev.data.startsWith('hr:')) {
        // The host's own lobby round trip: the relay path is guest -> server -> host.
        const v = Number(ev.data.slice(3));
        if (Number.isFinite(v) && v >= 0 && v < 10000) p.hostRelay = v;
      } else if (ev.data.startsWith('pong:')) {
        const t0 = p.pings.get(ev.data.slice(5));
        if (t0 === undefined) return;
        p.pings.delete(ev.data.slice(5));
        p.lastPong = now();
        p.rtts.push(now() - t0);
        if (p.rtts.length > 7) p.rtts.shift();
      }
    };
  }
  function pingPeer(p) {
    if (!p.dc || p.dc.readyState !== 'open') return;
    const id = String(++p.pingN);
    p.pings.set(id, now());
    if (p.pings.size > 8) p.pings.delete(p.pings.keys().next().value);
    try { p.dc.send('ping:' + id); } catch (e) { /* shed */ }
  }
  function newPc(p) {
    const pc = new RTCPeerConnection({ iceServers });
    p.pc = pc;
    pc.onconnectionstatechange = () => {
      if (p.pc === pc && (pc.connectionState === 'failed' || pc.connectionState === 'closed')) fail(p, `connection ${pc.connectionState}`);
    };
    return pc;
  }
  const sig = (to, type, text) => send({ op: 'signal', lobby_id: S.lobbyId, to_player_id: to, type, flag: 0, text });

  // Guest: one offer to the host.
  async function offer(p) {
    p.state = 'gathering';
    p.startedAt = now();
    p.gen = Math.max(p.gen + 1, S.genBase++);
    const gen = p.gen;
    let pc = null;
    try {
      pc = newPc(p);
      wireChannel(p, pc.createDataChannel('nhl94', { ordered: false, maxRetransmits: 0 }));
      await pc.setLocalDescription(await pc.createOffer());
      await gathered(pc);
      if (p.pc !== pc) return;
      const text = fitSdp(pc.localDescription.sdp, gen);
      if (!text) { fail(p, 'offer too large'); return; }
      p.state = 'offered';
      sig(p.pid, SIG_OFFER, text);
      change();
    } catch (e) {
      if (p.pc === pc || !pc) fail(p, String(e));
    }
  }
  // Host: answer a guest's offer.
  async function answer(p, o) {
    teardown(p, true);
    p.state = 'gathering';
    p.startedAt = now();
    p.gen = o.gen;
    let pc = null;
    try {
      pc = newPc(p);
      pc.ondatachannel = (ev) => { if (p.pc === pc) wireChannel(p, ev.channel); };
      await pc.setRemoteDescription({ type: 'offer', sdp: o.sdp });
      await pc.setLocalDescription(await pc.createAnswer());
      await gathered(pc);
      if (p.pc !== pc) return;
      const text = fitSdp(pc.localDescription.sdp, o.gen);
      if (!text) { fail(p, 'answer too large'); return; }
      if (p.state === 'gathering') p.state = 'answered';
      sig(p.pid, SIG_ANSWER, text);
      change();
    } catch (e) {
      if (p.pc === pc || !pc) fail(p, String(e));
    }
  }

  function onSignal(m) {
    if (m.type !== SIG_OFFER && m.type !== SIG_ANSWER && m.type !== SIG_CLOSE) return false;
    if (S.handed || !S.on) return true;
    const from = m.from_player_id;
    if (m.type === SIG_OFFER && S.role === 'host') {
      const o = parseSdpText(m.text);
      if (!o || !S.seated.split(',').includes(from) || from === S.me) return true;
      let p = S.peers.get(from);
      if (p && o.gen <= p.gen) return true;   // an older exchange
      if (!p) { p = newPeer(from); S.peers.set(from, p); }
      answer(p, o);
    } else if (m.type === SIG_ANSWER && S.role === 'guest' && from === S.hostId) {
      const p = S.peers.get(from);
      const o = parseSdpText(m.text);
      if (!p || !o || o.gen !== p.gen || p.state !== 'offered' || !p.pc) return true;
      const pc = p.pc;
      p.state = 'connecting';
      pc.setRemoteDescription({ type: 'answer', sdp: o.sdp }).catch((e) => { if (p.pc === pc) fail(p, String(e)); });
    } else if (m.type === SIG_CLOSE) {
      const p = S.peers.get(from);
      if (p && (S.role === 'host' || from === S.hostId)) {
        if (S.role === 'host') { teardown(p, false); }
        else { fail(p, 'closed by the host'); }
        change();
      }
    }
    return true;
  }

  function onPong() {
    if (!S.lobbyPingAt) return;
    S.relay.push(now() - S.lobbyPingAt);
    if (S.relay.length > 7) S.relay.shift();
    S.lobbyPingAt = 0;
  }

  // The guest's path through the server is guest -> lobby -> host: its own lobby
  // round trip plus the host's (sent over the channel). Until the host's number
  // arrives, only our own (which understates it, so it errs toward the server).
  function relayEstimate(p) {
    const r = median(S.relay);
    return r === null ? null : r + (p && p.hostRelay != null ? p.hostRelay : 0);
  }
  // What a guest reports: null while undecided.
  function decide() {
    const p = S.peers.get(S.hostId);
    if (!p) return null;
    if (p.state === 'failed') return 'fail';
    if (p.state !== 'open') return null;
    const d = median(p.rtts), r = relayEstimate(p);
    if (d === null) return null;
    if (now() - p.lastPong > DEAD_MS) return 'fail';
    if (r === null || S.relay.length < 2) return null;
    return d <= r + (S.reported === 'direct' ? MARGIN_KEEP_MS : MARGIN_JOIN_MS) ? 'direct' : 'fail';
  }

  function tick() {
    if (!S.on || S.handed) return;
    const t = now();
    if (S.role === 'guest') {
      const p = S.peers.get(S.hostId);
      if (p && p.state === 'failed' && t >= S.retryAt) { p.state = 'new'; offer(p); }
    }
    // The lobby round trip (both ends): one ping at a time, every third second (and fast at first).
    if (!S.lobbyPingAt || t - S.lobbyPingAt > 4000) {
      if (S.relay.length < 3 || ++S.lobbyPingN % 3 === 0) { S.lobbyPingAt = t; send({ op: 'ping' }); }
    }
    const hr = S.role === 'host' ? median(S.relay) : null;
    for (const p of S.peers.values()) {
      if (['gathering', 'offered', 'answered', 'connecting'].includes(p.state) && t - p.startedAt > CONNECT_MS + ICE_WAIT_MS) fail(p, 'timed out');
      if (p.state === 'open') {
        if (p.rtts.length < 5 || p.pingTick++ % 2 === 0) pingPeer(p);
        if (hr !== null && p.dc) { try { p.dc.send('hr:' + Math.round(hr)); } catch (e) { /* shed */ } }
      }
    }
    if (S.role === 'guest') {
      const path = decide();
      if (path && (path !== S.reported || t - S.reportedAt > REPORT_MS)) {
        S.reported = path;
        S.reportedAt = t;
        send({ op: 'path_report', path });
        change();
      }
    }
    change();
  }

  // Called on every room change.
  function sync({ on, lobbyId, me, hostId, seats }) {
    if (S.handed) return;
    const seatList = seats.filter(Boolean);
    const seated = seatList.includes(me);
    const role = !on || !seated ? 'off' : me === hostId ? 'host' : 'guest';
    const key = [role, lobbyId, hostId].join('|');
    if (key !== S.key) {
      closeAll(role === 'off' && S.lobbyId === lobbyId);   // p2p turned off here: tell the other end
      S.key = key; S.role = role; S.on = role !== 'off';
      S.lobbyId = lobbyId; S.me = me; S.hostId = hostId;
      S.attempts = 0; S.retryAt = 0; S.relay = []; S.lobbyPingAt = 0; S.reported = ''; S.reportedAt = 0;
      if (S.on) S.timer = setInterval(tick, PING_MS);
      if (role === 'guest') { const p = newPeer(hostId); S.peers.set(hostId, p); offer(p); }
    }
    const sig2 = seatList.join(',');
    if (S.on && sig2 !== S.seated) {
      // The lobby clears every seat's path when anyone joins or leaves: report again.
      S.reportedAt = 0;
      S.seated = sig2;
      if (S.role === 'host') for (const [pid, p] of S.peers) if (!seatList.includes(pid)) teardown(p, false);
    }
    S.seated = sig2;
  }

  function closeAll(notify) {
    if (S.handed) return;
    clearInterval(S.timer);
    S.timer = 0;
    for (const p of [...S.peers.values()]) {
      if (notify && S.on && p.pc && S.lobbyId) sig(p.pid, SIG_CLOSE, '');
      teardown(p, false);
    }
    S.on = false;
    S.key = '';
    S.role = 'off';
    change();
  }

  const info = (pid) => {
    const p = S.peers.get(pid);
    const open = !!p && p.state === 'open' && p.dc && p.dc.readyState === 'open' && now() - p.lastPong <= DEAD_MS;
    return { open, state: p ? p.state : 'none', rtt: p ? median(p.rtts) : null };
  };
  const hasOpen = (pid) => info(pid).open;
  function mine() {
    const p = S.peers.get(S.hostId);
    const path = S.reported;
    return { role: S.role, state: p ? p.state : 'none', rtt: p ? median(p.rtts) : null, relay: relayEstimate(p), path };
  }

  // Launch: the open channels by wire slot (player-hosted rooms: slot = lobby
  // seat; the host is slot 0), handed over for good. slots: the launch's seat
  // table. A channel that isn't open comes back in `missing` (that seat's player).
  function release(slots, me) {
    const channels = {}, missing = [];
    if (!S.on) return { channels, missing: ['direct connections were off'] };
    const take = (key, pid) => {
      const p = S.peers.get(pid);
      if (p && p.dc && p.dc.readyState === 'open') channels[key] = p.dc;
      else missing.push(pid);
    };
    if (S.role === 'host') {
      (slots || []).forEach((s, i) => { if (s && s.player_id && s.player_id !== me) take(String(i), s.player_id); });
    } else if (S.role === 'guest') take('0', S.hostId);
    clearInterval(S.timer);
    S.timer = 0;
    for (const p of S.peers.values()) {
      if (p.pc) { p.pc.onconnectionstatechange = p.pc.ondatachannel = null; kept.push(p.pc); }
      // The engine sets onmessage itself; the page reads nothing more.
      if (p.dc) p.dc.onopen = p.dc.onclose = p.dc.onmessage = p.dc.onerror = null;
    }
    S.handed = true;
    S.on = false;
    return { channels, missing };
  }

  return { sync, onSignal, onPong, info, hasOpen, mine, release, closeAll };
}
