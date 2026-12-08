// rom.js -- the player's cartridge image, shared by every page: chosen once,
// checked (launch_env.js romProblem), kept in this browser's IndexedDB and
// never uploaded.
//
//   const rom = initRom(root, onChange);   // rom.bytes, rom.roster, rom.fp
//
// initRom fills `root` with the ROM row (state, Choose game file…, Remove file) and the
// note about where the image comes from, loads a stored image and calls
// onChange(rom) whenever the image changes (null bytes when forgotten).

import { romProblem } from './launch_env.js';
import { parseRoster } from './picker.js';

const NAME = 'NHL94.bin';
const db = () => new Promise((res, rej) => {
  const r = indexedDB.open('nhl94-web', 1);
  r.onupgradeneeded = () => r.result.createObjectStore('rom');
  r.onsuccess = () => res(r.result);
  r.onerror = () => rej(r.error);
});
async function stored(op, val) {
  const d = await db();
  return new Promise((res, rej) => {
    const st = d.transaction('rom', op === 'get' ? 'readonly' : 'readwrite').objectStore('rom');
    const r = op === 'get' ? st.get(NAME) : op === 'put' ? st.put(val, NAME) : st.delete(NAME);
    r.onsuccess = () => res(r.result);
    r.onerror = () => rej(r.error);
  });
}

export function initRom(root, onChange = () => {}) {
  root.classList.add('rom-body');
  root.innerHTML = `
    <div class="rom-row">
      <span class="rom-state">Your game file: needed before you can play.</span>
      <button type="button" class="rom-pick">Choose game file…</button>
      <input type="file" accept=".bin,.md,.gen,.smd" hidden>
      <button type="button" class="link rom-forget" hidden>Remove file</button>
    </div>
    <details class="hint"><summary>Which file? (it stays on your computer)</summary>
      <p>The game runs from your own copy of the NHL Hockey ’94 cartridge image (Sega Genesis, USA:
        <code>NHL94.bin</code>, CRC32 <code>9438F5DD</code>). It stays in this browser and is never uploaded.
        <a href="https://www.nhl94.com/multimedia/apps/nhl94_original_bin.zip" target="_blank" rel="noopener noreferrer">Where to get NHL94.bin</a></p>
    </details>`;
  const stateEl = root.querySelector('.rom-state'), file = root.querySelector('input'), forget = root.querySelector('.rom-forget');
  const pick = root.querySelector('.rom-pick');
  pick.addEventListener('click', () => file.click());
  const rom = { bytes: null, roster: null, fp: '' };
  const show = (text, cls = '') => { stateEl.textContent = text; stateEl.className = 'rom-state ' + cls; };

  async function adopt(bytes) {
    rom.bytes = bytes;
    rom.roster = bytes && parseRoster(bytes);
    if (bytes && !rom.roster) console.warn('nhl94: this ROM’s rosters do not match the game’s table: no player picks');
    // The lobby's disc fingerprint: rooms only take players with the same image.
    rom.fp = bytes ? [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))].map((b) => b.toString(16).padStart(2, '0')).join('') : '';
    if (bytes) show('✓ Game file ready (NHL Hockey ’94).', 'ok'); else show('Your game file: needed before you can play.');
    forget.hidden = !bytes;
    pick.textContent = bytes ? 'Change file…' : 'Choose game file…';
    pick.classList.toggle('secondary', !!bytes);
    onChange(rom);
  }
  file.addEventListener('change', async () => {
    const f = file.files[0];
    file.value = '';
    if (!f) return;
    const bytes = new Uint8Array(await f.arrayBuffer());
    const bad = romProblem(bytes);
    if (bad) { show(`That file is not the NHL Hockey ’94 (USA) game file: ${bad}.`, 'err'); return; }
    await stored('put', bytes);
    adopt(bytes);
  });
  forget.addEventListener('click', async () => { await stored('del'); adopt(null); });
  stored('get')
    .then((b) => { if (b && !romProblem(b)) adopt(new Uint8Array(b)); else onChange(rom); })
    .catch((e) => show(`This browser keeps no files for the page (IndexedDB: ${e}).`, 'err'));
  return rom;
}
