// measure.js -- what a game in this browser measured, kept for the test page.
//
// While a game runs (practice or online), every 30 seconds the page reads the
// runner's frame pacing counters (runner/web_host.js stats()) and the audio
// bridge's (genesis_web_audio_report), stores one row in localStorage and
// starts the next window. test.html lists the rows so a tester can send them
// with their report; nothing leaves the browser unless they press Send there.
// report() in the console still prints the current window, as before.

export const MEASURE_KEY = 'nhl94.measure';
const WINDOW_MS = 30000, KEEP = 400;

export function loadMeasurements() {
  try { const a = JSON.parse(localStorage.getItem(MEASURE_KEY) || '[]'); return Array.isArray(a) ? a : []; }
  catch (e) { return []; }
}
export function clearMeasurements() { localStorage.removeItem(MEASURE_KEY); }

// page: 'practice' | 'online'. env: the game's launch env (it carries the
// settings that matter here). extra: anything else worth keeping (mode, format).
export function startMeasuring(page, env, extra = {}) {
  const game = Date.now().toString(36);          // groups the rows of one game
  const settings = {
    timing: env.NHL94_CPU_HEADROOM === '1' ? 'original' : 'smooth',
    clock: env.GENESIS_TICK_HZ === '60' ? '60' : 'console',
    motion: env.GENESIS_VIEW_INTERP || 'standard',
    lock: new URLSearchParams(location.search).get('lock') !== '0',
    ...extra,
  };
  let hidden = document.hidden, prevAudio = null, started = 0;
  const onVis = () => { if (document.hidden) hidden = true; };
  document.addEventListener('visibilitychange', onVis);

  function sample(store) {
    const host = window.Module && Module.webHost;
    if (!host || !host.stats) return null;
    const s = host.stats();
    let a = null;
    try { a = JSON.parse(Module.ccall('genesis_web_audio_report', 'string')); } catch (e) { /* not up yet */ }
    const under = a && a.open ? a.underruns : null;
    const row = {
      t: new Date().toISOString(), game, page, ...settings,
      secs: started ? Math.round((performance.now() - started) / 1000) : 0,
      hidden,
      screen_hz: +(s.refresh_hz || 0).toFixed(2), tick_hz: s.tick_hz, lock_k: s.lock_k,
      slips: s.slips_behind + s.slips_ahead, frames: s.frames,
      p50: +s.p50.toFixed(1), p99: +s.p99.toFixed(1), max: +s.max.toFixed(1),
      resyncs: s.resyncs, late: s.late,
      audio_fill_ms: a && a.open ? +(+a.fill_ms).toFixed(1) : null,
      audio_target_ms: a && a.open ? a.target_ms : null,
      audio_underruns: under == null || prevAudio == null ? null : under - prevAudio,   // this window's
    };
    if (under != null) prevAudio = under;
    host.resetStats();
    started = performance.now();
    hidden = document.hidden;
    if (store && row.frames > 0 && row.secs > 0) {
      const all = loadMeasurements();
      all.push(row);
      try { localStorage.setItem(MEASURE_KEY, JSON.stringify(all.slice(-KEEP))); } catch (e) { /* full: skip */ }
    }
    return row;
  }

  // The first sample only starts the first window (boot and menus are noise).
  const boot = setInterval(() => { if (window.Module && Module.webHost && Module.webHost.stats) { clearInterval(boot); sample(false); } }, 1000);
  setInterval(() => { if (started) sample(true); }, WINDOW_MS);
  window.report = () => { const r = sample(true); if (r) console.table(r); return r; };
}
