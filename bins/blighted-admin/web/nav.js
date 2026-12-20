// SPDX-License-Identifier: AGPL-3.0-or-later
// The page links of the top bar, the same on every page. A plain script placed inside the bar's
// <nav>: it writes the links where it stands while the page is read, so the bar never shows late.
(() => {
  /** Every page of the bar, in order: its address and its label. */
  const PAGES = Object.freeze([
    ['/', 'Home'],
    ['/live', 'Live'],
    ['/gm', 'GM'],
    ['/gear', 'Gear'],
    ['/staff', 'Staff'],
    ['/studio', 'Creatures'],
    ['/records', 'Records'],
    ['/issues', 'Issues'],
    ['/web/captures.html', 'Captures'],
    ['/settings', 'Settings'],
  ]);

  /** The links of the bar for the page at `pathname`, the current one marked. */
  function navLinks(pathname) {
    return PAGES.map(([href, label]) => ({ href, label, current: href === pathname }));
  }

  globalThis.navLinks = navLinks;
  const here = typeof document === 'undefined' ? null : document.currentScript;
  if (!here) return;
  // One row that scrolls sideways in a narrow window, so the links never run under the bar end.
  const row = document.createElement('span');
  row.className = 'rail-links';
  for (const link of navLinks(location.pathname)) {
    const anchor = document.createElement('a');
    anchor.href = link.href;
    anchor.textContent = link.label;
    if (link.current) anchor.setAttribute('aria-current', 'page');
    row.append(anchor);
  }
  here.before(row);
  row.querySelector('[aria-current]')?.scrollIntoView({ inline: 'nearest', block: 'nearest' });
})();
