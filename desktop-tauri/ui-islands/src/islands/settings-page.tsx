import * as React from 'react'
import { flushSync } from 'react-dom'
import { createRoot } from 'react-dom/client'
import { Button, NavItem, NavList, cn } from '@ui'
import { mountOnPage } from '../island-lazy'
import { IslandErrorBoundary } from '../island-error-boundary'
import { t } from '../i18n'
import { setAboutTab } from './about-tab-state'
import { hasServerSettings } from './desktop-connection'
import { DesktopServers } from './desktop-servers'
import { openPluginDetailsForProvider } from './plugins-navigation'
import { api as pluginsApi } from './plugins-shared'
import { CATEGORIES, shared } from './settings-model'
import { DatabaseBackupDialogs } from './settings-database-backup'
import { DbRestoreDialog } from './settings-db-restore'
import { NetworkAccessDialog } from './settings-network-access'
import { NotificationSettingsPanel } from './settings-notifications'
import { searchSettings, type SettingsSearchEntry } from './settings-search-index'
import { SettingsSearchInput, SettingsSearchResults, scrollAndHighlightSetting } from './settings-search'
import {
  load,
  renderDebug,
  renderPrompt,
  renderRetention,
  renderRetry,
  renderSanitize,
  renderSettings,
  renderStorage,
  restoreCategory,
  selectCategory,
  showCategory,
  useSettings,
} from './settings-state'
import { PasswordDialog, RetentionConfirmDialog, UsernameDialog } from './settings/settings-dialogs'
import { GatewayPane } from './settings/settings-gateway-pane'
import { DisplayPane, GeneralPane } from './settings/settings-general-display-panes'
import { iconHtml } from './settings/settings-primitives'
import { AccountPane, DataPane, SecurityPane } from './settings/settings-security-account-data-panes'

let cachedAdminPanels: Set<string> | null = null
let cachedAdminPanelsRev = ''
let cachedAdminPanelsAt = 0

function useAdminPanels(category: string): Set<string> {
  const [panels, setPanels] = React.useState<Set<string>>(() => cachedAdminPanels ?? new Set())
  React.useEffect(() => {
    const needRefresh = cachedAdminPanels === null
      || category === 'gateway'
      || Date.now() - cachedAdminPanelsAt >= 60_000
    if (!needRefresh) return
    let cancelled = false
    void (async () => {
      try {
        const path = cachedAdminPanelsRev
          ? `/api/plugins?scope=admin&rev=${encodeURIComponent(cachedAdminPanelsRev)}`
          : '/api/plugins?scope=admin'
        const data = await pluginsApi<{
          unchanged?: boolean
          revision?: string
          adminPanels?: string[]
        }>('GET', path)
        if (typeof data?.revision === 'string' && data.revision) {
          cachedAdminPanelsRev = data.revision
        }
        cachedAdminPanelsAt = Date.now()
        if (data?.unchanged && cachedAdminPanels) {
          if (!cancelled) setPanels(cachedAdminPanels)
          return
        }
        if (Array.isArray(data?.adminPanels)) {
          const next = new Set(data.adminPanels)
          cachedAdminPanels = next
          if (!cancelled) setPanels(next)
        }
      } catch {
        // 读不到按「没有面板」处理：隐藏比画一个空面板好
      }
    })()
    return () => { cancelled = true }
  }, [category])
  return panels
}

function ensureNavItemVisible(
  rail: HTMLElement | null,
  categoryId: string,
  behavior: ScrollBehavior,
): void {
  const nav = rail?.querySelector<HTMLElement>('.settings-nav')
  if (!nav || (nav.offsetWidth === 0 && nav.offsetHeight === 0)) return
  const item = Array.from(nav.querySelectorAll<HTMLElement>('.settings-nav-item'))
    .find(el => el.dataset.cat === categoryId)
  if (!item) return

  const navRect = nav.getBoundingClientRect()
  const itemRect = item.getBoundingClientRect()
  if (!navRect.width || !navRect.height || !itemRect.width || !itemRect.height) return

  const canScrollY = nav.scrollHeight > nav.clientHeight + 1
  const canScrollX = nav.scrollWidth > nav.clientWidth + 1
  const outOfViewY = canScrollY && (itemRect.top < navRect.top + 2 || itemRect.bottom > navRect.bottom - 2)
  const outOfViewX = canScrollX && (itemRect.left < navRect.left + 2 || itemRect.right > navRect.right - 2)
  if (!outOfViewY && !outOfViewX) return

  const nextTop = outOfViewY
    ? Math.max(
        0,
        Math.min(
          nav.scrollHeight - nav.clientHeight,
          nav.scrollTop + (itemRect.top - navRect.top) - (nav.clientHeight - itemRect.height) / 2,
        ),
      )
    : nav.scrollTop
  const nextLeft = outOfViewX
    ? Math.max(
        0,
        Math.min(
          nav.scrollWidth - nav.clientWidth,
          nav.scrollLeft + (itemRect.left - navRect.left) - (nav.clientWidth - itemRect.width) / 2,
        ),
      )
    : nav.scrollLeft

  if (typeof nav.scrollTo === 'function') {
    nav.scrollTo({ top: nextTop, left: nextLeft, behavior })
  } else {
    nav.scrollTop = nextTop
    nav.scrollLeft = nextLeft
  }
}

function SettingsPage() {
  const snap = useSettings()
  const adminPanels = useAdminPanels(snap.category)
  const railRef = React.useRef<HTMLDivElement | null>(null)
  const panesRef = React.useRef<HTMLDivElement | null>(null)
  const navDidMountRef = React.useRef(false)
  const [mobileDetail, setMobileDetail] = React.useState(false)
  const [searchQuery, setSearchQuery] = React.useState('')
  const [searchActiveIndex, setSearchActiveIndex] = React.useState(0)
  const [pendingTarget, setPendingTarget] = React.useState<{ entry: SettingsSearchEntry; seq: number } | null>(null)
  const [mountedCategories, setMountedCategories] = React.useState<ReadonlySet<string>>(() => new Set([snap.category]))
  const searching = searchQuery.trim().length > 0

  React.useEffect(() => {
    setMountedCategories(prev => (prev.has(snap.category) ? prev : new Set([...prev, snap.category])))
  }, [snap.category])

  const searchGroups = React.useMemo(
    () => (searching ? searchSettings(searchQuery, { snap, adminPanels }, panesRef.current) : []),
    [searching, searchQuery, snap, adminPanels],
  )
  const flatSearchItems = React.useMemo(
    () => searchGroups.flatMap(group => group.items.map(item => item.entry)),
    [searchGroups],
  )

  React.useEffect(() => {
    if (searching) return
    const behavior: ScrollBehavior = navDidMountRef.current ? 'smooth' : 'auto'
    navDidMountRef.current = true
    const raf = requestAnimationFrame(() => {
      ensureNavItemVisible(railRef.current, snap.category, behavior)
    })
    return () => cancelAnimationFrame(raf)
  }, [snap.category, searching])

  React.useEffect(() => {
    if (snap.category === 'system') void shared().wbSystemInfoPane?.load?.()
  }, [snap.category])

  React.useEffect(() => {
    setSearchActiveIndex(0)
  }, [searchQuery])

  React.useEffect(() => {
    if (searching && panesRef.current) panesRef.current.scrollTop = 0
  }, [searching, searchQuery])

  React.useEffect(() => {
    if (pendingTarget) return
    const panes = panesRef.current
    if (panes) panes.scrollTop = 0
  }, [snap.scrollReset, pendingTarget])

  // 搜索选中后切到对应分类并滚动高亮目标卡片
  React.useEffect(() => {
    if (!pendingTarget || searching || snap.category !== pendingTarget.entry.category) return
    let cancelled = false
    let attempts = 0
    let timer: number | null = null
    const tryLocate = () => {
      if (cancelled) return
      attempts += 1
      const allowFallback = attempts >= 8
      if (scrollAndHighlightSetting(panesRef.current, pendingTarget.entry, allowFallback)) {
        setPendingTarget(null)
        return
      }
      if (allowFallback) {
        setPendingTarget(null)
        return
      }
      timer = window.setTimeout(tryLocate, 80)
    }
    const raf = requestAnimationFrame(() => requestAnimationFrame(tryLocate))
    return () => {
      cancelled = true
      cancelAnimationFrame(raf)
      if (timer !== null) window.clearTimeout(timer)
    }
  }, [pendingTarget, searching, snap.category])

  function handleSelectSearch(entry: SettingsSearchEntry): void {
    setSearchQuery('')
    if (entry.pluginProvider !== undefined) {
      setPendingTarget(null)
      openPluginDetailsForProvider(entry.pluginProvider)
      return
    }
    if (entry.aboutTab) setAboutTab(entry.aboutTab)
    setPendingTarget(prev => ({ entry, seq: (prev?.seq ?? 0) + 1 }))
    selectCategory(entry.category)
    setMobileDetail(true)
  }

  const paneClass = (cat: string): string => (!searching && snap.category === cat ? 'settings-pane active' : 'settings-pane')
  const activeCategory = CATEGORIES.find(item => item.id === snap.category) || CATEGORIES[0]

  return (
    <div className={cn('settings-layout', mobileDetail && 'is-detail', searching && 'is-searching')}>
      <div className='settings-rail' ref={railRef}>
        <SettingsSearchInput
          value={searchQuery}
          onChange={next => {
            setSearchQuery(next)
            if (next.trim()) setMobileDetail(false)
          }}
          onMove={delta => {
            if (!flatSearchItems.length) return
            setSearchActiveIndex(prev => (prev + delta + flatSearchItems.length) % flatSearchItems.length)
          }}
          onSubmit={() => {
            const picked = flatSearchItems[searchActiveIndex] ?? flatSearchItems[0]
            if (picked) handleSelectSearch(picked)
          }}
          onClear={() => setSearchQuery('')}
        />
        <NavList render={<nav />} className='settings-nav' id='settings-nav'>
          {CATEGORIES.map(item => (
            <NavItem
              key={item.id}
              active={!searching && snap.category === item.id}
              className={!searching && snap.category === item.id ? 'settings-nav-item active' : 'settings-nav-item'}
              data-cat={item.id}
              icon={<span className='ico' dangerouslySetInnerHTML={{ __html: iconHtml(item.icon, 17) }} />}
              onClick={() => {
                setSearchQuery('')
                setPendingTarget(null)
                selectCategory(item.id)
                setMobileDetail(true)
                requestAnimationFrame(() => ensureNavItemVisible(railRef.current, item.id, 'smooth'))
              }}
            >
              {item.label}
            </NavItem>
          ))}
        </NavList>
      </div>

      <div className='settings-back-bar'>
        <Button size='default' variant='ghost' type='button' className='settings-back-btn' onClick={() => setMobileDetail(false)}>
          <span className='ico' dangerouslySetInnerHTML={{ __html: iconHtml('caretRight', 17) }} />
          {t('返回')}
        </Button>
        <span className='settings-back-title'>{activeCategory.label}</span>
      </div>

      <div className='settings-panes' ref={panesRef}>
        {hasServerSettings() && snap.category === 'server' && (
          <div className={searching ? 'settings-pane' : 'settings-pane active'} data-cat='server'>
            <DesktopServers />
          </div>
        )}
        <div className={paneClass('general')} data-cat='general'>
          {mountedCategories.has('general') ? <GeneralPane snap={snap} /> : null}
        </div>
        <div className={paneClass('display')} data-cat='display'>
          {mountedCategories.has('display') ? <DisplayPane snap={snap} /> : null}
        </div>
        <div className={paneClass('gateway')} data-cat='gateway'>
          {mountedCategories.has('gateway') ? <GatewayPane snap={snap} /> : null}
        </div>
        <div className={paneClass('security')} data-cat='security'>
          {mountedCategories.has('security') ? <SecurityPane snap={snap} /> : null}
        </div>
        <div className={paneClass('account')} data-cat='account'>
          {mountedCategories.has('account') ? <AccountPane snap={snap} /> : null}
        </div>
        <div className={paneClass('notifications')} data-cat='notifications'>
          {mountedCategories.has('notifications') ? <NotificationSettingsPanel /> : null}
        </div>
        <div className={paneClass('data')} data-cat='data'>
          {mountedCategories.has('data') ? <DataPane snap={snap} /> : null}
        </div>
        {/* 独立岛挂载点（system-info-pane.tsx 与 update-panel.tsx）：保持空宿主元素不变 */}
        <div className={paneClass('system')} data-cat='system' />
        <div className={paneClass('about')} data-cat='about' />
        {searching ? (
          <SettingsSearchResults
            query={searchQuery}
            groups={searchGroups}
            activeIndex={searchActiveIndex}
            onHoverIndex={setSearchActiveIndex}
            onSelect={handleSelectSearch}
          />
        ) : null}
      </div>

      <RetentionConfirmDialog confirm={snap.retentionConfirm} />
      <DatabaseBackupDialogs />
      <DbRestoreDialog />
      <PasswordDialog password={snap.account.password} />
      <UsernameDialog currentUsername={snap.account.username} dialog={snap.account.usernameDialog} />
      <NetworkAccessDialog confirm={snap.lanConfirm} register={snap.lanRegister} />
    </div>
  )
}

/* ─── 挂载：接管 index.html 里既有的设置页 section ─── */

const PAGE_SELECTOR = '.page[data-page="settings"]'

let pageRoot: ReturnType<typeof createRoot> | null = null

function mount(): void {
  if (pageRoot) return
  const section = document.querySelector<HTMLElement>(PAGE_SELECTOR)
  if (!section) return
  section.replaceChildren()
  pageRoot = createRoot(section)
  flushSync(() => {
    pageRoot?.render(
      <IslandErrorBoundary mode='page' scope='SettingsPage'>
        <SettingsPage />
      </IslandErrorBoundary>,
    )
  })
}

restoreCategory()
mountOnPage('settings', PAGE_SELECTOR, mount)

/* ─── 注册：对外契约 ─────────────────────────── */

declare global {
  interface Window {
    wbSettingsPanel?: {
      load: typeof load
      render(data?: unknown): void
      renderRetention(data?: unknown): void
      renderRetry(data?: unknown): void
      renderDebug(data?: unknown): void
      renderSanitize(data?: unknown): void
      renderPrompt(data?: unknown): void
      renderStorage(data?: unknown): void
      showCategory(category?: string | null): void
    }
  }
}

window.wbSettingsPanel = {
  load,
  render: renderSettings,
  renderRetention,
  renderRetry,
  renderDebug,
  renderSanitize,
  renderPrompt,
  renderStorage,
  showCategory,
}

if (shared().wbApp?.currentPage === 'settings') void load()
