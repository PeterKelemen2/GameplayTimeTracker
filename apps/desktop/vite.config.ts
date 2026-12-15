import { noRawHtml } from '@gtt/ui/build/no-raw-html'
import vue from '@vitejs/plugin-vue'
import svgLoader from 'vite-svg-loader'
import { defineConfig } from 'vitest/config'

const isDebug = Boolean(process.env.TAURI_ENV_DEBUG)

export default defineConfig({
  plugins: [
    // Rejects raw-HTML template constructs at compile time (ADR 0011).
    vue({ template: { compilerOptions: { nodeTransforms: [noRawHtml] } } }),
    svgLoader({
      // A plain `import x from 'a.svg'` yields a URL; icons opt in with `?component`.
      defaultImport: 'url',
      svgo: true,
      svgoConfig: {
        plugins: [
          {
            name: 'preset-default',
            params: { overrides: { removeViewBox: false } },
          },
        ],
      },
    }),
  ],

  // Tauri settings, see https://v2.tauri.app/start/frontend/vite/
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      // Rust rebuilds must not trigger a frontend reload.
      ignored: ['**/src-tauri/**'],
    },
  },
  envPrefix: ['VITE_', 'TAURI_ENV_*'],
  build: {
    // Tauri uses WebView2 (Chromium) on Windows and WebKit on macOS and Linux.
    target: process.env.TAURI_ENV_PLATFORM === 'windows' ? 'chrome105' : 'safari13',
    minify: !isDebug,
    sourcemap: isDebug,
  },

  test: {
    environment: 'jsdom',
  },
})
