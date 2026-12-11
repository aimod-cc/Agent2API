import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'
import { fileURLToPath } from 'node:url'

/**
 * 独立置顶「灵动岛」悬浮窗打包配置。
 * 产出 `ui/islands/float-island.js` 与 `ui/islands/float-island.css`，
 * 不拖累主面板包体，悬浮窗自身内存占用更低。
 */
export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: {
      '@ui': fileURLToPath(new URL('../ui-kit/src', import.meta.url)),
    },
    dedupe: ['react', 'react-dom', '@base-ui/react'],
  },
  define: {
    'process.env.NODE_ENV': JSON.stringify('production'),
  },
  build: {
    outDir: '../ui/islands',
    emptyOutDir: false,
    cssCodeSplit: false,
    lib: {
      entry: 'src/float-island-entry.tsx',
      name: 'WbFloatIsland',
      formats: ['iife'],
      fileName: () => 'float-island.js',
    },
    rollupOptions: {
      output: {
        assetFileNames: 'float-island.[ext]',
      },
    },
    minify: 'esbuild',
    sourcemap: false,
    target: 'es2020',
  },
})
