import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import config from './vite.config.js';

function matchesViteProxy(url, proxyConfig) {
  return Object.keys(proxyConfig).some((context) => {
    if (context.startsWith('^')) {
      return new RegExp(context).test(url);
    }
    return url.startsWith(context);
  });
}

describe('vite dev server proxy', () => {
  const proxy = config.server.proxy;

  it('proxies backend prefix routes and favicons', () => {
    for (const url of [
      '/a/getLinks',
      '/a/login',
      '/g?q=docs',
      '/o',
      '/o?s=abc123',
      '/s?q=doc',
      '/favicon.ico',
      '/favicon.png',
    ]) {
      assert.equal(matchesViteProxy(url, proxy), true, `expected ${url} to be proxied`);
    }
  });

  it('does not hijack Vite /src/* modules or unrelated root paths', () => {
    for (const url of [
      '/',
      '/src/main.jsx',
      '/src/App.jsx',
      '/src/styles.css',
      '/assets/logo.png',
      '/guide',
      '/other',
    ]) {
      assert.equal(matchesViteProxy(url, proxy), false, `expected ${url} NOT to be proxied`);
    }
  });
});
