import { mountInput, observeInputs } from './input'
import { mountSegmented } from './segmented'
import './uikit'
import './styles/islands.css'
// 外壳须先同步创建页面挂载点，业务岛才能接管各 section。
import { resolveInitialPage } from './desktop-shell'
import './desktop-tooltip'
import './desktop-titlebar'
import './island-registry'
import './desktop-tray'
import './window-visibility'
import './auto-hide-scrollbar'
import './plugin-startup'
import './advertisements'

declare global {
  interface Window {
    wbSegmented?: { mount: typeof mountSegmented }
    wbInput?: { mount: typeof mountInput }
  }
}

window.wbSegmented = { mount: mountSegmented }
window.wbInput = { mount: mountInput }
observeInputs()

// 首屏页现在就先挂上：`app.js` 的第一次 `showPage` 要等 DOMContentLoaded，
// 而页面岛改成按需挂载后，首次绘制到那一刻之间内容区会是空的。这里与外壳
// 使用同一份初始页解析结果提前派发一次；若 `app.js` 已先于模块脚本执行，
// 再补一次 showPage 把状态与面板数据加载接回当前外壳。
const initialPage = resolveInitialPage()
window.dispatchEvent(new CustomEvent('wb:page', { detail: initialPage }))
const app = (window as { wbApp?: { showPage?: (page: string, options?: { persist?: boolean }) => void } }).wbApp
if (app?.showPage) {
  app.showPage(initialPage, { persist: false })
}
