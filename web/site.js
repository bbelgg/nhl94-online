// site.js -- what every page shares: the header, in-page dialogs, stored
// settings and the dev-host check.
//
//   initHeader('lobby' | 'practice')   site name + links to the other pages
//   DEV_HOST                            served from this machine (localhost, *.test)
//   loadJson(key, fallback)             a localStorage JSON value, or fallback
//   showDialog({ title, text, ok, cancel, input })   -> Promise<false | true | string>
//     input: { type, placeholder, maxLength } asks for text; { value } shows a read-only one
//
// The dialogs replace alert/confirm/prompt: those block the page (a lobby
// message waits behind them) and some embedded browsers drop them.

const PAGES = [
  ['lobby', './', 'Online lobby'],
  ['practice', 'offline.html', 'Practice vs CPU'],
];

export function initHeader(current) {
  const header = document.querySelector('body > header');
  const extra = [...header.childNodes];
  const h1 = document.createElement('h1');
  const home = document.createElement('a');
  home.href = './';
  home.textContent = 'NHL ’94 Online';
  h1.append(home);
  const nav = document.createElement('nav');
  nav.className = 'row';
  nav.setAttribute('aria-label', 'Pages');
  for (const [id, href, text] of PAGES) {
    if (id === current) continue;
    const a = document.createElement('a');
    a.href = href; a.textContent = text;
    nav.appendChild(a);
  }
  nav.append(...extra);
  header.replaceChildren(h1, nav);
}

// Developer knobs in the address (?lobby=, ?pacer=, ?GENESIS_*=...) work only
// here: on the public site a shared link must not change someone's game.
export const DEV_HOST = /^(localhost|127\.0\.0\.1|\[::1\])$|\.(localhost|test)$/.test(location.hostname);

export function loadJson(key, fallback) {
  try {
    const v = JSON.parse(localStorage.getItem(key));
    return v && typeof v === 'object' && !Array.isArray(v) ? v : fallback;
  } catch (e) {
    return fallback;
  }
}

// A modal question. Resolves false (cancel / Esc), true (ok), or the typed
// text when `input` is given ({ type, placeholder }).
export function showDialog({ title, text = '', ok = 'OK', cancel = '', input = null, danger = false }) {
  const dlg = document.createElement('dialog');
  dlg.className = 'site-dlg';
  const form = document.createElement('form');
  form.method = 'dialog';
  const h = document.createElement('h2');
  h.textContent = title;
  form.append(h);
  if (text) {
    const p = document.createElement('p');
    p.textContent = text;
    form.append(p);
  }
  let field = null;
  if (input) {
    field = document.createElement('input');
    field.type = input.type || 'text';
    field.placeholder = input.placeholder || '';
    field.maxLength = input.maxLength || 64;
    field.autocomplete = 'off';
    if (input.value) { field.value = input.value; field.readOnly = true; }
    form.append(field);
  }
  const row = document.createElement('div');
  row.className = 'row end';
  if (cancel) {
    // type=button: Enter in the field submits with the first *submit* button, which must be OK.
    const c = document.createElement('button');
    c.type = 'button';
    c.className = 'secondary';
    c.textContent = cancel;
    c.onclick = () => dlg.close('cancel');
    row.append(c);
  }
  const b = document.createElement('button');
  b.value = 'ok';
  b.textContent = ok;
  if (danger) b.className = 'danger';
  row.append(b);
  form.append(row);
  dlg.append(form);
  document.body.append(dlg);
  return new Promise((resolve) => {
    dlg.addEventListener('close', () => {
      dlg.remove();
      if (dlg.returnValue !== 'ok') resolve(false);
      else resolve(field ? field.value : true);
    });
    dlg.showModal();
    (field || b).focus();
    if (field && field.readOnly) field.select();
  });
}
