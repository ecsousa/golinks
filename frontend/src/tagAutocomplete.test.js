// SPDX-License-Identifier: AGPL-3.0-or-later

import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  commitTagText,
  filterTagSuggestions,
  moveHighlightIndex,
  resolveTagKeyAction,
} from './tagAutocomplete.js';

describe('filterTagSuggestions', () => {
  it('returns empty array for empty or whitespace-only query', () => {
    assert.deepEqual(filterTagSuggestions('', ['docs', 'work'], []), []);
    assert.deepEqual(filterTagSuggestions('   ', ['docs', 'work'], []), []);
  });

  it('ranks prefix matches before substring matches, alphabetically within each group', () => {
    const all = ['my-docs', 'docker', 'docs', 'api-docs', 'work'];
    assert.deepEqual(filterTagSuggestions('doc', all, []), [
      'docker',
      'docs',
      'api-docs',
      'my-docs',
    ]);
  });

  it('matches and excludes selected tags case-insensitively and trims query', () => {
    const all = ['Docs', 'Docker', 'Work', 'my-docs'];
    assert.deepEqual(filterTagSuggestions('  DOC ', all, ['docs']), [
      'Docker',
      'my-docs',
    ]);
  });

  it('deduplicates tags and handles missing arrays safely', () => {
    assert.deepEqual(
      filterTagSuggestions('d', ['docs', 'docs', 'dev'], undefined),
      ['dev', 'docs']
    );
    assert.deepEqual(filterTagSuggestions('d', null, null), []);
  });
});

describe('moveHighlightIndex', () => {
  it('wraps forward and backward across suggestion bounds', () => {
    assert.equal(moveHighlightIndex(0, 1, 3), 1);
    assert.equal(moveHighlightIndex(2, 1, 3), 0);
    assert.equal(moveHighlightIndex(0, -1, 3), 2);
    assert.equal(moveHighlightIndex(0, 1, 1), 0);
  });

  it('returns -1 when count is zero or negative', () => {
    assert.equal(moveHighlightIndex(0, 1, 0), -1);
    assert.equal(moveHighlightIndex(0, -1, -2), -1);
  });
});

describe('commitTagText', () => {
  it('splits whitespace, normalizes to lowercase, and skips duplicates', () => {
    assert.deepEqual(commitTagText('  Work  DOCS work ', ['work']), [
      'work',
      'docs',
    ]);
  });

  it('returns currentTags reference unchanged when rawText has no words', () => {
    const current = ['work'];
    assert.equal(commitTagText('   ', current), current);
  });
});

describe('resolveTagKeyAction', () => {
  it('ignores keystrokes during IME composition', () => {
    assert.equal(
      resolveTagKeyAction({
        key: 'Enter',
        isComposing: true,
        showSuggestions: true,
      }),
      null
    );
    assert.equal(
      resolveTagKeyAction({
        key: 'ArrowDown',
        keyCode: 229,
        showSuggestions: true,
      }),
      null
    );
  });

  it('does not hijack Shift+Tab to accept or commit a tag', () => {
    assert.equal(
      resolveTagKeyAction({
        key: 'Tab',
        shiftKey: true,
        showSuggestions: true,
        hasInput: true,
      }),
      null
    );
    assert.equal(
      resolveTagKeyAction({
        key: 'Tab',
        shiftKey: true,
        showSuggestions: false,
        hasInput: true,
      }),
      null
    );
  });

  it('maps navigation, acceptance, dismissal, commit, and backspace actions', () => {
    assert.equal(
      resolveTagKeyAction({ key: 'ArrowDown', showSuggestions: true }),
      'next'
    );
    assert.equal(
      resolveTagKeyAction({ key: 'ArrowUp', showSuggestions: true }),
      'prev'
    );
    assert.equal(
      resolveTagKeyAction({ key: 'Enter', showSuggestions: true }),
      'accept'
    );
    assert.equal(
      resolveTagKeyAction({ key: 'Tab', shiftKey: false, showSuggestions: true }),
      'accept'
    );
    assert.equal(
      resolveTagKeyAction({ key: 'Escape', showSuggestions: true }),
      'dismiss'
    );
    assert.equal(
      resolveTagKeyAction({
        key: 'Tab',
        shiftKey: false,
        showSuggestions: false,
        hasInput: true,
      }),
      'commit'
    );
    assert.equal(
      resolveTagKeyAction({
        key: 'Backspace',
        showSuggestions: false,
        hasInput: false,
        hasTags: true,
      }),
      'remove-last'
    );
  });
});
