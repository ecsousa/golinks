import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import { viteSingleFile } from 'vite-plugin-singlefile';

function opensearchLinkPlugin() {
  return {
    name: 'inject-opensearch-link',
    transformIndexHtml: {
      order: 'post',
      handler() {
        return [
          {
            tag: 'link',
            attrs: {
              rel: 'icon',
              type: 'image/png',
              href: '/favicon.png',
            },
            injectTo: 'head',
          },
          {
            tag: 'link',
            attrs: {
              rel: 'search',
              type: 'application/opensearchdescription+xml',
              title: 'Golinks',
              href: '/o',
            },
            injectTo: 'head',
          },
        ];
      },
    },
  };
}

export default defineConfig({
  plugins: [react(), viteSingleFile(), opensearchLinkPlugin()],
  server: {
    port: 3000,
    proxy: {
      '^/a(?:/|\\?|$)': { target: 'http://localhost:8080', changeOrigin: true },
      '^/g(?:/|\\?|$)': { target: 'http://localhost:8080', changeOrigin: true },
      '^/o(?:/|\\?|$)': { target: 'http://localhost:8080', changeOrigin: true },
      '^/s(?:/|\\?|$)': { target: 'http://localhost:8080', changeOrigin: true },
      '/favicon.ico': { target: 'http://localhost:8080', changeOrigin: true },
      '/favicon.png': { target: 'http://localhost:8080', changeOrigin: true },
    },
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
  },
});
