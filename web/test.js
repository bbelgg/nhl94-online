// test.js -- the test.html page (kept out of the HTML for the Content-Security-Policy).
import { loadMeasurements, clearMeasurements, MEASURE_KEY } from './measure.js';
import { initHeader, loadJson } from './site.js';
initHeader('test');
const $ = (id) => document.getElementById(id);
const STATE_KEY = 'nhl94.testpage', SENT_KEY = 'nhl94.measure.sent';
const state = loadJson(STATE_KEY, {});
const save = () => localStorage.setItem(STATE_KEY, JSON.stringify(state));

// ---- About you ----
function browserName() {
  const ua = navigator.userAgent; let m;
  if ((m = /Firefox\/(\d+)/.exec(ua))) return `Firefox ${m[1]}`;
  if ((m = /Edg\/(\d+)/.exec(ua))) return `Edge ${m[1]}`;
  if ((m = /OPR\/(\d+)/.exec(ua))) return `Opera ${m[1]}`;
  if ((m = /Chrome\/(\d+)/.exec(ua))) return `Chrome ${m[1]}`;
  if ((m = /Version\/([\d.]+).*Safari/.exec(ua))) return `Safari ${m[1]}`;
  return ua.slice(0, 60);
}
$('tester').value = state.tester ?? localStorage.getItem('nhl94.name') ?? '';
$('browser').value = state.browser || browserName();
for (const id of ['tester', 'browser', 'screen-hz']) $(id).addEventListener('change', (e) => { state[id === 'screen-hz' ? 'screenHz' : id] = e.target.value.trim(); save(); });

// Screen refresh: the median frame interval over ~2 s (this tab must be in front).
let measuredHz = 0;
function measureScreen() {
  const ts = [];
  const step = (t) => { ts.push(t); if (ts.length < 150) requestAnimationFrame(step); else done(); };
  const done = () => {
    const d = ts.slice(1).map((t, i) => t - ts[i]).sort((a, b) => a - b);
    const med = d[d.length >> 1];
    measuredHz = med ? Math.round(1000 / med) : 0;
    const snap = [60, 75, 90, 100, 120, 144, 165, 240].find((h) => Math.abs(h - measuredHz) <= 3);
    if (snap) measuredHz = snap;
    if (!state.screenHz) $('screen-hz').value = measuredHz ? `${measuredHz} Hz` : '';
    const tier = measuredHz >= 140 ? '144' : measuredHz >= 100 ? '120' : '60';
    for (const t of document.querySelectorAll('.tag[data-for]')) t.classList.toggle('yes', t.dataset.for === tier);
    $('screen-note').textContent = !measuredHz ? 'Could not measure this screen: type its refresh rate.'
      : `This screen runs at about ${measuredHz} Hz` + (tier === '60' ? ': tests 1, 4 and 5 are for you.'
        : tier === '120' ? ': tests 1 (if you also have a 60 Hz screen), 2 and 5 are for you.'
        : ': tests 3 and 5 are for you (and 1 and 4 on a 60 Hz screen, if you have one).')
      + ' If this window is on another screen than the one you play on, type that screen’s rate.';
  };
  if (document.hidden) { $('screen-note').textContent = 'Type your screen’s refresh rate (this tab was in the background).'; return; }
  requestAnimationFrame(step);
  setTimeout(() => { if (!measuredHz && ts.length < 150) $('screen-note').textContent = 'Could not measure this screen: type its refresh rate.'; }, 5000);
}
if (state.screenHz) $('screen-hz').value = state.screenHz;
measureScreen();

// ---- Tests: ticks, notes, the online numbers; all kept in this browser until sent ----
const NET = ['ping', 'jit', 'd', 'late', 'hold', 'burst', 'fix', 'rb'];
for (const when of ['start', 'end']) {
  const tr = document.createElement('tr');
  tr.innerHTML = `<th>${when === 'start' ? 'Start' : 'End'}</th>` + NET.map((k) => `<td><input inputmode="numeric" maxlength="6" data-net="${when}.${k}"></td>`).join('');
  $('net').tBodies[0].appendChild(tr);
}
const tests = [...document.querySelectorAll('section.test')];
for (const sec of tests) {
  const n = sec.dataset.test, st = (state['t' + n] ||= {});
  for (const c of sec.querySelectorAll('[data-check]')) {
    c.checked = !!(st.checks && st.checks[c.dataset.check]);
    c.addEventListener('change', () => { (st.checks ||= {})[c.dataset.check] = c.checked; save(); });
  }
  const notes = sec.querySelector('[data-notes]');
  notes.value = st.notes || '';
  notes.addEventListener('input', () => { st.notes = notes.value; save(); });
  for (const i of sec.querySelectorAll('[data-net]')) {
    i.value = (st.net && st.net[i.dataset.net]) || '';
    i.addEventListener('input', () => { (st.net ||= {})[i.dataset.net] = i.value.trim(); save(); });
  }
  sec.querySelector('[data-send]').addEventListener('click', () => send(sec));
}

// ---- Measurements: the rows the game pages recorded (measure.js) ----
const sentUntil = () => localStorage.getItem(SENT_KEY) || '';
const unsent = () => loadMeasurements().filter((r) => r.t > sentUntil());
const fmtSettings = (r) => [r.page, r.mode, r.format, r.page === 'practice' ? `clock ${r.clock === '60' ? '60 Hz' : 'console'}` : '',
  `motion ${r.motion}`, `timing ${r.timing}`, r.lock ? '' : 'lock=0'].filter(Boolean).join(', ');
function showMeasurements() {
  const rows = unsent();
  $('measure-clear').hidden = !loadMeasurements().length;
  $('measure-note').textContent = rows.length
    ? 'Recorded every 30 seconds while you played, in this browser only. These go with the next test you send. Greyed rows were measured while the game tab was hidden or covered.'
    : 'Nothing new yet. Play a game in this browser (practice or online) and the numbers appear here.';
  const wrap = $('measure-wrap'); wrap.textContent = '';
  if (!rows.length) return;
  const t = document.createElement('table'); t.className = 'measure';
  t.innerHTML = '<thead><tr><th>Time</th><th>Screen</th><th title="Ticks per screen refresh when locked (0 = not locked)">Lock</th><th title="Repeated or skipped frames">Slips</th>'
    + '<th title="Frame time, 99th percentile">Slow frames</th><th title="Sound buffer underruns">Sound gaps</th><th title="Sound buffer fill / target">Sound buffer</th></tr></thead>';
  const tb = document.createElement('tbody'); let game = '';
  for (const r of rows.slice().reverse()) {
    if (r.game !== game) {
      game = r.game;
      const g = document.createElement('tr'); g.className = 'game';
      g.innerHTML = `<td colspan="7"></td>`; g.firstChild.textContent = `${new Date(r.t).toLocaleString()} · ${fmtSettings(r)}`;
      tb.appendChild(g);
    }
    const tr = document.createElement('tr'); if (r.hidden) tr.className = 'hid';
    const cells = [new Date(r.t).toLocaleTimeString(), r.screen_hz ? `${Math.round(r.screen_hz)} Hz` : '–', r.lock_k, r.slips,
      `${r.p99} ms`, r.audio_underruns ?? '–', r.audio_fill_ms != null ? `${r.audio_fill_ms} / ${r.audio_target_ms} ms` : '–'];
    cells.forEach((v, i) => { const td = document.createElement('td'); td.textContent = v;
      if ((i === 3 && r.slips > 2) || (i === 4 && r.p99 >= 14) || (i === 5 && r.audio_underruns > 0)) td.className = 'bad';
      tr.appendChild(td); });
    tb.appendChild(tr);
  }
  t.appendChild(tb); wrap.appendChild(t);
}
$('measure-clear').addEventListener('click', () => { clearMeasurements(); localStorage.removeItem(SENT_KEY); showMeasurements(); });
addEventListener('storage', (e) => { if (e.key === MEASURE_KEY) showMeasurements(); });
addEventListener('focus', showMeasurements);
showMeasurements();

// ---- Send ----
async function send(sec) {
  const n = +sec.dataset.test, st = state['t' + n] || {};
  const status = sec.querySelector('[data-status]'), btn = sec.querySelector('[data-send]');
  const notes = (st.notes || '').trim(), checks = st.checks || {};
  const net = Object.fromEntries(Object.entries(st.net || {}).filter(([, v]) => v !== ''));
  if (!notes && !Object.values(checks).some(Boolean) && !Object.keys(net).length) {
    status.textContent = n ? 'Tick what you checked or write what you saw first.' : 'Write something first.';
    status.className = 'hint err'; return;
  }
  const measurements = n ? unsent() : [];
  const body = { v: 1, test: n, tester: $('tester').value.trim(), browser: $('browser').value.trim(),
    screen: $('screen-hz').value.trim(), measured_hz: measuredHz, checks, notes, net, measurements,
    page: location.pathname.replace(/^.*\//, '') + location.search };
  btn.disabled = true; status.textContent = 'Sending…'; status.className = 'hint';
  try {
    const r = await fetch('api/report', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
    if (!r.ok) throw new Error(r.status === 429 ? 'too many reports in a short time, try again in a minute' : `the server answered ${r.status}`);
    if (measurements.length) localStorage.setItem(SENT_KEY, measurements[measurements.length - 1].t);
    delete state['t' + n]; save();
    for (const c of sec.querySelectorAll('[data-check]')) c.checked = false;
    for (const i of sec.querySelectorAll('textarea, [data-net]')) i.value = '';
    status.textContent = `Sent, thank you${measurements.length ? ` (with ${measurements.length} measurements)` : ''}.`;
    status.className = 'hint ok';
    showMeasurements();
  } catch (e) {
    status.textContent = `Not sent: ${e.message}. Your answers are kept here; try again later.`;
    status.className = 'hint err';
  } finally { btn.disabled = false; }
}
