// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  MAX_BAN_HOURS, MAX_HOLD_MINUTES, MAX_ROLLBACK_ROWS, MAX_TEXT_CHARS, accountRequest, banRequest, characterId,
  charactersUrl, closeRequest, coinsText, contactUrl, economyChange, economyUrl, holdRequest, kickRequest,
  loginBanRequest, mayDo, moveOfflineRequest, removeLoginBanRequest, reportsUrl, rollbackRequest, warnRequest,
  worldAuditUrl,
} from './staff.js';

const CHARACTER = '0B1C2D3E-0000-4000-8000-000000000001';
const ROLES = [
  { action: 'staff_warn', rank: 'csr' },
  { action: 'staff_jail', rank: 'game_master' },
  { action: 'staff_rollback', rank: 'head_admin' },
];

test('a rank may do the actions of its role and of the roles below it only', () => {
  assert.equal(mayDo('csr', 'staff_warn', ROLES), true);
  assert.equal(mayDo('csr', 'staff_jail', ROLES), false);
  assert.equal(mayDo('game_master', 'staff_jail', ROLES), true);
  assert.equal(mayDo('game_master', 'staff_rollback', ROLES), false);
  assert.equal(mayDo('head_admin', 'staff_rollback', ROLES), true);
  assert.equal(mayDo('head_admin', 'staff_unknown', ROLES), false, 'an unknown action is never allowed');
  assert.equal(mayDo(null, 'staff_warn', ROLES), false, 'no rank, no action');
});

test('a character id is read in lower case and anything else is refused', () => {
  assert.equal(characterId(` ${CHARACTER} `), CHARACTER.toLowerCase());
  assert.equal(characterId('Quickfoot'), null);
});

test('every action needs a character and a reason', () => {
  assert.match(kickRequest('', 'spam').error, /character id/);
  assert.match(kickRequest(CHARACTER, '  ').error, /reason/);
  assert.match(kickRequest(CHARACTER, 'x'.repeat(MAX_TEXT_CHARS + 1)).error, /longer/);
  assert.deepEqual(kickRequest(CHARACTER, ' spam '), { request: { character: CHARACTER.toLowerCase(), reason: 'spam' } });
  assert.match(warnRequest(CHARACTER, '', 'spam').error, /warning/);
  assert.equal(warnRequest(CHARACTER, ' stop ', 'spam').request.text, 'stop');
});

test('a hold takes 0 (lift) to the longest minutes and a ban empty hours as for good', () => {
  assert.equal(holdRequest(CHARACTER, '0', 'spam').request.minutes, 0);
  assert.equal(holdRequest(CHARACTER, String(MAX_HOLD_MINUTES), 'spam').request.minutes, MAX_HOLD_MINUTES);
  assert.ok(holdRequest(CHARACTER, String(MAX_HOLD_MINUTES + 1), 'spam').error);
  assert.ok(holdRequest(CHARACTER, '1.5', 'spam').error);
  assert.equal(banRequest(CHARACTER, '', 'cheat').request.hours, null);
  assert.equal(banRequest(CHARACTER, '24', 'cheat').request.hours, 24);
  assert.ok(banRequest(CHARACTER, '0', 'cheat').error);
  assert.ok(banRequest(CHARACTER, String(MAX_BAN_HOURS + 1), 'cheat').error);
});

test('a rollback takes 1 to the most rows and a close needs an outcome', () => {
  assert.ok(rollbackRequest(CHARACTER, [], 'dupe').error);
  assert.ok(rollbackRequest(CHARACTER, Array.from({ length: MAX_ROLLBACK_ROWS + 1 }, (_, index) => index), 'dupe').error);
  assert.deepEqual(rollbackRequest(CHARACTER, [3, 4], 'dupe').request.rows, [3, 4]);
  assert.ok(closeRequest(' ').error);
  assert.deepEqual(closeRequest(' warned '), { request: { outcome: 'warned' } });
});

test('the list addresses carry only the filters that are set', () => {
  assert.equal(reportsUrl({ state: 'open', reason: '', reported: ' ', before: null }), '/api/staff/reports?state=open');
  assert.equal(reportsUrl({ state: 'all', reason: '2', reported: CHARACTER, before: 40 }),
    `/api/staff/reports?state=all&reason=2&reported=${CHARACTER}&before=40`);
  assert.equal(worldAuditUrl({ kind: 'suspect', character: '' }), '/api/staff/world-audit?kind=suspect');
  assert.equal(economyUrl(CHARACTER), `/api/staff/economy?character=${CHARACTER}`);
});

test('an economy row shows its coins in whole coins and its item change', () => {
  assert.equal(coinsText(-12345), '-123.45');
  assert.equal(coinsText(5), '0.05');
  assert.equal(economyChange({ coins: -1000, item: 'OreT1', quantity: 5 }), '-10.00 coins, +5 OreT1');
  assert.equal(economyChange({ coins: 0, item: 'OreT1', quantity: -2 }, 'Iron Ore'), '-2 Iron Ore');
  assert.equal(economyChange({ coins: 0, item: null, quantity: 0 }), 'nothing');
});

test('the character list takes a part of a name, and an offline move needs a place and a reason', () => {
  assert.equal(charactersUrl(''), '/api/staff/characters');
  assert.equal(charactersUrl(' ma '), '/api/staff/characters?search=ma');
  assert.equal(charactersUrl('ma', 500), '/api/staff/characters?search=ma&limit=500');
  assert.equal(charactersUrl('', 25, 50), '/api/staff/characters?limit=25&offset=50');
  assert.match(moveOfflineRequest('', ['1', '2', '3'], 'stuck').error, /character id/);
  assert.match(moveOfflineRequest(CHARACTER, ['1', '2', '3'], ' ').error, /reason/);
  assert.match(moveOfflineRequest(CHARACTER, ['1', '', '3'], 'stuck').error, /numbers/);
  assert.match(moveOfflineRequest(CHARACTER, ['1', 'north', '3'], 'stuck').error, /numbers/);
  assert.deepEqual(moveOfflineRequest(CHARACTER, [' 7131.7', '2392.6', '80.7 '], ' stuck at a spot '), {
    request: { character: CHARACTER.toLowerCase(), reason: 'stuck at a spot', x: 7131.7, y: 2392.6, z: 80.7 },
  });
});

test('a login ban takes the typed value or the character of the act form', () => {
  assert.deepEqual(loginBanRequest('address', ' 203.0.113.9 ', '', ' spam '), {
    request: { kind: 'address', value: '203.0.113.9', reason: 'spam' },
  });
  assert.deepEqual(loginBanRequest('email', '', CHARACTER, 'spam'), {
    request: { kind: 'email', character: CHARACTER.toLowerCase(), reason: 'spam' },
  });
  assert.match(loginBanRequest('email', '', '', 'spam').error, /character id/);
  assert.match(loginBanRequest('address', '203.0.113.9', '', ' ').error, /reason/);
  assert.match(loginBanRequest('name', 'x', '', 'spam').error, /kind/);
});

test('a login ban is removed by its kind and key', () => {
  const ban = { kind: 'email', key: 'ab01', value: 'nelly@example.org' };
  assert.deepEqual(removeLoginBanRequest(ban, ' lifted '), { request: { kind: 'email', key: 'ab01', reason: 'lifted' } });
  assert.match(removeLoginBanRequest(ban, '').error, /reason/);
});

test('the contact read and the authenticator clear name a character', () => {
  assert.equal(contactUrl(CHARACTER), `/api/staff/contact?character=${CHARACTER}`);
  assert.deepEqual(accountRequest(CHARACTER, 'lost phone'), {
    request: { character: CHARACTER.toLowerCase(), reason: 'lost phone' },
  });
  assert.match(accountRequest('', 'lost phone').error, /character id/);
});
