// web_host.js -- browser host loop for the WASM runner (W1).
//
// main.c's frame loop calls host_frame_yield() at the top of every iteration
// (only on __EMSCRIPTEN__ and only when presenting; headless/benchmark runs
// keep the plain loop). It is an async import: main() unwinds to JS through
// Emscripten's own Asyncify machinery and is rewound when the pacer below
// resolves the returned promise. Nothing else on the host side blocks:
// SDL_HINT_EMSCRIPTEN_ASYNCIFY=0 keeps SDL_Delay / GL swaps from sleeping and
// genesis_host_wait_until is a no-op on the web.
//
// The game fiber (fiber_wasm_asym.js) is independent: its gfib_yield unwinds
// only the fiber, inside one host frame, with Emscripten's Asyncify state
// Normal. host_frame_yield is only ever reached outside the fiber.
//
// Pacing: one guest tick per 1/59.92 s of requestAnimationFrame time. A rAF
// callback runs every tick that is due (at most maxPerRaf); a tab that was
// hidden or stalled resyncs instead of fast-forwarding.
addToLibrary({
  $webHost: {
    hz: 53693175 / (3420 * 262),   // NTSC Genesis frame rate, 59.9227 Hz
    maxPerRaf: 4,
    resolve: null, budget: 0, started: false, t0: 0, ticks: 0, resumeAt: 0,
    // Netplay time sync (host_pace): ticks owed back to back, paid at most
    // bonusPerRaf per clock callback so a catch-up never freezes the page.
    // bonusDue counts paid-out extras not yet run: host_tick_is_bonus marks
    // that many ticks as surplus, so main.c can discard their sound and the
    // audio stream stays at wall-clock rate (HOST_AUTHORITY_PLAN.md 3a).
    bonus: 0, bonusPerRaf: 2, bonusDue: 0,
    // host_rate: the tick-rate nudge (ppm, |v| <= 4000), applied one tick's
    // share at a time by moving the clock origin t0. rateNet sums it (ms).
    rateNet: 0,
    // Host-frame cost (resume -> next yield), ms; ring of the last N.
    ring: null, ringN: 0,   // Float64Array(4096), made on first use
    // (a typed array in a library object does not survive Emscripten's serialisation)
    frames: 0, rafs: 0, resyncs: 0, late: 0,
    // High-refresh view pictures (SMOOTH_PLAY_PLAN.md lever F): with `interp`
    // on (main.c, host_interp_enable), a rAF with no tick due still wakes the
    // game for a picture only (host_frame_yield returns 1). `phase` is where
    // the latest rAF fell, in ticks since the newest due tick's boundary.
    // Only on a display clearly faster than the tick rate (rafMs, the rAF
    // period's running mean): at ~60 Hz an in-between picture never fits.
    interp: false, phase: 0, pictureOnly: false, ipFrames: 0, ipMs: 0, lastT: 0, rafMs: 0,
    fastDisplay() { return this.interp && !this.onTimer && this.rafMs > 0 && this.rafMs < 1000 / 75; },
    record(ms) { if (!this.ring) this.ring = new Float64Array(4096); this.ring[this.ringN++ % this.ring.length] = ms; this.frames++; },
    stats() {
      const n = this.ring ? Math.min(this.ringN, this.ring.length) : 0;
      const a = n ? Array.from(this.ring.subarray(0, n)).sort((x, y) => x - y) : [];
      const q = (p) => n ? a[Math.min(n - 1, Math.floor(p * n))] : 0;
      return { frames: this.frames, rafs: this.rafs, resyncs: this.resyncs, late: this.late,
               rate_net_ms: this.rateNet,
               raf_hz: this.rafMs ? 1000 / this.rafMs : 0, picture_only: this.ipFrames, picture_only_mean: this.ipFrames ? this.ipMs / this.ipFrames : 0,
               samples: n, mean: n ? a.reduce((s, x) => s + x, 0) / n : 0,
               p50: q(0.5), p99: q(0.99), max: n ? a[n - 1] : 0 };
    },
    resetStats() { this.ringN = 0; this.frames = 0; this.rafs = 0; this.resyncs = 0; this.late = 0; this.ipFrames = 0; this.ipMs = 0; },
    wake(v) {
      const r = this.resolve;
      if (!r) return;
      this.resolve = null;
      this.resumeAt = performance.now();
      this.pictureOnly = v === 1;
      r(v === 1 ? 1 : 0);
    },
    raf(t) {
      this.next();
      this.rafs++;
      if (this.lastT && t - this.lastT > 1 && t - this.lastT < 50)
        this.rafMs = this.rafMs ? this.rafMs * 0.95 + (t - this.lastT) * 0.05 : t - this.lastT;
      this.lastT = t;
      let due = Math.floor((t - this.t0) * this.hz / 1000) - this.ticks;
      if (due <= 0) {
        if (this.resolve && this.fastDisplay()) {
          this.phase = Math.max(0, Math.min(0.999, (t - this.t0) * this.hz / 1000 - this.ticks));
          this.wake(1);
        }
        return;
      }
      if (due > this.maxPerRaf) {          // hidden tab / long stall: resync
        if (due > 2 * this.maxPerRaf) { this.resyncs++; } else { this.late++; }
        this.t0 = t - (this.ticks + 1) * 1000 / this.hz;
        due = 1;
      }
      this.ticks += due;                   // wall-clock ticks only
      if (this.bonus > 0) {                // + catch-up ticks, on top of the clock
        const b = Math.min(this.bonus, this.bonusPerRaf);
        this.bonus -= b;
        this.bonusDue += b;
        due += b;
      }
      this.budget += due;
      this.phase = Math.max(0, Math.min(0.999, (t - this.t0) * this.hz / 1000 - this.ticks));
      if (this.resolve) { this.budget--; this.wake(0); }
    },
    // Clock source. 'raf' (default): requestAnimationFrame, which also stops
    // the game in a hidden tab. 'timer' (dev only, Module.webHostPacer or the
    // page's ?pacer=timer): a MessageChannel loop polling performance.now(),
    // which keeps full speed in a background/headless page for tests and
    // measurements; it burns a core while it waits. 'auto' (online matches):
    // rAF while the page is painting, the timer loop while it is not (hidden
    // tab, minimised or occluded window: rAF stops, and visibilityState does
    // not always say so) -- a peer that stopped ticking would stall every
    // other seat of the match. A free-running rAF probe stamps `lastRaf`; a
    // watchdog switches clocks when it goes quiet or comes back. One callback
    // is outstanding at a time; a switch bumps `gen` so the callback scheduled
    // under the old clock is dropped.
    // 'node' (the server-side match authority, Module.webHostPacer): no rAF,
    // no document. A setTimeout aimed at the next tick boundary; raf() counts
    // due ticks from the absolute clock, so a timer that fires late runs the
    // ticks it owes and lateness never accumulates. The process idles between
    // ticks instead of spinning like 'timer'.
    mode: 'raf', chan: null, gen: 0, lastRaf: 0, onTimer: false,
    hiddenNow() {
      if (this.mode === 'node') return false;
      if (this.mode === 'timer') return true;
      if (this.mode !== 'auto') return false;
      return document.hidden || performance.now() - this.lastRaf > 120;
    },
    reclock() {
      const t = this.hiddenNow();
      if (t !== this.onTimer) { this.onTimer = t; this.gen++; this.next(); }
    },
    next() {
      const g = this.gen;
      if (this.mode === 'node') {
        const now = performance.now(), per = 1000 / this.hz;
        const at = this.t0 + (Math.floor((now - this.t0) / per) + 1) * per;
        setTimeout(() => { if (g === webHost.gen) webHost.raf(performance.now()); }, Math.max(0, at - now));
        return;
      }
      if (this.hiddenNow()) this.chan.port2.postMessage(g);
      else requestAnimationFrame((t) => { if (g === webHost.gen) webHost.raf(t); });
    },
    start() {
      this.started = true;
      this.t0 = performance.now();
      const want = Module['webHostPacer'];
      if (Module['webHostMaxPerRaf'] > 0) this.maxPerRaf = Module['webHostMaxPerRaf'];
      if (want === 'node') this.mode = 'node';
      if (want === 'timer' || want === 'auto') {
        this.mode = want;
        this.chan = new MessageChannel();
        this.chan.port1.onmessage = (e) => { if (e.data === webHost.gen) webHost.raf(performance.now()); };
      }
      if (this.mode === 'auto') {
        const probe = (t) => { webHost.lastRaf = performance.now(); requestAnimationFrame(probe); };
        this.lastRaf = performance.now();
        requestAnimationFrame(probe);
        document.addEventListener('visibilitychange', () => webHost.reclock());
        setInterval(() => webHost.reclock(), 50);
      }
      this.onTimer = this.hiddenNow();
      this.next();
    },
  },
  $webHost__postset: 'Module["webHost"] = webHost;',

  // SDL's SDL_Delay / GL swap call emscripten_sleep unless
  // SDL_HINT_EMSCRIPTEN_ASYNCIFY=0 (main.c sets it). A sleep would unwind
  // through functions the derived Asyncify list does not instrument, so it is
  // not an async import here: reaching it is a bug, stop loudly.
  emscripten_sleep__async: false,
  emscripten_sleep: (ms) => abort('emscripten_sleep(' + ms + ') reached: SDL_HINT_EMSCRIPTEN_ASYNCIFY must stay 0 (runner/web_host.js)'),

  // The netplay driver's catch-up request (auth mode time sync): run that
  // many ticks extra (we fell behind the authority). Their sound is dropped.
  // (< 0, hold back, is no longer sent: an ahead seat slows through host_rate.)
  host_pace__deps: ['$webHost'],
  host_pace: (n) => {
    const h = webHost;
    if (n > 0) h.bonus = Math.min(h.bonus + n, 600);
    else if (n < 0) { const k = Math.min(-n, h.bonus); h.bonus -= k; h.t0 += (-n - k) * 1000 / h.hz; }
  },

  // One admitted tick's share of the time sync's rate nudge, in ppm: > 0 runs
  // the clock that much faster (t0 earlier), < 0 slower. At most +-0.4 %, which
  // the audio bridge follows (+-0.5 %) without a gap or an overflow.
  host_rate__deps: ['$webHost'],
  host_rate: (ppm) => {
    const h = webHost;
    const ms = (1000 / h.hz) * ppm / 1e6;
    h.t0 -= ms;
    h.rateNet += ms;
  },

  // Is the tick about to run one of the paid-out catch-up extras?
  host_tick_is_bonus__deps: ['$webHost'],
  host_tick_is_bonus: () => {
    const h = webHost;
    if (h.bonusDue > 0) { h.bonusDue--; return 1; }
    return 0;
  },

  // Is another tick already due in this rAF (the one about to yield resumes
  // at once)? Then the browser shows only that tick's picture: main.c skips
  // this tick's present.
  host_tick_pending__deps: ['$webHost'],
  host_tick_pending: () => (webHost.budget > 0 ? 1 : 0),

  // Lever F: switch the picture-only wakes on or off (main.c, every tick).
  host_interp_enable__deps: ['$webHost'],
  host_interp_enable: (on) => { webHost.interp = !!on; },
  // Lever F: the phase of the rAF the game was woken for (see `phase`).
  host_present_phase__deps: ['$webHost'],
  host_present_phase: () => (webHost.fastDisplay() ? webHost.phase : -1),

  // 0: run a tick. 1: a picture-only wake (lever F): draw, then yield again.
  host_frame_yield__deps: ['$webHost'],
  host_frame_yield__async: 'auto',
  host_frame_yield: () => {
    const h = webHost;
    if (h.resumeAt) {
      const ms = performance.now() - h.resumeAt;
      if (h.pictureOnly) { h.ipFrames++; h.ipMs += ms; } else h.record(ms);
    }
    h.resumeAt = 0;
    h.pictureOnly = false;
    if (!h.started) h.start();
    if (h.budget > 0) {                   // another tick already due this rAF
      h.budget--;
      h.resumeAt = performance.now();
      return Promise.resolve(0);
    }
    return new Promise((r) => { h.resolve = r; });
  },
});
