import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { buildOpenSearchUrl } from './openUrl.js';

describe('buildOpenSearchUrl', () => {
  it('encodes plain keywords and keywords with slashes', () => {
    assert.equal(buildOpenSearchUrl('docs'), '/?action=search&q=docs');
    assert.equal(buildOpenSearchUrl('docs/api'), '/?action=search&q=docs%2Fapi');
    assert.equal(buildOpenSearchUrl('docs', ''), '/?action=search&q=docs');
  });

  it('encodes keyword with parameter and special characters', () => {
    assert.equal(
      buildOpenSearchUrl('google', 'rust & axum?v=1#top'),
      '/?action=search&q=google%20rust%20%26%20axum%3Fv%3D1%23top'
    );
  });
});
