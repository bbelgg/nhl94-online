// site.js -- the page header every page shares.
//
//   initHeader('lobby' | 'practice' | 'test')
//
// Fills <header> with the site name and links to the other pages. Anything
// already in the header (the lobby's connection state) stays after the links.

const PAGES = [
  ['lobby', './', 'Online lobby'],
  ['practice', 'offline.html', 'Practice vs CPU'],
  ['test', 'test.html', 'Testing'],
];

export function initHeader(current) {
  const header = document.querySelector('body > header');
  const extra = [...header.childNodes];
  const h1 = document.createElement('h1');
  h1.textContent = 'NHL ’94 Online';
  const nav = document.createElement('nav');
  nav.className = 'row';
  for (const [id, href, text] of PAGES) {
    if (id === current) continue;
    const a = document.createElement('a');
    a.href = href; a.className = 'hint'; a.textContent = text;
    nav.appendChild(a);
  }
  nav.append(...extra);
  header.replaceChildren(h1, nav);
}
