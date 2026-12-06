#!/usr/bin/env node
// A server-hosted room's match authority (docs/HOST_AUTHORITY_PLAN.md §8).
//
// recomp-net-server starts one of these per started server-hosted room:
//
//   $NHL94_HOST_NODE --no-warnings $NHL94_HOST_LAUNCHER   (env: PATH, HOME only)
//   stdin: {"launch": <the room's launch message>, "relay_url": "ws://127.0.0.1:<port>/relay?t=<slot-0 ticket>",
//           "rom": "<the operator's cartridge image>", "lobby_id": "...", "session_id": <n>}
//
// It runs the netplay game headless (nhl94srv.js: gen_ninja.py's 'server'
// variant) as wire slot 0, a slot that plays no player, with the same launch
// environment every human seat builds (../launch_env.js), so all images match.
// The game runs in THIS process: the lobby stops a room with SIGKILL, which a
// child process would outlive.
//
// The cartridge image is the server operator's own copy, read from a local
// path and never served. The players' browsers use their own.
//
// Files: nhl94srv.js + nhl94srv.wasm beside this script (or NHL94_HOST_GAME_DIR),
// launch_env.js beside it or one directory up (the repo's web/).

import { readFileSync, existsSync, mkdtempSync, rmSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import zlib from 'node:zlib';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROM_CRC32 = 0x9438f5dd;
const ROM_SIZE = 0x100000;
// A room's match never runs longer than this: the lobby kills the process when
// the room goes, but a stuck match must not hold a core forever either.
const MAX_HOURS = Number(process.env.NHL94_HOST_MAX_HOURS) || 4;

const log = (...a) => console.log(new Date().toISOString(), 'nhl94host:', ...a);
const die = (msg) => { log('error:', msg); process.exit(2); };

function crc32(buf) {
  if (typeof zlib.crc32 === 'function') return zlib.crc32(buf) >>> 0;
  let c, crc = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    c = (crc ^ buf[i]) & 0xff;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    crc = (crc >>> 8) ^ c;
  }
  return (crc ^ 0xffffffff) >>> 0;
}

async function readStdin() {
  const parts = [];
  for await (const p of process.stdin) parts.push(p);
  return Buffer.concat(parts).toString('utf8');
}

async function loadLaunchEnv() {
  for (const p of [join(HERE, 'launch_env.js'), join(HERE, '..', 'launch_env.js')])
    if (existsSync(p)) return import(pathToFileURL(p).href);
  die('launch_env.js not found beside the launcher or one directory up');
}

const req = JSON.parse(await readStdin() || 'null') || die('no launch request on stdin');
const { launch, relay_url: relayUrl, rom, lobby_id: lobbyId, session_id: sessionId } = req;
if (!launch || !relayUrl || !rom) die('the launch request needs launch, relay_url and rom');
if (!launch.server_host) die('the room is not server-hosted');

const image = readFileSync(rom);
if (image.length !== ROM_SIZE || crc32(image) !== ROM_CRC32)
  die(`${rom} is not the NHL Hockey '94 cartridge image (size ${image.length}, CRC ${crc32(image).toString(16)})`);

const gameDir = process.env.NHL94_HOST_GAME_DIR || HERE;
const game = join(gameDir, 'nhl94srv.js');
if (!existsSync(game)) die(`${game} is missing (build: gen_ninja.py <NHL94Recomp> server)`);

const { launchEnv } = await loadLaunchEnv();
const env = launchEnv(launch, { slot: 0, relayUrl, sessionId: sessionId ?? launch.session_id });
// Headless: no window, no audio device, no gamepads; paced to the wall clock
// (web_host.js 'node' pacer), not run as fast as it can.
env.GENESIS_WASM_HEADLESS = '1';
env.GENESIS_WASM_PACED = '1';
env.SDL_AUDIODRIVER = 'dummy';
// Settings, SRAM and evidence files go to a scratch dir that dies with the room.
const userDir = mkdtempSync(join(tmpdir(), 'nhl94host-'));
env.GENESIS_USER_DIR = userDir;
const cleanup = () => { try { rmSync(userDir, { recursive: true, force: true }); } catch {} };
process.on('exit', cleanup);
for (const sig of ['SIGTERM', 'SIGINT', 'SIGHUP']) process.on(sig, () => { log('stopping on', sig); process.exit(0); });

const seats = (launch.slots || []).filter((s) => s && s.player_id).length;
log(`room ${lobbyId} session ${sessionId}: ${seats} human seat(s) of ${launch.max_slots}, `
  + `wire slots ${env.GENESIS_NET_SLOTS}, ports ${env.GENESIS_NET_SLOT_PORTS}, format ${env.NHL94_FORMAT}, seats ${env.NHL94_SEATS}`);

setTimeout(() => { log(`stopping: the match ran ${MAX_HOURS} h`); process.exit(0); }, MAX_HOURS * 3600e3).unref();

// The game reads the GENESIS_/SDL_/RNET_/NHL94_ environment (server_pre.js) and
// its arguments from process.argv; it ends the process when the match ends
// (EXIT_RUNTIME).
for (const [k, v] of Object.entries(env)) process.env[k] = v;
process.argv = [process.argv[0], game, rom];
createRequire(import.meta.url)(game);
