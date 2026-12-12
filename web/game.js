// game.js -- starting the game module, the same way on every page.
//
//   launchGame({ page, env, rom, ... })   lobby match (app.js) or practice (offline.html);
//                                         Esc or the Leave button ends it (initLeave)
//   initMotion(label)                     the Motion setting (this browser's own)
//
// The game is the play build (nhl94play.js + .wasm, docs/WEB_BUILD.md): its
// pre-js reads globalThis.nhl94Boot, writes the ROM into MEMFS, applies env
// and calls main once the persisted settings are loaded. The page decides the
// match (env); this adds what belongs to the player and this browser: the
// performance display (F3), Motion, the keyboard keys (keys.js), and records
// the frame and sound numbers for the test page (measure.js).

import { writeKeysIni } from './keys.js';
import { sixButtonY } from './rom_profile.js';
import { startMeasuring } from './measure.js';
import { DEV_HOST } from './site.js';

const MOTION_KEY = 'nhl94.motion';
const MOTIONS = [['off', 'Standard'], ['interp', 'Smooth, 1 frame later'], ['predict', 'Smooth, no delay']];
const motion = () => (['interp', 'predict'].includes(localStorage.getItem(MOTION_KEY)) ? localStorage.getItem(MOTION_KEY) : 'off');

// Motion on fast screens (docs/SMOOTH_PLAY_PLAN.md lever F): one setting per
// browser, for practice and online games alike. Fills an empty <label>.
export function initMotion(label) {
  label.title = 'For 120 Hz and faster screens: extra pictures between the game’s 60 frames a second. Nothing changes on a 60 Hz screen.';
  label.textContent = 'Motion';
  const sel = document.createElement('select');
  for (const [v, text] of MOTIONS) sel.add(new Option(text, v));
  sel.value = motion();
  sel.addEventListener('change', () => localStorage.setItem(MOTION_KEY, sel.value));
  label.appendChild(sel);
}

// The browser starts sound only after a user gesture; the Play / Ready click
// is one, and so is any key or button later.
function resumeAudio() {
  const ctx = window.Module && Module.SDL2 && Module.SDL2.audioContext;
  if (ctx && ctx.state === 'suspended') ctx.resume();
}

// Leaving a game. The runner ignores Escape in the browser (the page owns
// leaving: a stopped main loop would only freeze the canvas), so the page does
// it: Esc or the Leave button asks first, then onLeave() -- by default a fresh
// page, the only clean reset of the game module. The game keeps running while
// the question is up (an online match cannot pause), and the question's keys
// never reach it. leave: { label, question, note(), onLeave() }.
function initLeave({ label, question, note, onLeave }) {
  const btn = document.createElement('button');
  btn.id = 'leave-game';
  btn.type = 'button';
  btn.textContent = label;
  btn.title = `${label} (Esc)`;
  const dlg = document.createElement('dialog');
  dlg.id = 'leave-dlg';
  dlg.innerHTML = '<form method="dialog"><h2></h2><p class="hint"></p>'
    + '<div class="row"><button value="stay">Keep playing</button><button value="leave"></button></div></form>';
  dlg.querySelector('h2').textContent = question;
  dlg.querySelector('button[value=leave]').textContent = label;
  document.body.append(btn, dlg);
  const canvas = document.getElementById('canvas');
  const ask = () => {
    if (dlg.open) return;
    const n = note ? note() : '';
    dlg.querySelector('p').textContent = n;
    dlg.querySelector('p').hidden = !n;
    dlg.returnValue = '';
    dlg.showModal();
    dlg.querySelector('button[value=stay]').focus();
  };
  dlg.addEventListener('close', () => {
    if (dlg.returnValue === 'leave') { btn.disabled = true; onLeave(); }
    else canvas.focus();
  });
  btn.addEventListener('click', ask);
  // Fully visible for the first seconds of a game, then faded until the pointer comes near.
  document.body.classList.add('game-intro');
  setTimeout(() => document.body.classList.remove('game-intro'), 6000);
  // Capture on window runs before the game's own key listeners: while the
  // question is up its keys stay with it, and Esc in the game opens it.
  addEventListener('keydown', (e) => {
    if (dlg.open) { e.stopImmediatePropagation(); return; }
    if (e.code === 'Escape' && !e.repeat) { e.preventDefault(); e.stopImmediatePropagation(); ask(); }
  }, true);
  addEventListener('keyup', (e) => { if (dlg.open || e.code === 'Escape') e.stopImmediatePropagation(); }, true);
}

// page: 'practice' | 'online' (for measure.js). env: the match's settings.
// people: one { device, keys, pad } per person at this computer (keys.js initPlayers().launch().people,
// written by writeKeysIni); without it, one person on keyboard and gamepad.
// prepare(FS): page files to write before main (keys are written here).
// onStatus(text, isError): loading messages. pacer: the default when the
// address has no ?pacer= ('raf' stops with a hidden tab; 'auto' keeps ticking,
// which an online match needs). measure: extra fields for measure.js.
// leave: the Leave button's words and what leaving does (initLeave); the
// default quits practice to a fresh page.
export function launchGame({ page, env, rom, prepare, people = null, direct = null, onReady, onExit, onMatchOver = null, linkOk = null,
                             onStatus = () => {}, pacer = 'raf', measure = {},
                             leave = { label: 'Quit', question: 'Quit the game?', onLeave: () => location.reload() } }) {
  // Developer knobs from the address only where the page is served locally.
  const q = new URLSearchParams(DEV_HOST ? location.search : '');
  if (localStorage.getItem('nhl94.hud') === '1') env.GENESIS_HUD = '1';   // F3 in the game, remembered
  if (motion() !== 'off') env.GENESIS_VIEW_INTERP = motion();
  for (const [k, v] of q) if (/^(GENESIS|NHL94|SDL)_/.test(k) && !(k in env)) env[k] = v;   // dev knobs, e.g. ?GENESIS_RB_PROBE=30:8
  for (const ev of ['pointerdown', 'keydown', 'touchend', 'gamepadconnected']) addEventListener(ev, resumeAudio, true);
  const canvas = document.getElementById('canvas');
  canvas.addEventListener('contextmenu', (e) => e.preventDefault());
  window.nhl94Boot = {
    rom, env, args: ['/rom/NHL94.bin'],
    prepare: (FS) => { writeKeysIni(FS, people, { sixY: sixButtonY(rom) }); if (prepare) prepare(FS); },
    onReady: () => { resumeAudio(); if (onReady) onReady(); },
  };
  // Direct match: { channels: { "<wire slot>": RTCDataChannel } }, open, handed over for the engine.
  if (direct) window.nhl94Boot.direct = direct;
  window.Module = {
    canvas,
    print: (t) => console.log(t),
    printErr: (t) => console.warn(t),
    setStatus: (t) => { if (t) onStatus(t, false); },
    onExit,
    // An online match the engine ended (the host left, this player was dropped, ...): the
    // engine stays loaded (EXIT_RUNTIME=0), so it says so here (runner/main.c web_match_over).
    // The save file is written to IndexedDB first, then the page hears why.
    onMatchOver: onMatchOver && ((why) => {
      let done = false;
      const go = () => { if (!done) { done = true; onMatchOver(why); } };
      try { Module.FS.syncfs(false, go); } catch (e) { go(); }
      setTimeout(go, 2000);
    }),
    // A browser-hosted match: whether the page's lobby connection is open, the host's
    // evidence that a silent guest is that guest's loss (runner/netplay/genesis_netplay.c).
    nhl94LinkOk: linkOk,
    onHudToggle: (on) => localStorage.setItem('nhl94.hud', on ? '1' : '0'),
    webHostPacer: q.get('pacer') || pacer,     // runner/web_host.js
    webHostLock: q.get('lock') !== '0',        // dev: ?lock=0, no display lock (lever C)
  };
  startMeasuring(page, env, measure);
  initLeave(leave);
  document.body.classList.add('playing');
  canvas.focus();
  const s = document.createElement('script');
  s.src = 'nhl94play.js';
  s.async = true;
  s.onerror = () => { document.body.classList.remove('playing'); onStatus('The game files are missing on this server.', true); };
  document.body.appendChild(s);
}
