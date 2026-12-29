import { defineConfig, type Plugin } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'
import { rmSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const CHUNKS_OUT_DIR = fileURLToPath(new URL('../ui/islands/chunks', import.meta.url))
const ENTRY_ID = fileURLToPath(new URL('./src/index.tsx', import.meta.url)).replace(/\\/g, '/')

function isVendorChartsModule(normalized: string): boolean {
  return normalized.includes('/node_modules/') && (
    normalized.includes('/recharts/')
    || normalized.includes('/d3-')
    || normalized.includes('/victory-vendor/')
  )
}

function isVendorReactModule(normalized: string): boolean {
  return normalized.includes('/node_modules/') && (
    normalized.includes('/react/')
    || normalized.includes('/react-dom/')
    || normalized.includes('/scheduler/')
    || normalized.includes('/@base-ui/')
    || normalized.includes('/@floating-ui/')
  )
}

type ModuleInfoGetter = (id: string) => { isEntry: boolean; importers: readonly string[] } | null

function reachesAncestor(
  id: string,
  getModuleInfo: ModuleInfoGetter,
  predicate: (moduleId: string, info: { isEntry: boolean; importers: readonly string[] }) => boolean,
): boolean {
  const visited = new Set<string>()
  const queue: string[] = [id]
  while (queue.length > 0) {
    const current = queue.pop()!
    if (visited.has(current)) continue
    visited.add(current)
    const info = getModuleInfo(current)
    if (!info) continue
    for (const importer of info.importers) {
      const importerInfo = getModuleInfo(importer)
      if (!importerInfo) continue
      if (predicate(importer, importerInfo)) return true
      if (!visited.has(importer)) queue.push(importer)
    }
  }
  return false
}

/**
 * 每次主包构建前只清理 `ui/islands/chunks/` 里的旧哈希分片，
 * 绝不动 `ui/islands/` 根目录下的 `login.js`、`float-island.js` 与 `float-island.css`。
 */
function cleanChunksDir(): Plugin {
  return {
    name: 'clean-island-chunks',
    buildStart() {
      rmSync(CHUNKS_OUT_DIR, { recursive: true, force: true })
    },
  }
}

/**
 * 构建期硬断言：锁定 `ui.js` 保持极薄入口、零导出、零被反向引用。
 * 防止未来新增共享依赖时重新把模块打回无哈希的 `ui.js`，导致网页端跨版本缓存错配
 * 或因 `ui.js?v=...` 与 `../ui.js` URL 不同触发双份执行。
 */
function assertThinUiEntry(): Plugin {
  return {
    name: 'assert-thin-ui-entry',
    generateBundle(_options, bundle) {
      let foundEntry = false
      const backRefs: string[] = []
      for (const output of Object.values(bundle)) {
        if (output.type !== 'chunk') continue
        if (output.fileName === 'ui.js') {
          foundEntry = true
          if (output.exports.length > 0) {
            this.error(
              `[assert-thin-ui-entry] 入口 ui.js 必须保持 0 导出，但检测到 ${output.exports.length} 个导出：`
              + output.exports.slice(0, 8).join(', '),
            )
          }
          continue
        }
        const refsEntry = [...output.imports, ...output.dynamicImports].some(
          ref => ref === 'ui.js' || ref.endsWith('/ui.js'),
        )
        if (refsEntry) backRefs.push(output.fileName)
      }
      if (!foundEntry) {
        this.error('[assert-thin-ui-entry] 未找到入口产物 ui.js')
      }
      if (backRefs.length > 0) {
        this.error(
          `[assert-thin-ui-entry] 检测到 ${backRefs.length} 个分片反向引用了 ui.js：`
          + backRefs.slice(0, 8).join(', '),
        )
      }
    },
  }
}

/**
 * 主面板 React 岛构建配置（ESM 按页面按需拆包）。
 *
 * 产物直接落到 `ui/islands/`：
 * - 入口：`ui.js`（极薄 ESM 壳、零导出，仅 `import './chunks/ui-core-[hash].js'`）
 * - 底座：`chunks/ui-core-[hash].js`（所有入口静态可达的共享模块，带内容哈希）
 * - 样式：`ui.css`（保持单文件，`index.html` 与 `login.html` 共同引用）
 * - 按需分片：`chunks/[name]-[hash].js`（按页面路由与大型弹窗动态 `import()` 按需加载）
 *
 * 为什么关闭 `modulePreload`：
 * 面板 HTML 不由 Vite 生成，而是由 Tauri 静态目录 / Rust `static_files.rs` 托管；
 * 关闭 `modulePreload` 后，Rollup 直接输出标准相对路径 `import('./chunks/...')`，
 * 浏览器按 `islands/ui.js` 所在目录相对解析，在 `tauri://localhost`、`http://tauri.localhost`、
 * `http://127.0.0.1:3065/` 与反向代理子路径下均零路径偏差。
 *
 * 时序保障：
 * `index.html` 中 `<script type="module" src="islands/ui.js">` 与后续 `app.js` 等经典脚本
 * 统一使用延迟队列（module + defer），严格按文档顺序在 HTML 解析后、`DOMContentLoaded` 前
 * 依次执行：`ui.js` 先同步挂起桌面外壳与 `wbShell`/`wbSegmented`/`wbInput`，随后 `app.js`
 * 等经典脚本再执行，绝不抢跑。
 *
 * 登录页与悬浮灵动岛仍由 `vite.login.config.ts` / `vite.float-island.config.ts` 独立产出，
 * 共用 `ui/islands/` 目录，因此保持 `emptyOutDir: false`。
 */
export default defineConfig({
  base: './',
  plugins: [cleanChunksDir(), assertThinUiEntry(), react(), tailwindcss()],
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
    modulePreload: false,
    rollupOptions: {
      input: {
        ui: fileURLToPath(new URL('./src/index.tsx', import.meta.url)),
      },
      output: {
        format: 'es',
        entryFileNames: 'ui.js',
        chunkFileNames: 'chunks/[name]-[hash].js',
        assetFileNames: assetInfo => {
          const names = assetInfo.names ?? (assetInfo.name ? [assetInfo.name] : [])
          if (names.some(name => name.endsWith('.css'))) return 'ui.css'
          return 'assets/[name]-[hash][extname]'
        },
        manualChunks(id, { getModuleInfo }) {
          const normalized = id.replace(/\\/g, '/')
          const info = getModuleInfo(id)
          if (info?.isEntry || normalized === ENTRY_ID) return undefined
          if (/\.css(?:\?|$)/.test(normalized)) return undefined
          if (isVendorChartsModule(normalized)) return 'vendor-charts'
          if (isVendorReactModule(normalized)) return 'vendor-react'
          if (
            (normalized.includes('/node_modules/') || id.startsWith('\0'))
            && reachesAncestor(id, getModuleInfo, importer => isVendorReactModule(importer.replace(/\\/g, '/')))
          ) {
            return 'vendor-react'
          }
          if (
            reachesAncestor(
              id,
              getModuleInfo,
              (importer, importerInfo) => importerInfo.isEntry || importer.replace(/\\/g, '/') === ENTRY_ID,
            )
          ) {
            return 'ui-core'
          }
          return undefined
        },
      },
    },
    minify: 'esbuild',
    sourcemap: false,
    target: 'es2020',
  },
})