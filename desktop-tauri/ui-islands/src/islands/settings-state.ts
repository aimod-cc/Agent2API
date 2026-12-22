/**
 * Agent2API · 设置页的状态与流程层聚合入口。
 *
 * 具体职责按领域拆至 ./settings-state/* 子模块，本文件汇总并行 load() 并对外
 * 保持 100% 兼容导出，所有既有调用方无需改动导入路径。
 */

import { loadPricingSettings } from './model-pricing'
import { shared } from './settings-model'
import { loadAccount, loadLanExtras, loadSettings } from './settings-state/settings-app-lan'
import { beginSettingsBootstrap } from './settings-state/settings-bootstrap'
import { loadRetention, loadStorage, reconnectDbRestore } from './settings-state/settings-data-backup'
import {
  loadCors,
  loadDebug,
  loadDeveloperRoleCompat,
  loadModelsDev,
  loadPrivacy,
  loadQuotaApi,
  loadReasoningCollapse,
  loadSanitize,
} from './settings-state/settings-gateway-features'
import {
  loadImageCompress,
  loadQueue,
  loadStreamKeepalive,
  loadTimeouts,
} from './settings-state/settings-gateway-numeric'
import { getSnapshot, publish, registerLoadHandler, renderUnits, restoreCategory, showCategory } from './settings-state/settings-store'
import { readPanelLogin } from './settings-state/settings-types'

export * from './settings-state/settings-types'
export {
  applyUnits,
  getSnapshot,
  panelLogout,
  renderUnits,
  restoreCategory,
  selectCategory,
  showCategory,
  subscribe,
  useSettings,
} from './settings-state/settings-store'
export * from './settings-state/settings-app-lan'
export * from './settings-state/settings-data-backup'
export * from './settings-state/settings-gateway-numeric'
export * from './settings-state/settings-gateway-features'
export * from './settings-state/settings-prompt-state'

/* ─── 加载入口 ─────────────────────────────── */

let inflightLoad: Promise<void> | null = null

/**
 * 设置页数据入口（app.js 切入该页时调用，upgrade-panel 迁移完成后也调）。
 * 优先走单次聚合 bootstrap 请求，再分发到各子状态，避免入页时并发 25+ 条小请求；
 * 若遇到旧版服务端不支持 bootstrap，则自动回退逐项加载。
 */
export async function load({ checkUpdate = false }: { checkUpdate?: boolean } = {}): Promise<void> {
  if (checkUpdate) showCategory('about')
  else restoreCategory()
  if (inflightLoad) {
    if (checkUpdate) await shared().wbUpdatePanel?.check?.()
    return inflightLoad
  }
  const task = (async () => {
    renderUnits()
    publish({ panelLogin: readPanelLogin() })
    window.dispatchEvent(new Event('wb:settings-load'))
    await beginSettingsBootstrap()
    await Promise.all([
      loadSettings(),
      loadLanExtras(),
      loadRetention(),
      loadTimeouts(),
      loadStreamKeepalive(),
      loadQueue(),
      loadImageCompress(),
      loadDebug(),
      loadSanitize(),
      loadPrivacy(),
      loadDeveloperRoleCompat(),
      loadReasoningCollapse(),
      loadCors(),
      loadQuotaApi(),
      loadStorage(),
      loadAccount(),
      loadModelsDev(),
      loadPricingSettings().catch(() => null),
      reconnectDbRestore(),
      // 托盘只检查版本，不能恢复下载任务后顺带启动已完成的安装包。
      checkUpdate ? shared().wbUpdatePanel?.check?.() : shared().wbUpdatePanel?.load?.(),
      window.wbServerConnection && (checkUpdate ? shared().wbClientUpdatePanel?.check?.() : shared().wbClientUpdatePanel?.load?.()),
      getSnapshot().category === 'system' ? shared().wbSystemInfoPane?.load?.() : undefined,
    ])
  })().finally(() => {
    if (inflightLoad === task) inflightLoad = null
  })
  inflightLoad = task
  return task
}


registerLoadHandler(() => load())
