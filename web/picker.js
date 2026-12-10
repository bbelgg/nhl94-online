// NHL '94 Online: the player picker (loadout), shared by the lobby page
// (app.js) and the practice page (offline.js). The roster comes from the
// player's own ROM; nothing from the ROM is ever served by the site.

import { crc32, ROSTERS, rosterPackFile, rosterPackImage } from './launch_env.js';

// ── rosters ─────────────────────────────────────────────────────────────────
// The same walk as game/nhl94_roster_runtime.c (and tools/builds/gen_roster.py),
// checked against the same table CRC, so the page lists exactly the records the
// game resolves a token to.
const ROSTER_CRC = 0xb097e261;   // g_nhl_table_crc (684 players)
const B32 = '0123456789ABCDEFGHIJKLMNOPQRSTUV';
const ROLES = ['G', 'LD', 'RD', 'LW', 'C', 'RW'];   // ROM line-set order
export function parseRoster(rom) {
  const be32 = (a) => ((rom[a] << 24) | (rom[a + 1] << 16) | (rom[a + 2] << 8) | rom[a + 3]) >>> 0;
  if (be32(0x30a) !== 0) return null;
  return walkRoster(rom, (t) => be32(0x30e + 4 * t), 0x30e + 4 * 28, 0x100000, 684, ROSTER_CRC);
}
// A roster pack's teams (launch_env.js rosterPackImage): the image the game
// maps at $400000, with its 28 team pointers at the start. set: the pack's
// ROSTERS entry (its player count and table CRC).
export function parsePackRoster(image, set) {
  const be32 = (a) => ((image[a] << 24) | (image[a + 1] << 16) | (image[a + 2] << 8) | image[a + 3]) >>> 0;
  if (!image || image.length < 4 * 28) return null;
  return walkRoster(image, (t) => be32(4 * t) - 0x400000, 4 * 28, image.length, set.players, set.table);
}
// mem: the bytes holding the records; base(t): team t's record in mem; records
// lie in [lo, hi). The walk the game makes, with the count and CRC it must give.
function walkRoster(mem, base0, lo, hi, count, tableCrc) {
  const be16 = (a) => (mem[a] << 8) | mem[a + 1];
  const text = (a, n) => String.fromCharCode(...mem.subarray(a, a + n));
  const teams = [], players = [];
  let crc = 0;
  for (let t = 0; t < 28; t++) {
    const base = base0(t);
    if (base < lo || base >= hi - 64 || (base & 1)) return null;
    const hdr = [0, 1, 2, 3, 4, 5].map((i) => be16(base + 2 * i));
    const str = [];
    for (let i = 0, a = base + hdr[2]; i < 3; i++) {   // city, abbreviation, nickname
      if (a + 2 > hi) return null;
      const n = be16(a);
      if (n < 2 || n >= 64 || a + n > hi) return null;
      let len = 0;
      while (len < n - 2 && mem[a + 2 + len]) len++;
      str.push(text(a + 2, len));
      a += n;
    }
    if (base + hdr[3] + 6 > hi) return null;
    const l1 = mem.subarray(base + hdr[3], base + hdr[3] + 6);   // line 1 (G LD RD LW C RW)
    const team = { idx: t, city: str[0], abbr: str[1], nick: str[2], players: [] };
    for (let p = base + hdr[0], slot = 0; p + 2 <= hi && be16(p) !== 2; slot++) {
      const ln = be16(p);
      if (ln < 4 || ln > 40 || slot >= 26 || p + ln + 8 > hi) return null;
      let len = ln - 2;
      while (len > 0 && mem[p + 2 + len - 1] === 0) len--;
      const attr = mem.slice(p + ln, p + ln + 8);
      crc = crc32([t, slot], crc);
      crc = crc32(attr, crc);
      crc = crc32([...mem.subarray(p + 2, p + 2 + len), 0], crc);
      const pl = {
        team, slot, name: text(p + 2, len), attr, goalie: attr[5] === 0,
        role: ROLES.find((_, r) => l1[r] === slot + 1) || '', tok: B32[t] + B32[slot],
        jersey: ((attr[0] >> 4) ? (attr[0] >> 4).toString(16) : '') + (attr[0] & 15).toString(16),
      };
      team.players.push(pl);
      players.push(pl);
      p += ln + 8;
    }
    teams.push(team);
  }
  if (players.length !== count || crc !== tableCrc) return null;
  return { teams, byTok: new Map(players.map((p) => [p.tok, p])) };
}
// A roster set's pack from our server (rosters/<id>.n94r), fetched once per page
// and checked against its id: resolves to { bytes, roster } or { error }. Each
// page writes the bytes into its game at launch (launch_env.js ROSTER_PACK_PATH).
const packs = new Map();
export function loadRosterPack(id) {
  if (!packs.has(id)) packs.set(id, (async () => {
    try {
      const r = await fetch(`rosters/${rosterPackFile(id)}`);
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      const bytes = new Uint8Array(await r.arrayBuffer());
      const image = rosterPackImage(bytes, id);
      if (!image) throw new Error('the file is not the roster set it should be');
      const roster = parsePackRoster(image, Object.values(ROSTERS).find((x) => x.pack === id));
      if (!roster) throw new Error('its teams do not read as the game reads them');
      return { bytes, roster };
    } catch (e) {
      console.warn(`nhl94: roster pack ${id}: ${e.message || e}`);
      return { error: String(e.message || e) };
    }
  })());
  return packs.get(id);
}

// The desktop picker's summary: ratings on the ROM's own 0-6 scale.
export function pickDetail(p) {
  const a = p.attr;
  return p.goalie
    ? `#${p.jersey} G  Glove L ${a[7] & 15} R ${a[7] >> 4}  Stick L ${a[6] & 15} R ${a[6] >> 4}`
    : `#${p.jersey} ${p.role}  Spd ${a[2] >> 4}  Off ${a[2] & 15}  Def ${a[3] >> 4}  Shot ${a[3] & 15}  Chk ${a[4] >> 4}`;
}

// ── this browser's picks: one skater and one goalie, kept in localStorage ───
// ('--' = team default). Both pages read the same keys. A token names a roster
// slot, so each roster set (launch_env.js ROSTERS) keeps its own picks; the
// original rosters keep the keys they always had. person: the people at one
// computer (practice) keep their own picks; 0 is this browser's owner, as ever.
const pickKey = (cls, set, person = 0) => (set && set !== 'original' ? `nhl94.pick.${set}.${cls}` : `nhl94.pick.${cls}`)
  + (person ? `.p${person + 1}` : '');
export function myPicks(set, person = 0) {
  return { S: localStorage.getItem(pickKey('S', set, person)) || '--', G: localStorage.getItem(pickKey('G', set, person)) || '--' };
}
export function storePick(cls, tok, set, person = 0) {
  if (tok === '--') localStorage.removeItem(pickKey(cls, set, person));
  else localStorage.setItem(pickKey(cls, set, person), tok);
}
export function validPick(roster, tok, goalie) {
  const p = roster && roster.byTok.get(tok);
  return !!p && p.goalie === goalie;
}
export function pickName(roster, tok) {
  const p = roster && roster.byTok.get(tok);
  return p ? `${p.name} (${p.team.abbr})` : '';
}

// ── the dialog ──────────────────────────────────────────────────────────────
// onChoose(cls, tok) gets 'S' or 'G' and a token ('--' = team default) and
// stores it. getPerson(): whose pick is shown (practice: 0..3); getCurrent(cls)
// overrides the stored pick shown as chosen. The dialog's markup is made here
// (static, no outside text).
export function initPicker({ getRoster, onChoose, getSet = () => 'original', getPerson = () => 0, getCurrent = null }) {
  const dlg = document.createElement('dialog');
  dlg.id = 'pick-dlg';
  dlg.innerHTML = `<form method="dialog">
      <h2 id="pick-title">Choose your player</h2>
      <p class="hint">Any player on any <span id="pick-set">NHL ’94</span> team. You keep his ratings (0-6), number and
        name for the whole game. Team default = your team’s own first-line player at your position.</p>
      <input id="pick-search" placeholder="Search: name, team, city or #number" autocomplete="off" aria-label="Search players">
      <div id="pick-list"></div>
      <div class="row end"><button type="button" id="pick-default" class="secondary">Team default</button><button value="cancel" class="secondary">Close</button></div>
    </form>`;
  document.body.append(dlg);
  const $ = (id) => dlg.querySelector('#' + id);
  let goalie = false, first = null;
  function render() {
    const roster = getRoster();
    const words = $('pick-search').value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const cur = getCurrent ? getCurrent(goalie ? 'G' : 'S') : myPicks(getSet(), getPerson())[goalie ? 'G' : 'S'];
    const list = $('pick-list');
    list.textContent = '';
    first = null;
    for (const t of roster.teams) {
      const hay = (p) => `${p.name} ${t.abbr} ${t.city} ${t.nick} #${p.jersey}`.toLowerCase();
      const rows = t.players.filter((p) => p.goalie === goalie && words.every((w) => hay(p).includes(w)));
      if (!rows.length) continue;
      const box = document.createElement('details');
      box.open = words.length > 0 || rows.some((p) => p.tok === cur);
      const sum = document.createElement('summary');
      sum.textContent = `${t.city} ${t.nick} (${t.abbr})`;
      box.append(sum);
      for (const p of rows) {
        const d = document.createElement('div');
        d.className = 'pl' + (p.tok === cur ? ' cur' : '');
        const nm = document.createElement('span');
        nm.textContent = p.name;
        const det = document.createElement('span');
        det.className = 'd';
        det.textContent = pickDetail(p);
        d.append(nm, det);
        d.onclick = () => choose(p.tok);
        if (!first && words.length) {
          first = p;
          d.classList.add('first');
        }
        box.append(d);
      }
      list.append(box);
    }
    if (!list.childElementCount) list.textContent = 'Nobody matches.';
  }
  function choose(tok) {
    onChoose(goalie ? 'G' : 'S', tok);
    dlg.close();
  }
  $('pick-search').addEventListener('input', render);
  $('pick-search').addEventListener('keydown', (e) => {
    if (e.key !== 'Enter') return;
    e.preventDefault();
    if (first) choose(first.tok);   // Enter takes the first match (once something is typed)
  });
  $('pick-default').onclick = () => choose('--');
  return {
    open(isGoalie) {
      if (!getRoster()) return;
      goalie = isGoalie;
      $('pick-title').textContent = goalie ? 'Choose your goalie' : 'Choose your skater';
      $('pick-set').textContent = getSet() === 'original' ? 'NHL ’94' : ROSTERS[getSet()].name;
      $('pick-search').value = '';
      render();
      dlg.showModal();
      $('pick-search').focus();
    },
  };
}
