import { noRawHtml } from '@gtt/ui/build/no-raw-html'
import vue from '@vitejs/plugin-vue'
import svgLoader from 'vite-svg-loader'
import { defineConfig } from 'vitest/config'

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

  test: {
    environment: 'jsdom',
  },
})
