// NHL '94 Online: the player picker (loadout), shared by the lobby page
// (app.js) and the offline page (offline.html). The roster comes from the
// player's own ROM; nothing from the ROM is ever served by the site.

// ── rosters ─────────────────────────────────────────────────────────────────
// The same walk as game/nhl94_roster_runtime.c (and tools/builds/gen_roster.py),
// checked against the same table CRC, so the page lists exactly the records the
// game resolves a token to.
const ROSTER_CRC = 0xb097e261;   // g_nhl_table_crc (684 players)
const B32 = '0123456789ABCDEFGHIJKLMNOPQRSTUV';
const ROLES = ['G', 'LD', 'RD', 'LW', 'C', 'RW'];   // ROM line-set order
const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();
function crc32u(prev, bytes) {
  let c = ~prev >>> 0;
  for (let i = 0; i < bytes.length; i++) c = CRC_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8);
  return ~c >>> 0;
}
export function parseRoster(rom) {
  const be16 = (a) => (rom[a] << 8) | rom[a + 1];
  const be32 = (a) => ((rom[a] << 24) | (rom[a + 1] << 16) | (rom[a + 2] << 8) | rom[a + 3]) >>> 0;
  const text = (a, n) => String.fromCharCode(...rom.subarray(a, a + n));
  if (be32(0x30a) !== 0) return null;
  const teams = [], players = [];
  let crc = 0;
  for (let t = 0; t < 28; t++) {
    const base = be32(0x30e + 4 * t);
    if (base < 0x30e + 4 * 28 || base >= 0x100000 - 64 || (base & 1)) return null;
    const hdr = [0, 1, 2, 3, 4, 5].map((i) => be16(base + 2 * i));
    const str = [];
    for (let i = 0, a = base + hdr[2]; i < 3; i++) {   // city, abbreviation, nickname
      const n = be16(a);
      if (n < 2 || n >= 64) return null;
      let len = 0;
      while (len < n - 2 && rom[a + 2 + len]) len++;
      str.push(text(a + 2, len));
      a += n;
    }
    const l1 = rom.subarray(base + hdr[3], base + hdr[3] + 6);   // line 1 (G LD RD LW C RW)
    const team = { idx: t, city: str[0], abbr: str[1], nick: str[2], players: [] };
    for (let p = base + hdr[0], slot = 0; be16(p) !== 2; slot++) {
      const ln = be16(p);
      if (ln < 4 || ln > 40 || slot >= 26) return null;
      let len = ln - 2;
      while (len > 0 && rom[p + 2 + len - 1] === 0) len--;
      const attr = rom.slice(p + ln, p + ln + 8);
      crc = crc32u(crc, [t, slot]);
      crc = crc32u(crc, attr);
      crc = crc32u(crc, [...rom.subarray(p + 2, p + 2 + len), 0]);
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
  if (players.length !== 684 || crc !== ROSTER_CRC) return null;
  return { teams, byTok: new Map(players.map((p) => [p.tok, p])) };
}
// The desktop picker's summary: ratings on the ROM's own 0-6 scale.
export function pickDetail(p) {
  const a = p.attr;
  return p.goalie
    ? `#${p.jersey} G  Glove L ${a[7] & 15} R ${a[7] >> 4}  Stick L ${a[6] & 15} R ${a[6] >> 4}`
    : `#${p.jersey} ${p.role}  Spd ${a[2] >> 4}  Off ${a[2] & 15}  Def ${a[3] >> 4}  Shot ${a[3] & 15}  Chk ${a[4] >> 4}`;
}

// ── this browser's picks: one skater and one goalie, kept in localStorage ───
// ('--' = team default). Both pages read the same keys.
export function myPicks() {
  return { S: localStorage.getItem('nhl94.pick.S') || '--', G: localStorage.getItem('nhl94.pick.G') || '--' };
}
export function storePick(cls, tok) {
  if (tok === '--') localStorage.removeItem(`nhl94.pick.${cls}`);
  else localStorage.setItem(`nhl94.pick.${cls}`, tok);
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
// The page supplies the markup (#pick-dlg, #pick-title, #pick-search,
// #pick-list, #pick-default). onChoose(cls, tok) gets 'S' or 'G' and a token
// ('--' = team default) and stores it.
export function initPicker({ getRoster, onChoose }) {
  const $ = (id) => document.getElementById(id);
  let goalie = false, first = null;
  function render() {
    const roster = getRoster();
    const words = $('pick-search').value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const cur = myPicks()[goalie ? 'G' : 'S'];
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
    $('pick-dlg').close();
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
      $('pick-search').value = '';
      render();
      $('pick-dlg').showModal();
      $('pick-search').focus();
    },
  };
}
