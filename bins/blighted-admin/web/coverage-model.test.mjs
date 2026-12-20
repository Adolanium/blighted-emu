// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { ALL, agoText, classTotals, firstFilter, nearText, otherMapText, pinsLine, replayUrl, shortName, classWord, judgeWord, ourText, rowsIn, sideWord, sourceLines, spotsLine } from './coverage-model.js';

const ROWS = [
  { side: 'client', index: 1, class: 'missing_code', handled: 0, ignored: 4, unread: 1, sent: 0, judge: 'not_judged' },
  { side: 'server', index: 2, class: 'done', handled: 0, ignored: 0, unread: 0, sent: 9, judge: 'passed' },
  { side: 'client', index: 3, class: 'missing_code', handled: 0, ignored: 0, unread: 0, sent: 0, judge: 'failed' },
];

test('rows filter by class and total by class', () => {
  assert.equal(rowsIn(ROWS, ALL).length, 3);
  assert.deepEqual(rowsIn(ROWS, 'missing_code').map((row) => row.index), [1, 3]);
  const totals = classTotals(ROWS);
  assert.equal(totals.find((total) => total.name === 'missing_code').count, 2);
  assert.equal(totals.find((total) => total.name === 'done').count, 1);
  assert.equal(firstFilter(totals), 'missing_code');
  assert.equal(firstFilter(classTotals([ROWS[1]])), 'done');
  assert.equal(firstFilter(classTotals([])), ALL);
});

test('classes, sides and marks have plain words', () => {
  assert.equal(classWord('done_without_proof'), 'Works, not proven');
  assert.equal(sideWord('client'), 'From the client');
  assert.equal(judgeWord('not_judged'), 'Not judged');
  assert.equal(shortName('Javelin::ClientMessages::ChatFacet_Mute'), 'ChatFacet_Mute');
  assert.equal(shortName(null), '');
});

test('our side says handled, dropped and sent', () => {
  assert.equal(ourText(ROWS[0]), '0 handled, 4 dropped, 1 did not read');
  assert.equal(ourText(ROWS[1]), '9 sent');
});

test('the source lines say since when and what to set', () => {
  assert.equal(agoText(0, 185 * 60_000), '3 h 5 min');
  assert.equal(agoText(0, 45 * 60_000), '45 min');
  const none = sourceLines({ ledgers: 7, pages: [], since_unix_ms: null, judge_runs_set: false, judge_runs: 0 }, 0);
  assert.match(none[1], /no sim shows/);
  assert.match(none[2], /judge_runs/);
  const some = sourceLines({ ledgers: 7, pages: ['a:1'], since_unix_ms: 0, judge_runs_set: true, judge_runs: 2 }, 60_000);
  assert.match(some[1], /1 sim \(a:1\), counting for 1 min/);
  assert.match(some[2], /2 retail-bot runs/);
});

test('a pin opens its recording at its time', () => {
  assert.equal(replayUrl('a b/ledger.bin', 1500), '/web/captures.html?session=a+b%2Fledger.bin&at=1500');
});

test('the spots line says how far the read is', () => {
  assert.match(spotsLine({ ready: false, read: 3, total: 10, failed: 0 }), /3 of 10 recordings read/);
  assert.equal(spotsLine({ ready: true, read: 10, total: 10, failed: 0 }), 'Spots from 10 retail recordings.');
  assert.match(spotsLine({ ready: true, read: 10, total: 10, failed: 2 }), /8 retail recordings\. 2 could not/);
});

test('the pins line counts the maps and the grey pins', () => {
  const ready = { ready: true, read: 1, total: 1, failed: 0 };
  assert.match(pinsLine({ spots: ready, pins: [], other_maps: [] }), /No retail recording/);
  const view = { spots: ready, pins: [{ known: true }, { known: false }], other_maps: [{ level: 'NW_Test', count: 3 }] };
  assert.match(pinsLine(view), /^2 on the open-world map, 3 on other maps\. 1 grey/);
  assert.match(pinsLine({ spots: { ready: false, read: 0, total: 4 }, pins: [], other_maps: [] }), /0 of 4/);
  assert.equal(nearText({ name: 'First Town', region: 'Shore', count: 2 }), 'First Town (Shore): 2');
  assert.equal(otherMapText({ level: 'NW_Test', count: 3 }), 'NW_Test: 3');
});
