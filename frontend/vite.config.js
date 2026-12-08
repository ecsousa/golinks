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
              href: '/?action=opensearch',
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
      '/': {
        target: 'http://localhost:8080',
        changeOrigin: true,
        bypass(req) {
          if (!req.url || !req.url.includes('action=')) {
            return req.url;
          }
        },
      },
    },
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
  },
});
