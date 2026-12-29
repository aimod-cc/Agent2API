import * as React from 'react'
import { flushSync } from 'react-dom'
import { createRoot } from 'react-dom/client'
import { AppFrame, Badge, BadgeDot, Button, Empty, NavList, NavItem, PageHeader, Sheet, SheetClose, SheetContent, Sidebar, SidebarContent, SidebarFooter, SidebarGroupLabel, SidebarHeader, Toaster, Tooltip, TooltipContent, TooltipProvider, TooltipTrigger, cn, toastManager, useMediaQuery } from '@ui'
import { t } from './i18n'
import { useDesktopBranding } from './branding'
import { BrandLogo } from '../../ui-shared/brand-logo'
import { CheckinVerificationNotice } from './islands/checkin-verification-notice'
import { DeepLinkImportDialog } from './islands/deep-link-import-dialog'
import { TaskCaptchaNotice } from './islands/task-captcha-notice'
import { TopbarModelTestCapsule } from './islands/topbar-model-test-capsule'
import { ConnectionBanner } from './connection-banner'
import { IpBlockedOverlay, useIpBlockedActive } from './ip-blocked-overlay'
import { setConnectionRecoveredHandler } from './connection-status'
import { RemoteCompatBanner, RemoteCompatBlockDialog } from './remote-compat-notice'
import { OnboardingWizard } from './onboarding/onboarding-wizard'
import { OnboardingTour } from './onboarding/onboarding-tour'
import { useOnboarding } from './onboarding/onboarding-state'

type Menu = { key: string; label: string; icon: string }
type Group = { label: string; items: Menu[] }
type Status = { text: string; kind?: string; dot?: boolean; optional?: boolean }
type ShellApi = {
  sidebar(groups: Group[]): void
  page(page: string, label: string): void
  status(items: Status[], title?: string): void
  theme(mode: string): void
  closeNavigation(): void
  toast(message: string, kind?: string): void
}
type SidebarLayoutApi = {
  readLayout(): unknown
  renderGroups(layout: unknown): Group[]
  groupLabel(label: string): string
  isVisible?(layout: unknown, key: string): boolean
  firstVisibleKey?(layout: unknown): string | null
  menuOf?(key: string): { label?: string } | undefined
}
type HostWindow = {
  wbApp?: { showPage(page: string, options?: { persist?: boolean; checkUpdate?: boolean }): void; applyTheme(mode: string): void; renderTopbarStatus(): void; syncNavBadges(): void; readonly currentPage?: string }
  wbIcons?: { icon(name: string, size?: number): string }
  wbSidebarLayout?: SidebarLayoutApi
  wbShell?: ShellApi
}

const PAGE_STORAGE_KEY = 'workbuddy-desktop-page'
const DEFAULT_PAGE = 'overview'
const FALLBACK_PAGE_LABELS: Record<string, string> = {
  assistant: t('对话'),
  overview: t('报表'),
  accounts: t('账号'),
  checkin: t('签到中心'),
  routing: t('路由'),
  gateway: t('模型管理'),
  agent: t('Agent 配置'),
  tools: t('MCP & Skills'),
  proxies: t('网络代理'),
  keys: t('网关 Key'),
  docs: t('文档'),
  logs: t('日志'),
  scheduled: t('定时任务'),
  tasks: t('自动维护'),
  requests: t('请求日志'),
  plugins: t('插件'),
  settings: t('设置'),
}

const host = () => window as unknown as HostWindow

/**
 * 与 app.js::restoredPage 保持一致的初始页解析：避免首屏外壳硬编码落在「报表」
 * 而业务按 localStorage 去挂载另一个隐藏页面，导致首屏或刷新停在纯黑空容器。
 */
export function resolveInitialPage(): string {
  const live = host().wbApp?.currentPage
  if (live && live in FALLBACK_PAGE_LABELS) return live
  let saved = DEFAULT_PAGE
  try {
    saved = localStorage.getItem(PAGE_STORAGE_KEY) || DEFAULT_PAGE
  } catch {
    saved = DEFAULT_PAGE
  }
  const sidebar = host().wbSidebarLayout
  const layout = sidebar?.readLayout?.()
  let resolved = saved
  if (layout && sidebar?.isVisible && !sidebar.isVisible(layout, saved)) {
    resolved = sidebar.firstVisibleKey?.(layout) || DEFAULT_PAGE
  }
  return resolved in FALLBACK_PAGE_LABELS ? resolved : DEFAULT_PAGE
}

function initialLabelFor(key: string): string {
  const menuLabel = host().wbSidebarLayout?.menuOf?.(key)?.label
  return menuLabel || FALLBACK_PAGE_LABELS[key] || t('报表')
}

let groups: Group[] = []
let page = resolveInitialPage()
let label = initialLabelFor(page)
let status: Status[] = []
let title = ''
const listeners = new Set<() => void>()
let revision = 0
const publish = () => { revision += 1; for (const listener of listeners) listener() }

function Icon({ name, size = 17 }: { name: string; size?: number }) {
  return <span className='ico shrink-0' aria-hidden='true' dangerouslySetInnerHTML={{ __html: host().wbIcons?.icon(name, size) || host().wbIcons?.icon('plugins', size) || '' }} />
}

const SIDEBAR_COLLAPSED_KEY = 'workbuddy-sidebar-collapsed'

function readSidebarCollapsed(): boolean {
  try { return localStorage.getItem(SIDEBAR_COLLAPSED_KEY) === '1' } catch { return false }
}

function writeSidebarCollapsed(next: boolean) {
  try { localStorage.setItem(SIDEBAR_COLLAPSED_KEY, next ? '1' : '0') } catch { /* 忽略存储禁用 */ }
}

function SidebarToggleIcon({ collapsed }: { collapsed: boolean }) {
  return <svg width='16' height='16' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
    <rect x='3' y='4' width='18' height='16' rx='2.5' />
    <path d='M9 4v16' />
    {collapsed ? <path d='m13.5 9.5 2.5 2.5-2.5 2.5' /> : <path d='m15.5 9.5-2.5 2.5 2.5 2.5' />}
  </svg>
}

function Navigation({ collapsed }: { collapsed: boolean }) {
  React.useSyncExternalStore(listener => { listeners.add(listener); return () => listeners.delete(listener) }, () => revision)
  return <>
    {groups.length ? groups.map((group, index) => <React.Fragment key={`${group.label}-${index}`}>
      {collapsed
        ? (index > 0 ? <div className='nav-group-divider' aria-hidden='true' /> : null)
        : <SidebarGroupLabel className='nav-group-label'>{host().wbSidebarLayout?.groupLabel(group.label) || group.label}</SidebarGroupLabel>}
      {group.items.map(menu => {
        const badgeId = menu.key === 'requests' ? 'nav-count-requests'
          : menu.key === 'logs' ? 'nav-count-logs'
          : menu.key === 'plugins' ? 'nav-count-plugins'
          : menu.key === 'settings' ? 'nav-count-update' : ''
        const text = t(menu.label)
        const navNode = <NavItem key={menu.key} className={`nav-item ${page === menu.key ? 'active' : ''}`} active={page === menu.key}
          data-page={menu.key} data-icon={menu.icon} icon={<Icon name={menu.icon} />}
          trailing={badgeId ? <Badge id={badgeId} variant='destructive' shape='tag' className='count min-w-5 px-1.5 py-0 text-[10.5px]' style={{ display: 'none' }}>{menu.key === 'settings' ? t('新') : '0'}</Badge> : undefined}>
          <span className='label'>{text}</span>
        </NavItem>
        if (!collapsed) return navNode
        return <Tooltip key={menu.key}>
          <TooltipTrigger render={<div className='w-full'>{navNode}</div>} />
          <TooltipContent side='right' variant='plain' className='py-1.5'>{text}</TooltipContent>
        </Tooltip>
      })}
    </React.Fragment>) : <Empty className='nav-empty px-2 py-3 text-[11px]'>{t('侧边栏没有显示任何菜单。到「设置 → 显示 → 侧边栏菜单」里打开需要的项。')}</Empty>}
  </>
}

function TopbarStatus() {
  React.useSyncExternalStore(listener => { listeners.add(listener); return () => listeners.delete(listener) }, () => revision)
  const variants = { ok: 'success', warn: 'warning', bad: 'destructive', brand: 'brand' } as const
  return <>{status.map((item, index) => <Badge key={index} variant={variants[item.kind as keyof typeof variants] || 'outline'} className={item.optional ? 'badge optional' : 'badge'}>
    {item.dot && <BadgeDot />}{item.text}
  </Badge>)}</>
}

function Frame() {
  React.useSyncExternalStore(listener => { listeners.add(listener); return () => listeners.delete(listener) }, () => revision)
  const branding = useDesktopBranding()
  const onboarding = useOnboarding()
  const wizardOpen = onboarding.stage === 'wizard'
  const ipBlocked = useIpBlockedActive()
  const [open, setOpen] = React.useState(false)
  const [collapsed, setCollapsed] = React.useState(readSidebarCollapsed)
  const narrow = useMediaQuery('(max-width: 767px)')
  const isCollapsed = !narrow && collapsed
  const toggleCollapsed = React.useCallback(() => {
    setCollapsed(prev => {
      const next = !prev
      writeSidebarCollapsed(next)
      return next
    })
  }, [])
  React.useEffect(() => {
    if (!narrow) setOpen(false)
    window.dispatchEvent(new Event('wb:shell-layout'))
    host().wbApp?.syncNavBadges()
  }, [narrow])
  React.useEffect(() => {
    host().wbApp?.syncNavBadges()
  }, [isCollapsed])
  React.useEffect(() => {
    const close = () => setOpen(false)
    window.addEventListener('wb:navigation-close', close)
    return () => window.removeEventListener('wb:navigation-close', close)
  }, [])
  const brandInner = <>
    <div className='brand-logo'><BrandLogo branding={branding} size={32} /></div>
    <div className='brand-text min-w-0'><h1 className='truncate' title={branding.displayName}>{branding.displayName}</h1></div>
  </>
  const sidebar = <Sidebar className='sidebar'>
    <SidebarHeader className='brand'>
      {narrow ? brandInner : <Tooltip>
        <TooltipTrigger render={
          <button type='button' className='brand-toggle' onClick={toggleCollapsed} aria-label={isCollapsed ? t('展开侧边栏') : t('收起侧边栏')}>
            {brandInner}
          </button>
        } />
        <TooltipContent side='right' variant='plain' className='py-1.5'>
          {isCollapsed ? t('点击展开侧边栏') : t('点击收起侧边栏')}
        </TooltipContent>
      </Tooltip>}
    </SidebarHeader>
    <NavList key={isCollapsed ? 'collapsed' : 'expanded'} render={<SidebarContent />} className='nav' id='nav' aria-label={t('主导航')} onClick={event => {
      const item = (event.target as Element).closest<HTMLElement>('.nav-item[data-page]')
      if (item?.dataset.page) host().wbApp?.showPage(item.dataset.page)
    }}><Navigation collapsed={isCollapsed} /></NavList>
    <SidebarFooter className='sidebar-foot'>
      <div className='sidebar-status' id='sidebar-status' title={t('本地网关监听状态')} />
    </SidebarFooter>
  </Sidebar>
  return <TooltipProvider delay={180}>
    <AppFrame className={cn('shell', ipBlocked && 'ip-blocked-blur')} data-navigation-open={open ? 'true' : undefined} data-sidebar-collapsed={isCollapsed ? 'true' : undefined} aria-hidden={(wizardOpen || ipBlocked) || undefined}>
      {narrow ? <Sheet open={open} onOpenChange={setOpen}>
        <SheetContent side='left' keepMounted showHandle={false} showCloseButton={false}
          aria-label={t('主导航')} className='w-[min(280px,86vw)] rounded-none border-0 p-0'>
          <SheetClose render={<Button variant='ghost' size='icon' className='absolute right-2 top-2 z-10' />} aria-label={t('关闭菜单')}>✕</SheetClose>
          {sidebar}
        </SheetContent>
      </Sheet> : sidebar}
      <main className='main'>
        <PageHeader className='topbar'>
          <Button variant='ghost' size='icon' className='mobile-menu-btn' aria-label={t('切换菜单')} onClick={() => setOpen(!open)}>☰</Button>
          {!narrow ? <Tooltip>
            <TooltipTrigger render={
              <Button variant='ghost' size='icon' className='sidebar-collapse-btn' aria-label={isCollapsed ? t('展开侧边栏') : t('收起侧边栏')} onClick={toggleCollapsed}>
                <SidebarToggleIcon collapsed={isCollapsed} />
              </Button>
            } />
            <TooltipContent side='bottom' variant='plain' className='py-1.5'>
              {isCollapsed ? t('展开侧边栏') : t('收起侧边栏')}
            </TooltipContent>
          </Tooltip> : null}
          <div className='crumb min-w-0'><span className='max-w-[200px] truncate' title={branding.displayName}>{branding.displayName}</span><span className='sep'>/</span><span className='cur' id='crumb-page'>{label}</span></div>
          <div className='spacer' />
          <TopbarModelTestCapsule />
          <div className='topbar-actions' id='topbar-status' title={title}><TopbarStatus /></div>
          <div id='page-refresh-actions' />
        </PageHeader>
        <RemoteCompatBanner />
        <div className='content'><div className='content-inner'>
          {['assistant', 'overview', 'accounts', 'checkin', 'routing', 'gateway', 'agent', 'tools', 'proxies', 'keys', 'docs', 'logs', 'scheduled', 'tasks', 'requests', 'plugins', 'settings'].map(key =>
            <section key={key} className={`page${page === key ? ' active' : ''}`} data-page={key} />)}
          <section className={`page${page.startsWith('plugin:') ? ' active' : ''}`} data-page='__plugin__' id='plugin-page-host' />
        </div></div>
      </main>
      <ConnectionBanner />
      <RemoteCompatBlockDialog />
      <CheckinVerificationNotice />
      <TaskCaptchaNotice />
      <DeepLinkImportDialog />
    </AppFrame>
    <IpBlockedOverlay />
    <OnboardingWizard />
    <OnboardingTour />
  </TooltipProvider>
}

const SHELL_INSTALLED_ATTR = 'data-desktop-shell-installed'
let shellInstalled = false

function install() {
  if (shellInstalled) return
  const container = document.getElementById('desktop-app')
  if (!container) return
  if (container.getAttribute(SHELL_INSTALLED_ATTR) === '1' || container.childElementCount > 0) {
    shellInstalled = true
    return
  }
  shellInstalled = true
  container.setAttribute(SHELL_INSTALLED_ATTR, '1')
  setConnectionRecoveredHandler((message) => {
    toastManager.add({ id: 'desktop-connection-recovered', title: message, type: 'success', timeout: 3000 })
  })
  const livePage = host().wbApp?.currentPage
  if (livePage && livePage in FALLBACK_PAGE_LABELS) {
    page = livePage
    label = initialLabelFor(livePage)
  }
  const layout = host().wbSidebarLayout
  if (layout) groups = layout.renderGroups(layout.readLayout())
  host().wbShell = {
    sidebar(next) { groups = next; flushSync(publish) },
    page(next, text) { page = next; label = text; publish() },
    status(next, text = '') { status = next; title = text; publish() },
    theme() { /* 主题切换已统一归入「设置 → 显示」，保留接口兼容外部调用 */ },
    closeNavigation() { window.dispatchEvent(new Event('wb:navigation-close')) },
    toast(message, kind = 'ok') { toastManager.add({ id: 'desktop-feedback', title: message, type: kind === 'err' ? 'error' : kind === 'warn' ? 'warning' : 'success', timeout: 3500 }) },
  }
  flushSync(() => createRoot(container).render(<Frame />))
  if (!document.querySelector('[data-desktop-toaster="1"]')) {
    const feedback = document.createElement('div')
    feedback.setAttribute('data-desktop-toaster', '1')
    document.body.append(feedback)
    flushSync(() => createRoot(feedback).render(<Toaster />))
  }
}

install()
