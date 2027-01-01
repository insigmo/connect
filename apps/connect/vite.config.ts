import { defineConfig } from 'vitest/config';

export default defineConfig(({ mode }) => ({
  clearScreen: false,
  server: { port: 5183, strictPort: true, host: '127.0.0.1' },
  // The demo shows invented people without the Rust side. It is never shipped.
  define: { __DEMO__: JSON.stringify(mode === 'demo') },
  build: {
    target: ['chrome111', 'safari16.4'],
    outDir: mode === 'demo' ? 'dist-demo' : 'dist',
    // Everything is a file of the app, so the content policy needs no `data:`.
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
  },
  test: { environment: 'happy-dom', include: ['src/**/*.test.{ts,tsx}'], setupFiles: ['src/test-setup.ts'] },
}));
