// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { ALL, OPEN, emptyText, issueBody, issuesIn, linksOf, sourceText, statusWord, takenBy, withStatus } from './issues-model.js';

const ISSUES = [
  { id: 1, title: 'doors stick', body: '', status: 'new', taken_by: null, links: [] },
  { id: 2, title: 'fall damage', body: 'x', status: 'fixed', taken_by: 'gm one', links: ['https://example.test/2'], source: { name: 'triage', id: '7' } },
  { id: 3, title: 'chat lag', body: '', status: 'wont_fix', taken_by: null, links: [] },
];

test('the filter shows all, the open ones, or one status', () => {
  assert.equal(issuesIn(ISSUES, ALL).length, 3);
  assert.deepEqual(issuesIn(ISSUES, OPEN).map((issue) => issue.id), [1]);
  assert.deepEqual(issuesIn(ISSUES, 'fixed').map((issue) => issue.id), [2]);
});

test('statuses have plain words', () => {
  assert.equal(statusWord('wont_fix'), 'Not a bug');
  assert.equal(statusWord('confirmed'), 'Seen again');
  assert.equal(statusWord('other'), 'other');
});

test('a body keeps the issue and changes one thing', () => {
  assert.deepEqual(linksOf(' https://a.test\nhttps://b.test  '), ['https://a.test', 'https://b.test']);
  assert.deepEqual(issueBody({ title: ' t ', body: ' b ' }), { title: 't', body: 'b', status: 'new', taken_by: null, links: [] });
  assert.equal(withStatus(ISSUES[1], 'new').taken_by, 'gm one');
  assert.deepEqual(withStatus(ISSUES[1], 'new').links, ['https://example.test/2']);
  assert.equal(takenBy(ISSUES[0], 'gm two').status, 'fixing');
  assert.equal(takenBy(ISSUES[0], 'gm two').taken_by, 'gm two');
  assert.equal(takenBy(ISSUES[1], 'gm two').status, 'fixed');
  assert.equal(sourceText(ISSUES[1]), 'from triage 7');
  assert.equal(sourceText(ISSUES[0]), '');
});

test('an empty list says the next step', () => {
  assert.match(emptyText({ available: false, issues: [] }, ALL), /global_database/);
  assert.match(emptyText({ available: true, issues: [], import_source: 'triage' }, ALL), /import the triage list/);
  assert.match(emptyText({ available: true, issues: [], import_source: null }, ALL), /Write one/);
  assert.match(emptyText({ available: true, issues: ISSUES }, OPEN), /Pick All/);
});
