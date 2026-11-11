import { defineConfig } from 'vitest/config';
import { svelte } from '@sveltejs/vite-plugin-svelte';

// `make dev` sets OROCHI_DAEMON_URL to the running daemon (default bind 127.0.0.1:7878).
// eslint-disable-next-line @typescript-eslint/no-explicit-any
const target: string = (globalThis as any).process?.env?.OROCHI_DAEMON_URL ?? 'http://127.0.0.1:7878';

export default defineConfig(({ mode }) => ({
  base: './',
  plugins: [svelte()],
  resolve: mode === 'test' ? { conditions: ['browser'] } : undefined,
  server: {
    proxy: {
      '/api': { target, ws: true, changeOrigin: true },
      '/internal': { target, changeOrigin: true },
    },
  },
  build: { outDir: 'dist', sourcemap: false, chunkSizeWarningLimit: 600 },
  test: { environment: 'jsdom', include: ['src/**/*.test.ts'] },
}));
