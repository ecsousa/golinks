// SPDX-License-Identifier: AGPL-3.0-or-later

import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { resolveAppVersion } from './version.js';

describe('resolveAppVersion', () => {
  it('returns release versions as-is', () => {
    assert.equal(resolveAppVersion('1.2.3'), '1.2.3');
  });

  it('returns 7-character git SHAs as-is', () => {
    assert.equal(resolveAppVersion('a1b2c3d'), 'a1b2c3d');
  });

  it('trims surrounding whitespace', () => {
    assert.equal(resolveAppVersion('  1.2.3\n'), '1.2.3');
  });

  it('falls back to "local build" for empty or whitespace-only strings', () => {
    assert.equal(resolveAppVersion(''), 'local build');
    assert.equal(resolveAppVersion('   '), 'local build');
  });

  it('falls back to "local build" for undefined and null', () => {
    assert.equal(resolveAppVersion(undefined), 'local build');
    assert.equal(resolveAppVersion(null), 'local build');
  });
});
