// Driver for toy_jspi.c: JS owns the frame loop; the game is a JSPI-promising
// export that suspends in js_yield until the driver resolves it.
let resumeGame = null, yielded = null;
Module.onYield = () => new Promise((res) => { resumeGame = res; if (yielded) { const y = yielded; yielded = null; y(); } });
const waitYield = () => new Promise((res) => { yielded = res; });

Module.onRuntimeInitialized = async () => {
  const input = (f) => (Math.imul(f, 2654435761) ^ 0xA5A5) >>> 0;
  let frame = 0;
  const step = async () => { Module._set_input(input(frame++)); const w = waitYield(); const r = resumeGame; resumeGame = null; r(); await w; };
  // start the game; it runs to its first yield
  let w = waitYield();
  Module._game_run();            // returns a promise (JSPI export); never resolves
  await w;
  for (let i = 0; i < 23; i++) await step();
  const len = Module._snap_save();
  const f0 = frame;
  const ref = [];
  for (let i = 0; i < 200; i++) { await step(); ref.push(Module._state_hash()); }
  Module._snap_load();
  frame = f0;
  let bad = -1;
  for (let i = 0; i < 200; i++) { await step(); if (Module._state_hash() !== ref[i]) { bad = i; break; } }
  console.log(`[jspi] shadow stack snapshot ${len} B -> ${bad < 0 ? 'IDENTICAL' : 'MISMATCH (first bad replay frame ' + bad + ')'}`);
  // timing: resume+yield round trip through the JS event loop
  const t0 = performance.now();
  for (let i = 0; i < 20000; i++) await step();
  console.log(`[jspi] ${((performance.now() - t0) * 1000 / 20000).toFixed(3)} us per resume+yield round trip (promise/microtask hop)`);
  process.exit(0);
};
