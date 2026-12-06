#!/usr/bin/env node
// relay_room.mjs -- open a lobby room carried by the server's WebSocket relay
// (recomp-net-server ws_relay.rs), seat N players, start it, and print one
// relay URL per seat. The lobby connections stay open until this process is
// killed (a host that disconnects closes the room).
//
//   node tools/net/relay_room.mjs <lobby ws url> <seats> <out file>
//   e.g. node tools/net/relay_room.mjs ws://127.0.0.1:8765/ws 12 /tmp/relay.env
//
// The out file gets lines "SESSION_ID=<n>" and "URL_<slot>=<relay url>".
import { writeFileSync } from 'node:fs';

const [lobbyUrl, seatsArg, outFile] = process.argv.slice(2);
if (!lobbyUrl || !seatsArg || !outFile) {
  console.error('usage: relay_room.mjs <lobby ws url> <seats> <out file>');
  process.exit(2);
}
const seats = Number(seatsArg);
const relayBase = lobbyUrl.replace(/\/ws$/, '').replace(/\/$/, '') + '/relay?t=';
const GAME = { game_name: 'nhl94-relaytest', game_version: 'relay-1' };

function client(name) {
  const ws = new WebSocket(lobbyUrl);
  const waiters = [];
  const c = {
    ws,
    send: (o) => ws.send(JSON.stringify(o)),
    // Resolve with the next message whose op matches (or an error for it).
    next: (op) => new Promise((res, rej) => waiters.push({ op, res, rej })),
  };
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    for (let i = 0; i < waiters.length; i++) {
      const w = waiters[i];
      if (m.op === w.op || (m.op === 'error' && m.request_op === w.op)) {
        waiters.splice(i, 1);
        (m.op === 'error' || m.ok === false ? w.rej : w.res)(m);
        return;
      }
    }
  };
  c.ready = new Promise((res) => (ws.onopen = res)).then(async () => {
    await c.next('welcome');
    c.send({ op: 'hello', display_name: name, ...GAME });
    await c.next('hello_ok');
  });
  return c;
}

const host = client('host');
await host.ready;
host.send({
  op: 'create', name: 'relay test', ...GAME, max_slots: seats,
  match_caps: { v: 1, relay_via: 'server' },
});
const created = await host.next('created');
const lobbyId = created.lobby_id;
const guests = [];
for (let k = 1; k < seats; k++) {
  const g = client('p' + k);
  await g.ready;
  g.send({ op: 'join', lobby_id: lobbyId, ...GAME });
  const j = await g.next('joined');
  if (j.local_slot !== k) throw new Error(`guest ${k} got seat ${j.local_slot}`);
  guests.push(g);
}
const everyone = [host, ...guests];
const launches = everyone.map((c) => c.next('launch'));
host.send({ op: 'start', match_caps: { v: 1, relay_via: 'server' } });
const launch = (await Promise.all(launches))[0];
const lines = [`SESSION_ID=${launch.session_id}`];
for (const c of everyone) {
  c.send({ op: 'relay_ticket' });
  const t = await c.next('relay_ticket');
  lines.push(`URL_${t.slot}=${relayBase}${t.ticket}`);
}
writeFileSync(outFile, lines.join('\n') + '\n');
console.log(`room ${lobbyId} session ${launch.session_id}: ${seats} tickets in ${outFile}`);
// Keep the lobby sockets (the room) alive until killed.
setInterval(() => host.send({ op: 'ping' }), 20000);
