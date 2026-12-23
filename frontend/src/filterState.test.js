// SPDX-License-Identifier: AGPL-3.0-or-later

import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  INITIAL_FILTER_STATE,
  hasMixedTagging,
  reconcileFilters,
} from './filterState.js';

describe('hasMixedTagging', () => {
  it('returns true when both tagged and untagged links exist', () => {
    const links = [
      { key: 'docs', target: 'https://example.com/docs', tags: ['work'] },
      { key: 'docs', target: 'https://example.com/docs?q=%s', tags: [] },
    ];
    assert.equal(hasMixedTagging(links), true);
  });

  it('returns false when all links are tagged, all untagged, or empty', () => {
    assert.equal(hasMixedTagging([]), false);
    assert.equal(
      hasMixedTagging([
        { key: 'docs', target: 'https://example.com/docs', tags: ['work'] },
      ]),
      false
    );
    assert.equal(
      hasMixedTagging([
        { key: 'notes', target: 'https://example.com/notes' },
      ]),
      false
    );
  });
});

describe('reconcileFilters', () => {
  it('preserves query, valid tags, and uncategorizedSelected and returns same reference when unchanged', () => {
    const filters = {
      query: 'doc',
      selectedTags: ['work'],
      uncategorizedSelected: true,
    };
    const links = [
      { key: 'docs', target: 'https://example.com/docs', tags: ['work'] },
      { key: 'notes', target: 'https://example.com/notes', tags: [] },
    ];
    const result = reconcileFilters(filters, links, ['work', 'personal']);
    assert.equal(result, filters);
  });

  it('drops pruned tags while preserving query and remaining valid tags', () => {
    const filters = {
      query: 'ex',
      selectedTags: ['work', 'pruned'],
      uncategorizedSelected: false,
    };
    const links = [
      { key: 'docs', target: 'https://example.com/docs', tags: ['work'] },
    ];
    const result = reconcileFilters(filters, links, ['work']);
    assert.deepEqual(result, {
      query: 'ex',
      selectedTags: ['work'],
      uncategorizedSelected: false,
    });
  });

  it('clears uncategorizedSelected when mixed tagging no longer holds', () => {
    const filters = {
      query: 'doc',
      selectedTags: ['work'],
      uncategorizedSelected: true,
    };
    const links = [
      { key: 'docs', target: 'https://example.com/docs', tags: ['work'] },
    ];
    const result = reconcileFilters(filters, links, ['work']);
    assert.deepEqual(result, {
      query: 'doc',
      selectedTags: ['work'],
      uncategorizedSelected: false,
    });
  });

  it('exposes empty INITIAL_FILTER_STATE', () => {
    assert.deepEqual(INITIAL_FILTER_STATE, {
      query: '',
      selectedTags: [],
      uncategorizedSelected: false,
    });
  });
});
