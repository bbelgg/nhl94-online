// Pre-js of the 'server' variant (gen_ninja.py): the netplay game run headless
// under Node as a server-hosted room's match authority (wire slot 0, no human).
// Same environment pass-through as node_pre.js; the clock is web_host.js's
// 'node' pacer (setTimeout at each tick boundary), so the process holds 60 Hz
// on the wall clock and idles between ticks.
Module.preRun = (Module.preRun || []).concat([() => {
  if (typeof process === 'undefined') return;
  for (const k of Object.keys(process.env))
    if (/^(GENESIS_|SDL_|RNET_|NHL94_)/.test(k)) ENV[k] = process.env[k];
}]);
Module.webHostPacer = 'node';
// A late timer runs the ticks it owes; up to 8 in one callback before the
// pacer gives up on them (resync) -- a GC pause must not shift the room's clock.
Module.webHostMaxPerRaf = 8;
// The relay link needs a WebSocket (Node >= 22 has one built in).
if (typeof globalThis.WebSocket === 'undefined')
  throw new Error('nhl94srv: this Node has no global WebSocket (Node 22 or newer is needed)');
if (typeof globalThis.screen === 'undefined')
  globalThis.screen = { width: 1920, height: 1080, availWidth: 1920, availHeight: 1080 };
