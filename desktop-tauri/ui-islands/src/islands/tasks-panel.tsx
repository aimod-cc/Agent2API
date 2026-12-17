import * as React from 'react'
import { createRoot } from 'react-dom/client'
import { mountOnPage } from '../island-lazy'
import { IslandErrorBoundary } from '../island-error-boundary'
import { t } from '../i18n'
import { MaintenancePanel } from '../../../ui-shared/maintenance-panel'
import type { MaintenanceApi, MaintenanceDetail, MaintenanceOverview, MaintenanceQuery, MaintenanceTask, MaintenanceTaskId, MaintenanceTaskPatch, WarmupConfig, WarmupConfigPayload } from '../../../ui-shared/maintenance-types'

type Host = {
  workbuddyDesktop?: {
    getMaintenance(query: MaintenanceQuery): Promise<MaintenanceOverview>
    getMaintenanceRecord(id: string): Promise<MaintenanceDetail>
    runMaintenance(id: MaintenanceTaskId): Promise<MaintenanceDetail>
    retryMaintenance(id: string, itemId?: string): Promise<MaintenanceDetail>
    saveScheduledTask(id: string, patch: MaintenanceTaskPatch): Promise<MaintenanceTask>
    getWarmupConfig?(): Promise<WarmupConfigPayload>
    saveWarmupConfig?(config: WarmupConfig): Promise<{ config: WarmupConfig; task?: MaintenanceTask }>
  }
  wbApp?: {
    readonly currentPage?: string
    refresh?(): Promise<unknown>
    showPage?(page: string): void
    toast?(message: string, kind?: 'ok' | 'err' | 'warn'): void
  }
  wbAccountPanel?: { open(id: string): void }
}
const host = () => window as unknown as Host
function bridge() {
  const bridge = host().workbuddyDesktop
  if (!bridge?.getMaintenance) throw new Error(t('维护接口不可用，请更新网关并重新打开页面'))
  return bridge
}
const api: MaintenanceApi = {
  overview: query => bridge().getMaintenance(query),
  detail: id => bridge().getMaintenanceRecord(id),
  run: id => bridge().runMaintenance(id),
  retry: (id, itemId) => bridge().retryMaintenance(id, itemId),
  save: (id, patch) => bridge().saveScheduledTask(id, patch),
  getWarmupConfig: () => {
    const b = bridge()
    if (!b.getWarmupConfig) throw new Error(t('预热配置接口不可用，请更新网关并重新打开页面'))
    return b.getWarmupConfig()
  },
  saveWarmupConfig: config => {
    const b = bridge()
    if (!b.saveWarmupConfig) throw new Error(t('预热配置接口不可用，请更新网关并重新打开页面'))
    return b.saveWarmupConfig(config)
  },
}

function AutoMaintenancePage() {
  const [active, setActive] = React.useState(() => host().wbApp?.currentPage === 'tasks')
  const [revision, refresh] = React.useReducer(value => value + 1, 0)
  React.useEffect(() => {
    const onPage = (event: Event) => setActive((event as CustomEvent<string>).detail === 'tasks')
    const onRefresh = () => { setActive(host().wbApp?.currentPage === 'tasks'); refresh() }
    window.addEventListener('wb:page', onPage)
    window.addEventListener('wb:maintenance-refresh', onRefresh)
    return () => { window.removeEventListener('wb:page', onPage); window.removeEventListener('wb:maintenance-refresh', onRefresh) }
  }, [])
  return <MaintenancePanel api={api} active={active} revision={revision}
    notify={(message, kind) => host().wbApp?.toast?.(message, kind)}
    onChanged={() => host().wbApp?.refresh?.()}
    onAccount={id => { host().wbApp?.showPage?.('accounts'); host().wbAccountPanel?.open(id) }} />
}

// 保留旧页面标识，已有的侧栏布局和上次打开页面无需迁移。
const selector = '.page[data-page="tasks"]'
let mounted = false
mountOnPage('tasks', selector, () => {
  if (mounted) return
  const section = document.querySelector<HTMLElement>(selector)
  if (!section) return
  mounted = true
  section.replaceChildren()
  createRoot(section).render(
    <IslandErrorBoundary mode='page' scope='AutoMaintenancePage'>
      <AutoMaintenancePage />
    </IslandErrorBoundary>,
  )
})

declare global {
  interface Window { wbTasksPanel?: { load(): Promise<void> } }
}
window.wbTasksPanel = { async load() { window.dispatchEvent(new Event('wb:maintenance-refresh')) } }
