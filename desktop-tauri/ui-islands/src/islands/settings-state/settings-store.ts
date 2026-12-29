import * as React from 'react'
import { CATEGORIES, SETTINGS_CAT_KEY, errorMessage, shared, toast } from '../settings-model'
import { t } from '../../i18n'
import { INITIAL, readPanelLogin, type AppState, type BusyScope, type SettingsSnapshot } from './settings-types'

/* ─── 快照 store ───────────────────────────── */

let snapshot: SettingsSnapshot = { ...INITIAL, panelLogin: readPanelLogin() }

const subscribers = new Set<() => void>()

export function subscribe(listener: () => void): () => void {
  subscribers.add(listener)
  return () => { subscribers.delete(listener) }
}

export function getSnapshot(): SettingsSnapshot {
  return snapshot
}

/** 视图层订阅入口（useSyncExternalStore 靠引用比较判变化，publish 必须换新对象） */
export function useSettings(): SettingsSnapshot {
  return React.useSyncExternalStore(subscribe, getSnapshot)
}

export function publish(patch: Partial<SettingsSnapshot>): void {
  snapshot = { ...snapshot, ...patch }
  for (const listener of subscribers) listener()
}

/**
 * 只改 `app` 子树的发布入口（**写 app 的地方一律走这里**）。
 *
 * 不能散着写 `publish({ app: { ...snapshot.app, ... } })`：对象字面量的展开发生在
 * **表达式求值那一刻**。调用点只要跨了 await，旧子树就先被展开进字面量、等 await
 * 回来才发布 —— 这段时间里并行的其它来源（`loadSettings` 写 status/lanAccess、
 * 旁路读数写 lanIp/port）已经写好的值会被整块盖回旧值。
 *
 * 真实事故（局域网访问上线后）：`loadLanExtras` 把 `...snapshot.app` 与
 * `await api.localIp()` 写在同一行的字面量里，本机网络快、「旁路读数」后落地时，
 * 设置页永远停在「检测中…」、局域网开关显示未开启 —— 设置其实早就写进库了
 * （后端也确实监听了 0.0.0.0），只是被旧子树盖掉。走本函数则展开发生在
 * **发布那一刻**，谁先谁后都不会丢字段。
 */
export function publishApp(patch: Partial<AppState>): void {
  publish({ app: { ...snapshot.app, ...patch } })
}

/**
 * 强制重绘一次（内容不变）。
 *
 * 用途只有一个：受控开关在「忙碌中被拨动」时要把界面拉回快照的值 —— 旧实现是显式把
 * DOM 的 checked 翻回去，React 这边只要让订阅者重跑一次渲染即可。
 */
export function repaint(): void {
  publish({})
}

/**
 * 「一次只干一件事」的互斥锁（旧实现的 panelBusy）。
 *
 * 刻意放模块级而不是快照里：流程里要**同步**读到它（同一刻的第二下、disabled 触发的
 * blur 补发 change 都靠它早退）。快照里的 busy 只服务界面禁用，两者不混。
 */
let busyScope: BusyScope = null

export function getBusyScope(): BusyScope { return busyScope }

export function beginBusy(scope: Exclude<BusyScope, null>): void {
  busyScope = scope
  publish({ busy: scope })
}

export function endBusy(): void {
  busyScope = null
  publish({ busy: null })
}

/* ─── 界面偏好：当前分类 / 计量单位 ─────────── */

/**
 * 切换分类。分类表由本页渲染（不再由 HTML 声明），所以校验改成查表；传进来的值可能来自
 * localStorage、也可能来自被改过的调用方，不存在就回落到第一个，保证任何时候都有一类展开。
 * 滚回顶部交给视图层（快照里的 scrollReset）。
 *
 * 刻意**不写** localStorage：update-panel 的「去更新」深链会调它切到「更新」，
 * 那不该改用户手点的默认分类（写偏好的是 selectCategory）。
 */
export function showCategory(
  category?: string | null,
  options?: { resetScroll?: boolean },
): void {
  if (category === 'retry') {
    const app = (window as unknown as { wbApp?: { showPage(page: string): void } }).wbApp
    app?.showPage('routing')
    window.dispatchEvent(new Event('wb:routing-errors-open'))
    return
  }
  const normalized = category === 'timeout'
    ? 'gateway'
    : category === 'feedback'
      ? 'about'
      : category
  const target = CATEGORIES.some(item => item.id === normalized)
    ? String(normalized)
    : CATEGORIES[0].id
  const changed = target !== snapshot.category
  const shouldResetScroll = options?.resetScroll === true || changed
  if (!changed && !shouldResetScroll) return
  publish({
    category: target,
    scrollReset: shouldResetScroll ? snapshot.scrollReset + 1 : snapshot.scrollReset,
  })
}

/** 导航项点击：切换并记住偏好 */
export function selectCategory(category: string): void {
  showCategory(category, { resetScroll: true })
  try { localStorage.setItem(SETTINGS_CAT_KEY, category) } catch { /* 存储不可用只影响下次启动 */ }
}

/** 按 localStorage 恢复上次所在的分类（非法值由 showCategory 兜底） */
export function restoreCategory(): void {
  let saved: string | null = null
  try { saved = localStorage.getItem(SETTINGS_CAT_KEY) } catch { saved = null }
  showCategory(saved === 'retry' ? 'general' : saved, { resetScroll: false })
}

/**
 * 计量单位是纯前端偏好（值与该存哪、默认是什么由 units.js 说了算），
 * 这里只把开关画成当前状态、并在拨动时写回去。拨一下立即生效：报表页订阅了
 * `wb-units-changed`，收到后用手里那份数据原地重绘。
 */
export function renderUnits(): void {
  publish({ unitsChinese: shared().wbUnits?.isChinese?.() !== false })
}

export function applyUnits(on: boolean): void {
  shared().wbUnits?.setChinese?.(on)
  renderUnits()
  toast(on ? t('✅ 已改用本地量级词（万 / 亿式）') : t('✅ 已改用 k / M / B 缩写'))
}


/* ─── 面板登录（仅网页端） ─────────────────── */

/**
 * 「退出登录」撤销本设备的整条会话链（30 天自动续期一并失效），其他已登录设备不受影响；
 * 成功后整页跳回登录页。返回 false 表示失败（按钮要解禁）。
 */
export async function panelLogout(): Promise<boolean> {
  try {
    await shared().workbuddyDesktop?.panelLogout()
    // 桌面壳里壳自己也存着一份令牌（panel_session），必须一并清掉 ——
    // 只撤销服务端会话而不清本地，下次启动壳仍会拿着死令牌去试，
    // 表现为「每次开机都要多绕一次登录页」。
    await shared().workbuddyDesktop?.panelSessionClear?.()
    // 桌面窗口的页面来自 tauri://，站内路径 `/login` 不存在（那是 headless
    // 静态托管的路径）。两种形态各回各的登录页。
    const desktop = shared().workbuddyDesktop?.platform !== 'web'
    window.location.href = desktop ? 'login.html' : '/login'
    return true
  } catch (error) {
    toast(t('退出失败：{message}', { message: errorMessage(error) }), 'err')
    return false
  }
}


let loadHandler: (() => Promise<void>) | null = null

export function registerLoadHandler(handler: () => Promise<void>): void {
  loadHandler = handler
}

export async function reloadAllSettings(): Promise<void> {
  if (loadHandler) await loadHandler()
}
