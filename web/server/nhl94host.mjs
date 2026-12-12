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
// path and never served. The players' browsers use their own. A room on a
// custom ROM (caps nhl94.rom.sha, docs/CUSTOM_ROMS_PLAN.md) gets the image its
// leader uploaded (the lobby copies it into the room's scratch directory) instead:
// run only inside the lobby's sandbox (node --permission: reads its own files,
// writes only the scratch directory), only when its SHA-256 is the one the room
// names, and the game itself decides whether it runs it.
//
// Files: nhl94srv.js + nhl94srv.wasm beside this script (or NHL94_HOST_GAME_DIR),
// launch_env.js beside it or one directory up (the repo's web/). A room on a
// roster pack set (launch_env.js ROSTERS) loads <id>.n94r from rosters/ beside
// this script or /opt/nhl94-rosters (the directory the site serves them from).

import { readFileSync, existsSync, mkdtempSync, rmSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { createHash } from 'node:crypto';

const HERE = dirname(fileURLToPath(import.meta.url));
// A room's match never runs longer than this: the lobby kills the process when
// the room goes, but a stuck match must not hold a core forever either.
const MAX_HOURS = Number(process.env.NHL94_HOST_MAX_HOURS) || 4;

const log = (...a) => console.log(new Date().toISOString(), 'nhl94host:', ...a);
const die = (msg) => { log('error:', msg); process.exit(2); };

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

const { launchEnv, romProblem, normCaps, ROSTERS, rosterSet, rosterPackFile, rosterPackImage } = await loadLaunchEnv();
const image = readFileSync(rom);
const named = launch.match_caps && launch.match_caps.nhl94 && launch.match_caps.nhl94.rom;
const customSha = named && typeof named === 'object' && typeof named.sha === 'string' ? named.sha : '';
if (customSha && !/^[0-9a-f]{64}$/.test(customSha)) die('the room names a custom ROM with a malformed SHA-256');
// A custom ROM is code a player chose: run it only inside the lobby's sandbox (Node's permission model).
if (customSha && !process.permission) die('a custom ROM room needs the sandbox (the lobby runs node --permission)');
if (customSha) {
  const sha = createHash('sha256').update(image).digest('hex');
  if (sha !== customSha) die(`${rom} is not the room's custom ROM (SHA-256 ${sha}, the room names ${customSha})`);
} else {
  const bad = romProblem(image);
  if (bad) die(`${rom} is not the NHL Hockey '94 cartridge image: ${bad}`);
}

const gameDir = process.env.NHL94_HOST_GAME_DIR || HERE;
const game = join(gameDir, 'nhl94srv.js');
if (!existsSync(game)) die(`${game} is missing (build: gen_ninja.py <NHL94Recomp> server)`);

const env = launchEnv(launch, { slot: 0, relayUrl, sessionId: sessionId ?? launch.session_id });
// The room's rosters: the same pack every seat's page fetched, checked by its id.
const rosters = rosterSet(normCaps(launch.match_caps && launch.match_caps.nhl94));
const packId = ROSTERS[rosters].pack;
if (packId) {
  const file = rosterPackFile(packId);
  const path = [join(HERE, 'rosters', file), join('/opt/nhl94-rosters', file)].find((p) => existsSync(p));
  if (!path) die(`roster pack ${file} (${ROSTERS[rosters].name}) not found in ${join(HERE, 'rosters')} or /opt/nhl94-rosters`);
  if (!rosterPackImage(new Uint8Array(readFileSync(path)), packId)) die(`${path} is not the roster pack ${packId}`);
  env.NHL94_ROSTER_PACK = path;   // NODERAWFS: the game opens the real file
}
// Headless: no window, no audio device, no gamepads; paced to the wall clock
// (web_host.js 'node' pacer), not run as fast as it can.
env.GENESIS_WASM_HEADLESS = '1';
env.GENESIS_WASM_PACED = '1';
env.SDL_AUDIODRIVER = 'dummy';
// Nobody sees this process's picture: no per-player camera view (each view is
// extra speculative ticks on a saved copy of the state, thrown away) and no
// drawing of the live tick (status only, as a rollback replay runs). Neither
// changes the match: the views never touch it, and every human seat shows a
// different view while agreeing on it.
env.NHL94_VIEW = 'off';
env.GENESIS_NO_DRAW = '1';
// Settings, SRAM and evidence files go to a scratch dir that dies with the room: the
// lobby's (NHL94_HOST_SCRATCH, the only place a sandboxed authority may write; the lobby
// removes it), or one of our own.
const ownDir = !process.env.NHL94_HOST_SCRATCH;
const userDir = ownDir ? mkdtempSync(join(tmpdir(), 'nhl94host-')) : process.env.NHL94_HOST_SCRATCH;
env.GENESIS_USER_DIR = userDir;
const cleanup = () => { if (ownDir) try { rmSync(userDir, { recursive: true, force: true }); } catch {} };
process.on('exit', cleanup);
for (const sig of ['SIGTERM', 'SIGINT', 'SIGHUP']) process.on(sig, () => { log('stopping on', sig); process.exit(0); });

const seats = (launch.slots || []).filter((s) => s && s.player_id).length;
log(`room ${lobbyId} session ${sessionId}: ${seats} human seat(s) of ${launch.max_slots}, `
  + `wire slots ${env.GENESIS_NET_SLOTS}, ports ${env.GENESIS_NET_SLOT_PORTS}, format ${env.NHL94_FORMAT}, seats ${env.NHL94_SEATS}, `
  + `rosters ${rosters}${customSha ? `, custom ROM ${customSha.slice(0, 12)}` : ''}`);

setTimeout(() => { log(`stopping: the match ran ${MAX_HOURS} h`); process.exit(0); }, MAX_HOURS * 3600e3).unref();

// The game reads the GENESIS_/SDL_/RNET_/NHL94_ environment (server_pre.js) and
// its arguments from process.argv; it ends the process when the match ends
// (EXIT_RUNTIME).
for (const [k, v] of Object.entries(env)) process.env[k] = v;
process.argv = [process.argv[0], game, rom];
createRequire(import.meta.url)(game);
