// SPDX-License-Identifier: AGPL-3.0-or-later

import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { getSafeNextPath, navigateAfterLogin } from './postLogin.js';

describe('getSafeNextPath', () => {
  it('accepts safe relative paths and rejects open redirects', () => {
    assert.equal(getSafeNextPath('?next=%2Fdocs'), '/docs');
    assert.equal(getSafeNextPath('?next=%2F%2Fevil.com'), null);
    assert.equal(getSafeNextPath('?next=https%3A%2F%2Fevil.com'), null);
    assert.equal(getSafeNextPath(''), null);
  });
});

describe('navigateAfterLogin', () => {
  it('replaces location with safe next path when present', () => {
    const calls = [];
    navigateAfterLogin({
      search: '?next=%2Fdocs',
      replace: (url) => calls.push(['replace', url]),
      reload: () => calls.push(['reload']),
    });
    assert.deepEqual(calls, [['replace', '/docs']]);
  });

  it('reloads the page when no safe next path is present so authenticated HTML is fetched', () => {
    const calls = [];
    navigateAfterLogin({
      search: '',
      replace: (url) => calls.push(['replace', url]),
      reload: () => calls.push(['reload']),
    });
    assert.deepEqual(calls, [['reload']]);
  });
});
