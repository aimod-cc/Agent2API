// 保持入口极薄、零导出：所有共享底座模块通过 vite.config.ts 归入带内容哈希的
// `chunks/ui-core-[hash].js`，避免业务分片反向 import 无 `?v=` 的 `../ui.js`。
import './bootstrap'
