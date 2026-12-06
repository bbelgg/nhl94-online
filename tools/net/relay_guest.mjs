#!/usr/bin/env node
// relay_guest.mjs -- join a web lobby room (web/app.js, game nhl94-web) as a
// guest, mark ready, and when the host starts, write the runner env for this
// seat. Lets a native runner stand in for a second browser in a test.
//
//   node tools/net/relay_guest.mjs <lobby ws url> <room name> <rom> <out file>
//
// The out file gets shell lines: SLOT=, SLOTS=, SESSION_ID=, OCCUPIED=, URL=.
// The lobby connection stays open until killed (leaving would free the seat).
import { readFileSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';

const [lobbyUrl, roomName, romPath, outFile] = process.argv.slice(2);
if (!outFile) {
  console.error('usage: relay_guest.mjs <lobby ws url> <room name> <rom> <out file>');
  process.exit(2);
}
const GAME = { game_name: 'nhl94-web', game_version: 'web-1' };
const discFp = createHash('sha256').update(readFileSync(romPath)).digest('hex');
const relayBase = lobbyUrl.replace(/\/ws$/, '') + '/relay?t=';
const ws = new WebSocket(lobbyUrl);
const send = (o) => ws.send(JSON.stringify(o));
let launch = null;
let joined = false;

ws.onmessage = (ev) => {
  const m = JSON.parse(ev.data);
  switch (m.op) {
    case 'welcome': send({ op: 'hello', display_name: 'native guest', ...GAME }); break;
    case 'hello_ok': send({ op: 'list', ...GAME }); break;
    case 'lobby_list': {
      if (joined) break;
      const r = (m.lobbies || []).find((x) => (x.name || '').startsWith(roomName));
      if (r) { joined = true; send({ op: 'join', lobby_id: r.lobby_id, disc_fp: discFp, display_name: 'native guest', ...GAME }); }
      else setTimeout(() => send({ op: 'list', ...GAME }), 1000);
      break;
    }
    case 'joined': console.log(`joined seat ${m.local_slot}`); send({ op: 'set_ready', ready: true }); break;
    case 'launch': launch = m; send({ op: 'relay_ticket' }); break;
    case 'relay_ticket': {
      if (!m.ok) { console.error('ticket refused', m.error); process.exit(1); }
      let occ = 0;
      (launch.slots || []).forEach((s, i) => { if (s && s.player_id) occ |= 1 << i; });
      writeFileSync(outFile, [`SLOT=${m.slot}`, `SLOTS=${launch.max_slots}`, `SESSION_ID=${m.session_id}`,
        `OCCUPIED=${occ}`, `URL='${relayBase}${m.ticket}'`].join('\n') + '\n');
      console.log(`launch: seat ${m.slot} of ${launch.max_slots}, session ${m.session_id}`);
      break;
    }
    case 'error': console.error('lobby error', JSON.stringify(m)); if (!launch) { joined = false; } break;
  }
};
ws.onclose = () => { console.log('lobby closed'); process.exit(0); };
setInterval(() => ws.readyState === 1 && send({ op: 'ping' }), 20000);
