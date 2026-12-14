// unzip.js -- the cartridge image inside a .zip, read in the browser (no library).
//
//   isZip(bytes)                    a zip archive (local file header first)
//   await romFromZip(bytes, max)    -> { bytes, name } | { error }
//
// Game files are often shared zipped (the "Where to get NHL94.bin" link is a .zip), so the
// ROM step takes the archive and finds the image in it: the entries named .bin, .md, .gen
// or .smd, the first one 1 MB to `max` bytes. Stored and deflated entries only (what every
// zip tool writes for these); deflate goes through the browser's DecompressionStream, which
// stops reading at `max` bytes, so a crafted archive can't make the page hold more.

const ROM_EXT = /\.(bin|md|gen|smd)$/i;
const u16 = (d, a) => d[a] | (d[a + 1] << 8);
const u32 = (d, a) => (d[a] | (d[a + 1] << 8) | (d[a + 2] << 16) | (d[a + 3] << 24)) >>> 0;

export const isZip = (b) => b.length >= 4 && b[0] === 0x50 && b[1] === 0x4b && b[2] === 3 && b[3] === 4;

// The end-of-central-directory record: the last PK\5\6 in the final 64 KB + 22 bytes.
function findEnd(d) {
  for (let i = d.length - 22; i >= Math.max(0, d.length - 0x10000 - 22); i--) {
    if (u32(d, i) === 0x06054b50) return i;
  }
  return -1;
}

async function inflate(data, max) {
  if (typeof DecompressionStream === 'undefined') throw Object.assign(new Error('this browser can’t open .zip files: unzip it first'), { ours: true });
  const reader = new Blob([data]).stream().pipeThrough(new DecompressionStream('deflate-raw')).getReader();
  const parts = [];
  let n = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    n += value.length;
    if (n > max) { reader.cancel().catch(() => {}); throw Object.assign(new Error('the game file in this .zip is too big'), { ours: true }); }
    parts.push(value);
  }
  const out = new Uint8Array(n);
  let o = 0;
  for (const p of parts) { out.set(p, o); o += p.length; }
  return out;
}

export async function romFromZip(d, max) {
  const end = findEnd(d);
  if (end < 0) return { error: 'that .zip is damaged' };
  const count = u16(d, end + 10), cdOff = u32(d, end + 16);
  const found = [];
  for (let i = 0, p = cdOff; i < count && p + 46 <= d.length; i++) {
    if (u32(d, p) !== 0x02014b50) return { error: 'that .zip is damaged' };
    const flags = u16(d, p + 8), method = u16(d, p + 10), csize = u32(d, p + 20), usize = u32(d, p + 24);
    const nlen = u16(d, p + 28), elen = u16(d, p + 30), clen = u16(d, p + 32), local = u32(d, p + 42);
    const name = new TextDecoder().decode(d.subarray(p + 46, p + 46 + nlen));
    p += 46 + nlen + elen + clen;
    const base = name.split('/').pop();
    if (!ROM_EXT.test(base) || name.startsWith('__MACOSX/') || base.startsWith('._')) continue;
    found.push({ name: base, flags, method, csize, usize, local });
  }
  if (!found.length) return { error: 'there’s no game file (.bin, .md, .gen or .smd) in that .zip' };
  const e = found.find((x) => x.usize >= 0x100000 && x.usize <= max) || found[0];
  if (e.flags & 1) return { error: 'that .zip has a password: unzip it first' };
  if (e.csize === 0xffffffff || e.usize === 0xffffffff) return { error: 'that .zip is too big' };
  if (e.usize > max) return { error: 'the game file in that .zip is too big for an NHL ’94 ROM' };
  if (e.local + 30 > d.length || u32(d, e.local) !== 0x04034b50) return { error: 'that .zip is damaged' };
  const start = e.local + 30 + u16(d, e.local + 26) + u16(d, e.local + 28);
  const data = d.subarray(start, start + e.csize);
  if (data.length !== e.csize) return { error: 'that .zip is damaged' };
  try {
    if (e.method === 0) return { bytes: data.slice(), name: e.name };
    if (e.method === 8) return { bytes: await inflate(data, max), name: e.name };
  } catch (err) {
    // Our own reasons are worded for people; the browser's (a broken deflate stream) are not.
    return { error: err.ours ? err.message : 'that .zip is damaged' };
  }
  return { error: 'that .zip uses a kind of compression the page can’t open: unzip it first' };
}
