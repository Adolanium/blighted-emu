// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { browseText, canUse, emptyListText, kindName, kindUse, pickedText, usedText } from './settings-model.js';

const USABLE = { usable: true, text: '12 recordings, capture index found.' };
const EMPTY = { usable: false, text: '0 retail-bot runs found.' };

test('each folder kind has a name and a use', () => {
  assert.equal(kindName('captures'), 'Captures folder');
  assert.equal(kindName('judge_runs'), 'Retail-bot results folder');
  assert.match(kindUse('judge_runs'), /retail-bot run --out/);
  assert.equal(kindName('other'), 'other');
});

test('a used folder says what it holds or the next step', () => {
  assert.equal(usedText({ path: null }), 'None is set. Pick a folder.');
  assert.match(usedText({ path: '/a', holds: null }), /cannot be read/);
  assert.equal(usedText({ path: '/a', holds: USABLE }), USABLE.text);
});

test('a used folder says who picked it', () => {
  const time = (ms) => `t${ms}`;
  assert.equal(pickedText({ path: null }, time), '');
  assert.equal(pickedText({ path: '/a', changed_by: null }, time), 'From the admin config.');
  assert.equal(pickedText({ path: '/a', changed_by: 'gm one', changed_at_unix_ms: 5 }, time), 'Picked by gm one at t5.');
});

test('only an opened folder that holds something can be used', () => {
  assert.equal(canUse({ path: null, holds: null }), false);
  assert.equal(canUse({ path: '/a', holds: EMPTY }), false);
  assert.equal(canUse({ path: '/a', holds: USABLE }), true);
  assert.equal(canUse(null), false);
});

test('the picker line and the empty list say what to do', () => {
  assert.match(browseText({ path: null }), /allowed folders/);
  assert.equal(browseText({ path: '/a', holds: USABLE }), USABLE.text);
  assert.match(browseText({ path: '/a', holds: EMPTY }), /go up/);
  assert.match(emptyListText({ path: null }), /\[folders\] roots/);
  assert.equal(emptyListText({ path: '/a' }), 'No folders inside this one.');
});
