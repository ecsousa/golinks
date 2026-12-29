// SPDX-License-Identifier: AGPL-3.0-or-later

import { afterEach, beforeEach, describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  THEME_STORAGE_KEY,
  applyThemeAttribute,
  getEffectiveTheme,
  getStoredTheme,
  getSystemTheme,
  saveThemePreference,
  subscribeToSystemTheme,
} from './theme.js';

function createMockEnvironment({ stored = null, prefersDark = false, throwStorage = false, throwMatchMedia = false } = {}) {
  const store = new Map();
  if (stored !== null) {
    store.set(THEME_STORAGE_KEY, stored);
  }
  const listeners = new Set();

  const localStorage = {
    getItem(key) {
      if (throwStorage) throw new Error('storage blocked');
      return store.has(key) ? store.get(key) : null;
    },
    setItem(key, value) {
      if (throwStorage) throw new Error('storage blocked');
      store.set(key, String(value));
    },
  };

  const mql = {
    matches: prefersDark,
    addEventListener(type, fn) {
      if (type === 'change') listeners.add(fn);
    },
    removeEventListener(type, fn) {
      if (type === 'change') listeners.delete(fn);
    },
    dispatchChange(matches) {
      mql.matches = matches;
      for (const fn of listeners) {
        fn({ matches });
      }
    },
  };

  const documentElement = {
    dataset: {},
    style: {},
  };

  const win = {
    localStorage,
    matchMedia: throwMatchMedia
      ? () => {
          throw new Error('matchMedia blocked');
        }
      : () => mql,
  };

  const doc = { documentElement };

  return { win, doc, store, mql, listeners, documentElement };
}

describe('theme helpers', () => {
  let originalWindow;
  let originalDocument;

  beforeEach(() => {
    originalWindow = globalThis.window;
    originalDocument = globalThis.document;
  });

  afterEach(() => {
    globalThis.window = originalWindow;
    globalThis.document = originalDocument;
  });

  it('uses golinks-theme as the storage key', () => {
    assert.equal(THEME_STORAGE_KEY, 'golinks-theme');
  });

  it('reads valid stored themes and ignores invalid values', () => {
    const envLight = createMockEnvironment({ stored: 'light' });
    globalThis.window = envLight.win;
    assert.equal(getStoredTheme(), 'light');

    const envDark = createMockEnvironment({ stored: 'dark' });
    globalThis.window = envDark.win;
    assert.equal(getStoredTheme(), 'dark');

    const envInvalid = createMockEnvironment({ stored: 'sepia' });
    globalThis.window = envInvalid.win;
    assert.equal(getStoredTheme(), null);
  });

  it('handles localStorage errors gracefully', () => {
    const env = createMockEnvironment({ throwStorage: true });
    globalThis.window = env.win;
    globalThis.document = env.doc;

    assert.equal(getStoredTheme(), null);
    saveThemePreference('dark');
    assert.equal(env.documentElement.dataset.theme, 'dark');
    assert.equal(env.documentElement.style.colorScheme, 'dark');
  });

  it('detects system theme and falls back to light on matchMedia failure', () => {
    const envDark = createMockEnvironment({ prefersDark: true });
    globalThis.window = envDark.win;
    assert.equal(getSystemTheme(), 'dark');

    const envLight = createMockEnvironment({ prefersDark: false });
    globalThis.window = envLight.win;
    assert.equal(getSystemTheme(), 'light');

    const envError = createMockEnvironment({ throwMatchMedia: true });
    globalThis.window = envError.win;
    assert.equal(getSystemTheme(), 'light');
  });

  it('prefers stored theme over system theme in getEffectiveTheme', () => {
    const envOverride = createMockEnvironment({ stored: 'light', prefersDark: true });
    globalThis.window = envOverride.win;
    assert.equal(getEffectiveTheme(), 'light');

    const envFallback = createMockEnvironment({ stored: null, prefersDark: true });
    globalThis.window = envFallback.win;
    assert.equal(getEffectiveTheme(), 'dark');
  });

  it('applies dataset.theme and style.colorScheme', () => {
    const env = createMockEnvironment();
    globalThis.document = env.doc;

    applyThemeAttribute('dark');
    assert.equal(env.documentElement.dataset.theme, 'dark');
    assert.equal(env.documentElement.style.colorScheme, 'dark');

    applyThemeAttribute('light');
    assert.equal(env.documentElement.dataset.theme, 'light');
    assert.equal(env.documentElement.style.colorScheme, 'light');
  });

  it('saves theme preference and applies it to documentElement', () => {
    const env = createMockEnvironment();
    globalThis.window = env.win;
    globalThis.document = env.doc;

    saveThemePreference('dark');
    assert.equal(env.store.get(THEME_STORAGE_KEY), 'dark');
    assert.equal(env.documentElement.dataset.theme, 'dark');
    assert.equal(env.documentElement.style.colorScheme, 'dark');
  });

  it('follows system theme changes only when no manual preference is stored', () => {
    const env = createMockEnvironment({ stored: null, prefersDark: false });
    globalThis.window = env.win;
    globalThis.document = env.doc;

    const observed = [];
    const unsubscribe = subscribeToSystemTheme((next) => observed.push(next));

    env.mql.dispatchChange(true);
    assert.deepEqual(observed, ['dark']);
    assert.equal(env.documentElement.dataset.theme, 'dark');
    assert.equal(env.documentElement.style.colorScheme, 'dark');

    saveThemePreference('light');
    env.mql.dispatchChange(true);
    assert.deepEqual(observed, ['dark']);
    assert.equal(env.documentElement.dataset.theme, 'light');

    unsubscribe();
    assert.equal(env.listeners.size, 0);
  });

  it('returns a safe no-op unsubscribe when matchMedia throws', () => {
    const env = createMockEnvironment({ throwMatchMedia: true });
    globalThis.window = env.win;
    globalThis.document = env.doc;

    const unsubscribe = subscribeToSystemTheme(() => {});
    assert.doesNotThrow(() => unsubscribe());
  });
});
