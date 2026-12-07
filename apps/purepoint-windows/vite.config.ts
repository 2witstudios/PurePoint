/// <reference types="vitest/config" />
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

const uiRoot = fileURLToPath(new URL('./ui', import.meta.url));
// Tests read the macOS theme sources and docs/reference from outside the app (WIN-5.8).
const repoRoot = fileURLToPath(new URL('../..', import.meta.url));
const outDir = fileURLToPath(new URL('./dist', import.meta.url));
// The Point Guard chat tests run the real bridge (apps/purepoint-mobile/bridge) in-process
// (WIN-9.4); its one package import, `ws`, resolves to this app's copy.
const wsPackage = fileURLToPath(new URL('./node_modules/ws/wrapper.mjs', import.meta.url));

/**
 * Whether the e2e hooks on `window` are honoured (`__PU_TEST_HOOKS__`): never in a release
 * bundle, where a page script setting `__PU_OPENER_SPY__` could otherwise silence the opener.
 * `tauri build --debug` (the e2e app) sets TAURI_ENV_DEBUG; the dev server and Vitest are not
 * production builds.
 */
export function testHooksEnabled(mode: string, env: NodeJS.ProcessEnv = process.env): boolean {
  return env.TAURI_ENV_DEBUG === 'true' || mode !== 'production';
}

/** Settings › About's Build (WIN-8.11): the commit the app is built from. */
function buildId(): string {
  try {
    return execFileSync('git', ['rev-parse', '--short', 'HEAD'], { encoding: 'utf8' }).trim();
  } catch {
    return 'dev';
  }
}

// Tauri loads the dev server from a fixed port and the production bundle from
// ../dist (see src-tauri/tauri.conf.json); keep the two in step.
export default defineConfig(({ mode }) => ({
  root: uiRoot,
  plugins: [react()],
  clearScreen: false,
  define: {
    __PUREPOINT_BUILD__: JSON.stringify(buildId()),
    __PU_TEST_HOOKS__: JSON.stringify(testHooksEnabled(mode)),
  },
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ['**/src-tauri/**'] },
    ...(process.env.VITEST ? { fs: { allow: [repoRoot] } } : {}),
  },
  envPrefix: ['VITE_', 'TAURI_ENV_'],
  build: {
    outDir,
    emptyOutDir: true,
    // WebView2 is Chromium-based and evergreen on Windows 11 (DEC-12).
    target: 'chrome120',
    sourcemap: !!process.env.TAURI_ENV_DEBUG,
  },
  test: {
    root: uiRoot,
    environment: 'jsdom',
    globals: true,
    setupFiles: ['./src/test/setup.ts'],
    // Above the 5 s waits in setup.ts, so a slow machine fails a wait (with its message) before
    // the test; a hang still ends.
    testTimeout: 20_000,
    // Keep tokens.css real so tokens.test.ts can read it with ?raw (Vitest empties CSS by default).
    css: { include: [/tokens.css/] },
    alias: [{ find: /^ws$/, replacement: wsPackage }],
  },
}));
