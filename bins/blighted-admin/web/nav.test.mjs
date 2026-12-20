// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';

const context = vm.createContext({});
vm.runInContext(await readFile(new URL('./nav.js', import.meta.url), 'utf8'), context);
const { navLinks } = context;

test('navLinks marks only the page it is on', () => {
  const links = navLinks('/gm');
  assert.equal(links.filter((link) => link.current).length, 1);
  assert.equal(links.find((link) => link.current).label, 'GM');
});

test('navLinks lists each page once and no removed page', () => {
  const links = navLinks('/');
  const hrefs = links.map((link) => link.href);
  assert.equal(new Set(hrefs).size, hrefs.length);
  assert.ok(!hrefs.includes('/scripts'), 'the script editor is gone');
  assert.ok(!hrefs.includes('/web/map.html'), 'the map is part of Live');
});
