#!/usr/bin/env node
// Test reports from the site's test page (web/test.html): one small HTTP
// service behind nginx (location = /api/report), no dependencies.
//
//   NHL94_REPORTS_PORT  listen port on 127.0.0.1 (default 8766)
//   NHL94_REPORTS_DIR   where reports.jsonl grows (default $STATE_DIRECTORY,
//                       which systemd sets, else ./reports)
//
// POST /api/report with a JSON body: the report is checked, cut down to the
// fields the page sends (each capped in length) and appended as one line to
// reports.jsonl with the time it arrived and the browser's User-Agent. The
// sender's IP address is not stored. nginx limits the rate per address; this
// limits the body (64 KB) and the file (stops taking reports at 50 MB).
// Read the reports with web/deploy/deploy_reports.sh fetch.

import { createServer } from 'node:http';
import { appendFileSync, mkdirSync, statSync } from 'node:fs';
import { join } from 'node:path';

const PORT = +(process.env.NHL94_REPORTS_PORT || 8766);
const DIR = process.env.NHL94_REPORTS_DIR || process.env.STATE_DIRECTORY || './reports';
const FILE = join(DIR, 'reports.jsonl');
const MAX_BODY = 64 * 1024, MAX_FILE = 50 * 1024 * 1024, MAX_ROWS = 400;
mkdirSync(DIR, { recursive: true });

// Control characters out (they would reach a terminal when the reports are
// read); tabs and newlines stay.
const CTRL = /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/g;
const str = (v, n) => (typeof v === 'string' ? v.replace(CTRL, '').slice(0, n) : '');
const num = (v) => (typeof v === 'number' && Number.isFinite(v) ? v : null);
const flat = (o, maxKeys, valLen) => {
  const out = {};
  if (o && typeof o === 'object' && !Array.isArray(o)) {
    for (const [k, v] of Object.entries(o).slice(0, maxKeys)) {
      const key = str(k, 32);
      if (typeof v === 'boolean' || num(v) !== null) out[key] = v;
      else if (typeof v === 'string') out[key] = str(v, valLen);
    }
  }
  return out;
};

// Only what test.html sends, each field capped.
function clean(b, ua) {
  if (!b || typeof b !== 'object' || b.v !== 1) return null;
  const test = num(b.test);
  if (test === null || test < 0 || test > 9) return null;
  const rows = Array.isArray(b.measurements) ? b.measurements.slice(-MAX_ROWS).map((r) => flat(r, 40, 40)) : [];
  return {
    received: new Date().toISOString(), test,
    tester: str(b.tester, 40), browser: str(b.browser, 60), screen: str(b.screen, 20), measured_hz: num(b.measured_hz),
    checks: flat(b.checks, 20, 1), notes: str(b.notes, 8000), net: flat(b.net, 40, 8),
    page: str(b.page, 80), user_agent: str(ua, 300), measurements: rows,
  };
}

function reply(res, code, obj) {
  res.writeHead(code, { 'content-type': 'application/json', 'cache-control': 'no-store' });
  res.end(JSON.stringify(obj));
}

createServer((req, res) => {
  if (req.url !== '/api/report') return reply(res, 404, { ok: false });
  if (req.method !== 'POST') return reply(res, 405, { ok: false });
  if (!/^application\/json\b/i.test(req.headers['content-type'] || '')) return reply(res, 415, { ok: false });
  let size = 0; const parts = [];
  req.on('data', (c) => {
    size += c.length;
    if (size > MAX_BODY) { reply(res, 413, { ok: false }); req.destroy(); return; }
    parts.push(c);
  });
  req.on('end', () => {
    if (res.headersSent) return;
    let body;
    try { body = JSON.parse(Buffer.concat(parts).toString('utf8')); } catch (e) { return reply(res, 400, { ok: false }); }
    const rep = clean(body, req.headers['user-agent']);
    if (!rep) return reply(res, 400, { ok: false });
    let used = 0;
    try { used = statSync(FILE).size; } catch (e) { /* first report */ }
    if (used > MAX_FILE) return reply(res, 507, { ok: false });
    appendFileSync(FILE, JSON.stringify(rep) + '\n');
    console.log(`report: test ${rep.test}, ${rep.measurements.length} measurements, ${rep.notes.length} chars of notes`);
    reply(res, 200, { ok: true });
  });
}).listen(PORT, '127.0.0.1', () => console.log(`nhl94reports: listening on 127.0.0.1:${PORT}, writing ${FILE}`));
