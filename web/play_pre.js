// play_pre.js -- Module setup for the playable web build (W1; docs/WEB_BUILD.md).
//
// The page (web/index.html) puts globalThis.nhl94Boot = { rom, args, env,
// prepare(FS) } in place BEFORE it loads nhl94play.js. The ROM bytes come from
// the player's own file (IndexedDB on this device); this script never fetches
// one, and the origin must not serve one.
//
//   /rom/NHL94.bin   MEMFS, the player's ROM for this session only
//   /persist         IDBFS: settings.ini, nhl94-control.ini, SRAM, states
//                    (GENESIS_USER_DIR); synced back periodically + on pagehide
var nhl94Boot = globalThis.nhl94Boot;
Module.canvas = Module.canvas || document.getElementById('canvas');
Module.preRun = (Module.preRun || []).concat([() => {
  ENV.GENESIS_USER_DIR = '/persist';
  ENV.GENESIS_NO_LAUNCHER = '1';
  for (const k in (nhl94Boot.env || {})) ENV[k] = String(nhl94Boot.env[k]);
  FS.mkdir('/rom');
  FS.writeFile('/rom/NHL94.bin', nhl94Boot.rom);
  FS.mkdir('/persist');
  FS.mount(IDBFS, {}, '/persist');   // -lidbfs.js
  addRunDependency('nhl94-persist');
  FS.syncfs(true, (err) => {
    if (err) console.warn('IDBFS load failed', err);
    try { if (nhl94Boot.prepare) nhl94Boot.prepare(FS); } catch (e) { console.error(e); }
    removeRunDependency('nhl94-persist');
  });
}]);
Module.onRuntimeInitialized = () => {
  let syncing = false;
  const persist = () => {
    if (syncing) return;
    syncing = true;
    FS.syncfs(false, (err) => { syncing = false; if (err) console.warn('IDBFS save failed', err); });
  };
  Module.nhl94Persist = persist;
  setInterval(persist, 10000);
  addEventListener('pagehide', persist);
  addEventListener('visibilitychange', () => { if (document.hidden) persist(); });
  if (nhl94Boot.onReady) nhl94Boot.onReady(Module);
  Module.callMain(nhl94Boot.args || ['/rom/NHL94.bin']);
};
