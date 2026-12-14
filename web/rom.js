// rom.js -- the player's cartridge images, shared by every page, kept in this
// browser's IndexedDB.
//
//   const rom = initRom(root, onChange);   // rom.bytes, rom.roster, rom.fp: the original
//                                          // rom.library: the custom ROMs (metadata, no bytes)
//   await romBytes(sha)                    // a library ROM's bytes, or the original's
//   await keepRom(bytes, name)             // -> { profile } or { error }: into the library
//
// The original (NHL Hockey '94, checked by launch_env.js romProblem) is the player's own
// file and is never uploaded. Custom ROMs (hacks of it, docs/CUSTOM_ROMS_PLAN.md) live in
// a library keyed by SHA-256, each with its profile (rom_profile.js). A room on a custom ROM
// passes it on: its creator's page uploads it to the server for that room, and a joiner
// without it gets it from there (app.js); a received ROM is checked against the room's
// SHA-256 before it is kept.
//
// initRom fills `root` with the ROM rows (state, Choose game file…, Remove file; the custom
// ROMs and Import custom ROM…) and calls onChange(rom) whenever either changes.

import { romProblem } from './launch_env.js';
import { parseRoster } from './picker.js';
import { normalizeRom, profileRom, PROFILE_VERSION, FEATURE_NAME, F, modeAllowed, sizeText } from './rom_profile.js';
import { showDialog } from './site.js';
import { isZip, romFromZip } from './unzip.js';
export { sizeText };

const NAME = 'NHL94.bin';
// v2: 'roms' (sha -> bytes) and 'rommeta' (sha -> { sha, name, profile, added }).
// One connection per page. It steps aside when a newer page upgrades the database
// (onversionchange); an older page that doesn't (web-9 and before) blocks the upgrade until
// its tab closes, and this page says so (onDbBlocked).
let conn = null;
let onDbBlocked = () => {};
const db = () => conn || (conn = new Promise((res, rej) => {
  const r = indexedDB.open('nhl94-web', 2);
  r.onupgradeneeded = () => {
    const d = r.result;
    for (const s of ['rom', 'roms', 'rommeta']) if (!d.objectStoreNames.contains(s)) d.createObjectStore(s);
  };
  r.onsuccess = () => {
    const d = r.result;
    d.onversionchange = () => { d.close(); conn = null; };
    res(d);
  };
  r.onerror = () => { conn = null; rej(r.error); };
  r.onblocked = () => onDbBlocked();
}));
async function op(store, kind, key, val) {
  const d = await db();
  return new Promise((res, rej) => {
    const st = d.transaction(store, kind === 'get' || kind === 'all' ? 'readonly' : 'readwrite').objectStore(store);
    const r = kind === 'get' ? st.get(key) : kind === 'all' ? st.getAll() : kind === 'put' ? st.put(val, key) : st.delete(key);
    r.onsuccess = () => res(r.result);
    r.onerror = () => rej(r.error);
  });
}
const stored = (kind, val) => op('rom', kind, NAME, val);

// The library, newest first (metadata only). A profile from an older rom_profile.js is
// redone from the bytes, so a card never shows a stale verdict.
export async function libraryList() {
  const all = (await op('rommeta', 'all')) || [];
  for (const m of all) {
    if (m.profile && m.profile.v === PROFILE_VERSION) continue;
    const b = await op('roms', 'get', m.sha);
    if (!b) { await op('rommeta', 'del', m.sha); m.gone = true; continue; }
    m.profile = await profileRom(new Uint8Array(b));
    await op('rommeta', 'put', m.sha, m);
  }
  return all.filter((m) => !m.gone && m.profile && m.profile.ok).sort((a, b) => b.added - a.added);
}
// A custom ROM's bytes by SHA-256 (null when the library lacks it).
export async function romBytes(sha) {
  const b = await op('roms', 'get', sha);
  return b ? new Uint8Array(b) : null;
}
// Keep a file in the library: normalized, profiled, refused when the game would not run it.
// expectSha: a ROM received for a room, kept only when it is that room's.
export async function keepRom(file, name, expectSha = '') {
  const n = normalizeRom(file);
  if (n.error) return { error: n.error };
  const profile = await profileRom(n.bytes);
  if (expectSha && profile.sha !== expectSha) return { error: 'the file that arrived isn’t the room’s ROM (it was damaged on the way)' };
  if (profile.retail) return { error: 'that is the original NHL ’94', retail: true, bytes: n.bytes };
  if (!profile.ok) return { error: `the game can’t run it: ${profile.why}` };
  const old = await op('rommeta', 'get', profile.sha);
  await op('roms', 'put', profile.sha, n.bytes);
  await op('rommeta', 'put', profile.sha, { sha: profile.sha, name: cleanName(name) || profile.name || 'Custom ROM', profile, added: old ? old.added : Date.now() });
  return { profile, bytes: n.bytes };
}
export async function forgetRom(sha) {
  await op('roms', 'del', sha);
  await op('rommeta', 'del', sha);
}
// A display name: a file name without its extension, or a room's, in plain printable text.
export function cleanName(s) {
  return String(s || '').replace(/\.(bin|md|gen|smd)$/i, '').replace(/[^\p{L}\p{N} ._()'’&+,!-]/gu, ' ')
    .replace(/\s+/g, ' ').trim().slice(0, 40);
}
// What a custom ROM plays, as the card and the room say it: the modes, then what of ours is off.
export function profileText(p) {
  const modes = [['1v1', p.avail & F.CLASSIC4 ? 'Classic (2 to 4 players)' : 'Classic (2 players)'], ['4v4', '4 vs 4'], ['6v6', '6 vs 6']]
    .filter(([m]) => modeAllowed(m, p.avail)).map(([, t]) => t);
  const off = p.off.filter((f) => f === 'VIEW' || f === 'ZOOM').map((f) => FEATURE_NAME[f]);
  return `${p.teams} teams · Plays: ${modes.join(', ')}${off.length ? ` · Not available: ${off.join(', ')}` : ''}`;
}
// The modes a custom ROM can't play, for the create dialog ('' when it plays them all).
export function missingModes(p) {
  return [['2v2', 'Classic for 3 or 4 players'], ['4v4', '4 vs 4'], ['6v6', '6 vs 6']]
    .filter(([m]) => !modeAllowed(m, p.avail)).map(([, t]) => t).join(', ');
}

const EMPTY_TEXT = 'Your NHL ’94 game file (NHL94.bin, or the .zip it came in): choose it, or drop it anywhere on this page.';
// A chosen or dropped file's bytes: a .zip is opened and its game file taken out.
async function readGameFile(f) {
  const MAX = 0x400000 + 512;
  if (f.size > 16 * 0x100000) return { error: `that file is ${sizeText(f.size)}; an NHL ’94 ROM is 1 to 4 MB` };
  const bytes = new Uint8Array(await f.arrayBuffer());
  if (isZip(bytes)) {
    const r = await romFromZip(bytes, MAX);
    return r.bytes && r.bytes.length > MAX ? { error: 'the game file in that .zip is too big for an NHL ’94 ROM' } : r;
  }
  if (bytes.length > MAX) return { error: `that file is ${sizeText(bytes.length)}; an NHL ’94 ROM is 1 to 4 MB` };
  return { bytes, name: f.name };
}

export function initRom(root, onChange = () => {}) {
  root.classList.add('rom-body');
  root.innerHTML = `
    <div class="rom-row">
      <span class="rom-state">${EMPTY_TEXT}</span>
      <button type="button" class="rom-pick">Choose game file…</button>
      <input type="file" accept=".bin,.md,.gen,.smd,.zip" hidden>
      <button type="button" class="link rom-forget" hidden>Remove file</button>
    </div>
    <details class="hint"><summary>Which file? (it stays on your computer)</summary>
      <p>The game runs from your own copy of the NHL Hockey ’94 cartridge image (Sega Genesis, USA:
        <code>NHL94.bin</code>, CRC32 <code>9438F5DD</code>). The .zip it often comes in works as it is: the page
        finds the file inside. You choose it once: it stays in this browser for your next visits, and it is never
        uploaded (custom ROMs are different, see below).
        <a href="https://www.nhl94.com/multimedia/apps/nhl94_original_bin.zip" target="_blank" rel="noopener noreferrer">Where to get NHL94.bin</a></p>
    </details>
    <div class="rom-lib">
      <div class="rom-row">
        <span class="rom-lib-state">Custom ROMs: none yet (optional).</span>
        <button type="button" class="rom-import secondary">Import custom ROM…</button>
        <input type="file" class="rom-import-file" accept=".bin,.md,.gen,.smd,.zip" hidden>
      </div>
      <p class="rom-lib-msg hint" role="status" hidden></p>
      <ul class="rom-list"></ul>
      <details class="hint"><summary>About custom ROMs</summary>
        <p>A custom ROM is a fan-made hack of NHL ’94 (new rosters, teams, graphics, rules), 1 to 4 MB. Use the
          ROM file (.bin, .md, .gen or .smd) or the .zip it came in; a patch (.ips, .bps) must be applied to the ROM first.
          Import one and you can choose it under “ROM” when you create a room or in Practice. The page checks it
          first and lists what it plays: some extras of this site may be off for a hack. Player picks are off with
          custom ROMs (they use their own rosters).</p>
        <p>Your room passes the ROM on: your browser uploads it to this server for that room, and players who
          join without it get it from there (it stays on the server only while a room uses it, and a little
          after). A ROM you receive is checked and kept here, in this browser. Import only files you may share.</p>
      </details>
    </div>`;
  const stateEl = root.querySelector('.rom-state'), file = root.querySelector('input'), forget = root.querySelector('.rom-forget');
  const pick = root.querySelector('.rom-pick');
  pick.addEventListener('click', () => file.click());
  const rom = { bytes: null, roster: null, fp: '', library: [] };
  const show = (text, cls = '') => { stateEl.textContent = text; stateEl.className = 'rom-state ' + cls; };
  onDbBlocked = () => show('Close this site’s other tabs, then reload this one: an older page there is holding this browser’s game files.', 'err');

  async function adopt(bytes) {
    rom.bytes = bytes;
    rom.roster = bytes && parseRoster(bytes);
    if (bytes && !rom.roster) console.warn('nhl94: this ROM’s rosters do not match the game’s table: no player picks');
    // The lobby's disc fingerprint: rooms only take players with the same image.
    rom.fp = bytes ? [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))].map((b) => b.toString(16).padStart(2, '0')).join('') : '';
    if (bytes) show('✓ Game file ready (NHL ’94). It stays in this browser for next time.', 'ok'); else show(EMPTY_TEXT);
    forget.hidden = !bytes;
    pick.textContent = bytes ? 'Change file…' : 'Choose game file…';
    pick.classList.toggle('secondary', !!bytes);
    onChange(rom);
  }
  file.addEventListener('change', () => {
    const f = file.files[0];
    file.value = '';
    if (f) takeFile(f);
  });
  // Any file given to the page (chosen above, or dropped anywhere on it): the original becomes the game file,
  // and a hack goes into the custom ROM library (which also recognises the original in another format).
  async function takeFile(f) {
    const r = await readGameFile(f).catch(() => ({ error: 'the browser couldn’t read that file' }));
    if (r.error) { refuse(`Not used: ${r.error}.`); return; }
    if (!romProblem(r.bytes)) { await keepOriginal(r.bytes); return; }
    await importCustom(r.bytes, r.name, true);
  }
  async function keepOriginal(bytes) {
    await stored('put', bytes);
    await adopt(bytes);
  }
  forget.addEventListener('click', async () => { await stored('del'); adopt(null); });

  // The custom ROM library.
  const lib = root.querySelector('.rom-lib'), libState = lib.querySelector('.rom-lib-state');
  const libMsg = lib.querySelector('.rom-lib-msg'), list = lib.querySelector('.rom-list');
  const libFile = lib.querySelector('.rom-import-file');
  const say = (t, cls = '') => { libMsg.textContent = t; libMsg.className = `rom-lib-msg hint ${cls}`; libMsg.hidden = !t; };
  // A file given to the game file slot that can't be used: said there, unless a game file is in use (its
  // "ready" line stays true, so the reason goes below it).
  const refuse = (t) => (rom.bytes ? say(t, 'err') : show(t, 'err'));
  lib.querySelector('.rom-import').addEventListener('click', () => libFile.click());
  rom.refresh = async () => {
    try { rom.library = await libraryList(); } catch (e) {
      rom.library = [];
      say('This browser won’t store files for this page (a private window, or storage blocked), so custom ROMs can’t be kept.', 'err');
      console.warn('nhl94: IndexedDB:', e);
    }
    list.textContent = '';
    for (const m of rom.library) {
      const li = document.createElement('li'), b = document.createElement('strong'), t = document.createElement('span');
      b.textContent = m.name;
      t.className = 'hint';
      t.textContent = ` ${sizeText(m.profile.size)} · ${profileText(m.profile)}`;
      const x = document.createElement('button');
      x.type = 'button';
      x.className = 'link';
      x.textContent = 'Remove';
      x.setAttribute('aria-label', `Remove ${m.name}`);
      x.addEventListener('click', async () => {
        const ok = await showDialog({
          title: `Remove ${m.name}?`,
          text: 'It goes from this browser. To get it back you need the file, or a room that plays it.',
          ok: 'Remove', cancel: 'Keep it', danger: true,
        });
        if (!ok) return;
        await forgetRom(m.sha);
        say('');
        await rom.refresh();
      });
      li.append(b, t, ' ', x);
      list.append(li);
    }
    libState.textContent = rom.library.length ? `Custom ROMs (${rom.library.length}):` : 'Custom ROMs: none yet (optional).';
    onChange(rom);
  };
  libFile.addEventListener('change', async () => {
    const f = libFile.files[0];
    libFile.value = '';
    if (!f) return;
    say('Checking…');
    const g = await readGameFile(f).catch(() => ({ error: 'the browser couldn’t read that file' }));
    if (g.error) { say(`Not imported: ${g.error}.`, 'err'); return; }
    await importCustom(g.bytes, g.name, false);
  });
  // fromMain: the file came to the game file slot (or a drop), so a refusal is said there too.
  async function importCustom(bytes, name, fromMain) {
    say('Checking…');
    const r = await keepRom(bytes, name).catch((e) => ({ error: String(e) }));
    if (r.retail) {
      // The original belongs in the game file slot above.
      if (rom.bytes) { say('That is the original NHL ’94, which you already have as your game file.', 'ok'); return; }
      await keepOriginal(r.bytes);
      say('✓ That is the original NHL ’94: it is now your game file.', 'ok');
      return;
    }
    if (r.error) {
      say('');
      if (fromMain) refuse(`That file wasn’t used: ${r.error}.`);
      else say(`Not imported: ${r.error}.`, 'err');
      return;
    }
    say(`✓ Imported ${cleanName(name) || r.profile.name} as a custom ROM. Choose it under “ROM” when you create a room or in Practice.`, 'ok');
    if (fromMain && !rom.bytes) show(EMPTY_TEXT);
    await rom.refresh();
  }
  // Drop a file anywhere on the page (not during a game): the step lights up while one is dragged over.
  const card = root.closest('.card') || root;
  const hasFiles = (e) => [...((e.dataTransfer && e.dataTransfer.types) || [])].includes('Files');
  const usable = () => !document.body.classList.contains('playing') && root.offsetParent !== null;
  let depth = 0;
  addEventListener('dragenter', (e) => { if (hasFiles(e) && usable()) { depth++; card.classList.add('rom-drop'); } });
  addEventListener('dragleave', () => { if (depth && --depth === 0) card.classList.remove('rom-drop'); });
  addEventListener('dragover', (e) => { if (hasFiles(e)) { e.preventDefault(); e.dataTransfer.dropEffect = usable() ? 'copy' : 'none'; } });
  addEventListener('drop', (e) => {
    if (!hasFiles(e)) return;
    e.preventDefault();   // never let the browser open the file in place of the page
    depth = 0;
    card.classList.remove('rom-drop');
    const f = e.dataTransfer.files[0];
    if (f && usable()) { card.scrollIntoView({ behavior: 'smooth', block: 'nearest' }); takeFile(f); }
  });
  rom.refresh();
  stored('get')
    .then((b) => { if (b && !romProblem(b)) adopt(new Uint8Array(b)); else onChange(rom); })
    .catch((e) => { console.warn('nhl94: IndexedDB:', e); show('This browser won’t store files for this page (a private window, or storage blocked). Choose your game file each visit.', 'err'); });
  return rom;
}
