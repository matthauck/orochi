import { defineConfig } from 'vitest/config';
import { svelte } from '@sveltejs/vite-plugin-svelte';

// `make dev` sets OROCHI_DAEMON_URL to the running daemon (default bind 127.0.0.1:7878).
// eslint-disable-next-line @typescript-eslint/no-explicit-any
const target: string = (globalThis as any).process?.env?.OROCHI_DAEMON_URL ?? 'http://127.0.0.1:7878';

// `make dev` also passes a session token (OROCHI_DEV_TOKEN). The dev server hands it to the page as
// `window.__OROCHI_TOKEN__` (in memory; nothing is stored), so full reloads keep working.
// eslint-disable-next-line @typescript-eslint/no-explicit-any
const devToken: string | undefined = (globalThis as any).process?.env?.OROCHI_DEV_TOKEN || undefined;

export default defineConfig(({ mode }) => ({
  base: './',
  plugins: [
    svelte(),
    {
      name: 'orochi-dev-token',
      apply: 'serve',
      transformIndexHtml: () =>
        devToken
          ? [{ tag: 'script', children: `window.__OROCHI_TOKEN__ = ${JSON.stringify(devToken).replace(/</g, '\\u003c')};`, injectTo: 'head-prepend' as const }]
          : [],
    },
  ],
  resolve: mode === 'test' ? { conditions: ['browser'] } : undefined,
  server: {
    proxy: {
      '/api': { target, ws: true, changeOrigin: true },
      '/internal': { target, changeOrigin: true },
    },
  },
  // 700 kB: the largest chunk is ghostty-web (~640 kB), already split out by TerminalView's dynamic import and
  // only fetched when the Terminal tab opens. The package inlines its WASM as base64, so it can't shrink
  // further. The entry chunk (~520 kB) stays under the limit, so the warning still flags real growth.
  build: { outDir: 'dist', sourcemap: false, chunkSizeWarningLimit: 700 },
  test: { environment: 'jsdom', include: ['src/**/*.test.ts'] },
}));
