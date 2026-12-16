import * as React from 'react'
import {
  Button,
  Card,
  CardContent,
  Label,
  SegmentedControl,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@ui'
import { t } from '../../i18n'
import { target } from '../desktop-connection'
import {
  STATES,
  THEME_EVENT,
  THEME_MODES,
  TIPS,
  ZOOM_EVENT,
  ZOOM_PERCENTS,
  readThemeMode,
  readZoomPercent,
  shared,
  toast,
  type ThemeMode,
} from '../settings-model'
import {
  refreshExchangeRate,
  switchDisplayCurrency,
  usePricingDisplay,
} from '../model-pricing'
import { applyUnits, saveToggle, type SettingsSnapshot } from '../settings-state'
import {
  readGroupTotalFiltered,
  readNamesHidden,
  setGroupTotalFiltered,
  setNamesHidden,
  subscribe,
} from '../accounts-store'
import { useLoginNoAutoOpen } from '../../../../ui-shared/login-browser-prefs'
import { BrandingSettingsPanel } from '../settings-branding'
import { GraphicsSettingsPanel } from '../settings-graphics'
import { OnboardingSettingsCard } from '../../onboarding/onboarding-wizard'
import { SidebarPane } from '../sidebar-pane'
import {
  ExpertHiddenBanner,
  PanelHead,
  StatusBadge,
  SwitchRow,
  type SettingsMode,
} from './settings-primitives'

/* ─── 通用分类 ─────────────────────────────── */

export function GeneralPane({ snap }: { snap: SettingsSnapshot }) {
  const app = snap.app
  const [loginNoAutoOpen, setLoginNoAutoOpen] = useLoginNoAutoOpen()
  const [newAccountsDisabled, setNewAccountsDisabled] = React.useState(false)
  const [newAccountsDisabledReady, setNewAccountsDisabledReady] = React.useState(false)
  const [newAccountsDisabledBusy, setNewAccountsDisabledBusy] = React.useState(false)

  React.useEffect(() => {
    let active = true
    const loadConfig = async () => {
      try {
        const res = await shared().workbuddyDesktop?.getConfig?.()
        if (!active) return
        const data = (res && typeof res === 'object' && 'data' in res && res.data && typeof res.data === 'object')
          ? (res.data as Record<string, unknown>)
          : (res as Record<string, unknown> | null)
        setNewAccountsDisabled(data?.newAccountsDisabledByDefault === true)
      } catch {
        // 忽略首次读取失败，保留默认关闭态
      } finally {
        if (active) setNewAccountsDisabledReady(true)
      }
    }
    void loadConfig()
    return () => { active = false }
  }, [])

  const toggleNewAccountsDisabled = async (next: boolean) => {
    if (newAccountsDisabledBusy) return
    const prev = newAccountsDisabled
    setNewAccountsDisabled(next)
    setNewAccountsDisabledBusy(true)
    try {
      const res = await shared().workbuddyDesktop?.saveConfig?.({ newAccountsDisabledByDefault: next })
      const data = (res && typeof res === 'object' && 'data' in res && res.data && typeof res.data === 'object')
        ? (res.data as Record<string, unknown>)
        : (res as Record<string, unknown> | null)
      const saved = typeof data?.newAccountsDisabledByDefault === 'boolean' ? data.newAccountsDisabledByDefault : next
      setNewAccountsDisabled(saved)
      toast(saved ? t('已开启：新导入/添加的账号将默认设为禁用') : t('已关闭：新导入/添加的账号将默认启用'))
    } catch (error) {
      setNewAccountsDisabled(prev)
      toast(t('保存失败：{message}', { message: error instanceof Error ? error.message : String(error) }), 'err')
    } finally {
      setNewAccountsDisabledBusy(false)
    }
  }
  const isMac = typeof navigator !== 'undefined' && /mac/i.test(navigator.platform || navigator.userAgent || '')
  // 轻量模式只挂在「关闭到托盘」上（关闭即退出时没有窗口可轻量），
  // 状态行按 未开启托盘 → 开启托盘 → 轻量模式 三级派生
  const appState = app.status === 'unavailable'
    ? STATES.appUnavailable
    : app.status === 'loading'
      ? STATES.appLoading
      : !app.closeToTray
        ? STATES.appTrayOff
        : app.lightweightMode ? STATES.appLightOn : STATES.appTrayOn

  return (
    <>
      {/* 启动与托盘仅桌面端有宿主能力，网页端隐藏以避免无效开关 */}
      {!snap.panelLogin ? (
        <Card render={<section />} className='panel'>
          <PanelHead
            title={t('启动与托盘')}
            tip={TIPS.tray}
            badge={app.status === 'ready'
              ? <StatusBadge tone='ok'>{t('已应用')}</StatusBadge>
              : app.status === 'unavailable'
                ? <StatusBadge tone='bad'>{t('不可用')}</StatusBadge>
                : <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>}
          />
          <CardContent className='panel-body'>
            <div className='settings-switches'>
              {/* 主进程没返回启动设置时开关仍可拨（照旧实现）：拨了直接发全量 patch，
                  保存成功即回到「已应用」，不必让用户重开程序 */}
              <SwitchRow
                id='settings-close-to-tray'
                label={t('关闭窗口时最小化到托盘')}
                checked={app.closeToTray}
                disabled={snap.busy === 'app'}
                onCheckedChange={next => void saveToggle('tray', next)}
              />
              {/* 轻量模式依赖「关闭到托盘」（macOS 上同时要求显示托盘图标） */}
              <SwitchRow
                id='settings-lightweight'
                label={t('轻量模式（关窗释放界面内存）')}
                tip={TIPS.lightweight}
                checked={app.lightweightMode}
                disabled={snap.busy === 'app' || !app.closeToTray || (isMac && !app.showTrayIcon)}
                onCheckedChange={next => void saveToggle('lightweight', next)}
              />
              {isMac ? (
                <>
                  <SwitchRow
                    id='settings-show-tray-icon'
                    label={t('显示顶部菜单栏托盘图标')}
                    checked={app.showTrayIcon}
                    disabled={snap.busy === 'app'}
                    onCheckedChange={next => void saveToggle('showTrayIcon', next)}
                  />
                  <SwitchRow
                    id='settings-hide-dock-when-minimized'
                    label={t('隐藏到托盘时隐藏程序坞图标')}
                    checked={app.hideDockWhenMinimized}
                    disabled={snap.busy === 'app' || !app.closeToTray || !app.showTrayIcon}
                    onCheckedChange={next => void saveToggle('hideDockWhenMinimized', next)}
                  />
                </>
              ) : null}
              <SwitchRow
                id='settings-autostart'
                label={t('开机自动启动')}
                checked={app.autostart}
                disabled={snap.busy === 'app'}
                onCheckedChange={next => void saveToggle('autostart', next)}
              />
              <SwitchRow
                id='settings-float-island'
                label={t('桌面灵动岛悬浮窗（支持本机与远程模式）')}
                checked={app.floatIslandEnabled}
                disabled={snap.busy === 'app'}
                onCheckedChange={next => void saveToggle('floatIsland', next)}
              />
              <SwitchRow
                id='settings-float-island-launch-only'
                label={t('启动时仅显示灵动岛（不弹出主窗口）')}
                checked={app.floatIslandLaunchOnly}
                disabled={snap.busy === 'app' || !app.floatIslandEnabled}
                onCheckedChange={next => void saveToggle('floatIslandLaunchOnly', next)}
              />
            </div>
            <div className='settings-state'>{appState}</div>
          </CardContent>
        </Card>
      ) : null}

      <Card render={<section />} className='panel'>
        <PanelHead title={t('AI 账号授权方式')} />
        <CardContent className='panel-body'>
          <div className='settings-switches'>
            <SwitchRow
              id='settings-login-no-auto-open'
              label={t('使用系统浏览器时不自动打开')}
              checked={loginNoAutoOpen}
              onCheckedChange={setLoginNoAutoOpen}
            />
            <SwitchRow
              id='settings-new-accounts-disabled'
              label={t('新导入/添加的账号默认设为禁用')}
              checked={newAccountsDisabled}
              disabled={!newAccountsDisabledReady || newAccountsDisabledBusy}
              onCheckedChange={next => void toggleNewAccountsDisabled(next)}
            />
          </div>
          <div className='settings-state'>
            {loginNoAutoOpen
              ? t('使用系统浏览器登录时，仅在弹窗内生成只读授权链接供复制，不自动拉起默认浏览器。')
              : t('使用系统浏览器登录时，自动拉起默认浏览器，同时在弹窗内保留授权链接供复制。')}
          </div>
          <div className='settings-state'>
            {newAccountsDisabled
              ? t('已开启：新添加或导入的账号将默认处于禁用状态（不自动查余额、不签到、不参与转发），便于先分配独立代理再手动启用；已有账号重新登录不受影响。')
              : t('已关闭：新添加或导入的账号默认启用；多号场景如需先分配独立代理再联网，可开启此项。')}
          </div>
        </CardContent>
      </Card>

      <OnboardingSettingsCard />
    </>
  )
}

const CURRENCY_OPTIONS = [
  { value: 'usd', label: t('美元 ($)') },
  { value: 'cny', label: t('人民币 (¥)') },
] as const

function UnitsPanel({ snap }: { snap: SettingsSnapshot }) {
  const pricing = usePricingDisplay()
  const [currencyBusy, setCurrencyBusy] = React.useState(false)
  const [fxBusy, setFxBusy] = React.useState(false)

  return (
    <Card render={<section />} className='panel'>
      <PanelHead title={t('计量单位')} tip={TIPS.units} />
      <CardContent className='panel-body'>
        <div className='settings-switches'>
          <SwitchRow
            id='settings-chinese-units'
            label={t('使用中文单位（亿 / 万）')}
            checked={snap.unitsChinese}
            onCheckedChange={applyUnits}
          />
        </div>
        <div className='settings-state'>
          {snap.unitsChinese ? STATES.unitsOn : STATES.unitsOff}
        </div>
        <div className='retention-list'>
          <div className='retention-row'>
            <Label>{t('计价货币')}</Label>
            <div className='flex flex-wrap items-center gap-2.5'>
              <SegmentedControl<'usd' | 'cny'>
                aria-label={t('计价货币')}
                value={pricing.currency}
                options={CURRENCY_OPTIONS}
                onValueChange={next => {
                  if (next === pricing.currency || currencyBusy) return
                  setCurrencyBusy(true)
                  void switchDisplayCurrency(next)
                    .then(() => {
                      toast(next === 'cny' ? t('✅ 已切换为人民币 (¥)') : t('✅ 已切换为美元 ($)'))
                    })
                    .finally(() => setCurrencyBusy(false))
                }}
              />
              <span className='text-[12px] text-subtle tabular-nums'>
                {t('1 USD ≈ ¥{rate}', { rate: pricing.exchangeRate.toFixed(4) })}
                {pricing.fx?.fallback ? t('（离线默认）') : ''}
              </span>
              <Button
                id='settings-refresh-fx'
                variant='outline'
                size='sm'
                disabled={fxBusy}
                onClick={() => {
                  setFxBusy(true)
                  void refreshExchangeRate()
                    .then(fx => {
                      if (fx) toast(t('✅ 汇率已刷新：1 USD ≈ ¥{rate}', { rate: fx.rate.toFixed(4) }))
                      else toast(t('当前环境不支持刷新汇率'), 'err')
                    })
                    .catch(err => {
                      toast(t('刷新汇率失败：{message}', { message: err instanceof Error ? err.message : String(err) }), 'err')
                    })
                    .finally(() => setFxBusy(false))
                }}
              >
                {fxBusy ? t('刷新中…') : t('刷新汇率')}
              </Button>
            </div>
          </div>
        </div>
      </CardContent>
    </Card>
  )
}

/* ─── 显示分类 ─────────────────────────────── */

/** 显示模式三档的状态行文案（三条文案在 settings-model 的 STATES 里） */
function themeStateText(mode: ThemeMode): string {
  if (mode === 'light') return STATES.themeLight
  if (mode === 'dark') return STATES.themeDark
  return STATES.themeSystem
}

/**
 * 显示分类：显示模式 / 界面缩放 / 语言。
 *
 * 三项都是**纯前端偏好** —— 与后端配置无关，所以不参与 settings-state 的 load
 * （那边一次并行取全部后端设置），这里自己持两个受控值就够了。
 *
 * 主题与缩放的**唯一应用入口都在 app.js**（见 settings-model 的显示偏好一节）：
 * 这里改完只调 wbApp.applyTheme / applyZoom，再靠 'wb:theme' / 'wb:zoom' 事件
 * 跟随 —— 侧边栏底部的主题三键是同一个设置的另一个入口，两边必须互相同步；
 * 谁也不去读对方的状态，只认事件里带的新值。
 *
 * 网页端：主题照常可用（data-theme 是纯 CSS 生效，窗口主题在 shim 里是空实现）；
 * 界面缩放禁用 —— 浏览器里的缩放归浏览器自己的 Ctrl +/- 管。
 */
export function DisplayPane({ snap, mode, onSwitchExpert }: { snap: SettingsSnapshot; mode: SettingsMode; onSwitchExpert: () => void }) {
  const [theme, setTheme] = React.useState<ThemeMode>(readThemeMode)
  const [zoom, setZoom] = React.useState<number>(readZoomPercent)
  // 账号列表的两项「怎么看这张表」偏好：合计口径与账号名掩码。
  // 与主题 / 缩放同属纯前端偏好（localStorage），不经过 settings-state 的快照。
  const [groupTotalFiltered, setGroupTotalFilteredState] = React.useState<boolean>(readGroupTotalFiltered)
  const [namesHidden, setNamesHiddenState] = React.useState<boolean>(readNamesHidden)
  // 端别取自桥（platform）而不是 navigator：与设置页其它端别判断同一口径
  const isWeb = shared().workbuddyDesktop?.platform === 'web'

  // 跟随别人的改动（侧边栏三键、index.html 头部内联脚本的抢先应用、或本页自身）：
  // 事件里带着新值，直接采纳，不必回头读 localStorage
  React.useEffect(() => {
    const onTheme = (event: Event) => setTheme(String((event as CustomEvent).detail || 'system') as ThemeMode)
    const onZoom = (event: Event) => setZoom(Number((event as CustomEvent).detail) || 100)
    window.addEventListener(THEME_EVENT, onTheme)
    window.addEventListener(ZOOM_EVENT, onZoom)
    return () => {
      window.removeEventListener(THEME_EVENT, onTheme)
      window.removeEventListener(ZOOM_EVENT, onZoom)
    }
  }, [])

  // 账号列表的两项偏好：设置页写、账号页订阅同一份 store。这里同时听两路变化 ——
  //   · store 订阅：账号页表头那颗眼睛（toggleNamesHidden）/ 另一个入口写入时，
  //     本页的开关要跟着拨过去（同文档内的 localStorage 写入不触发 storage 事件，
  //     只靠那一路会漏）；
  //   · storage 事件：另一个窗口 / 另一份面板改了偏好。
  React.useEffect(() => {
    const sync = () => {
      setGroupTotalFilteredState(readGroupTotalFiltered())
      setNamesHiddenState(readNamesHidden())
    }
    window.addEventListener('storage', sync)
    const off = subscribe(sync)
    return () => {
      window.removeEventListener('storage', sync)
      off()
    }
  }, [])

  /** 改合计口径：落盘 + 通知账号页（同一个 store，订阅者一起重画） */
  function applyGroupTotalFiltered(next: boolean): void {
    setGroupTotalFiltered(next)
    setGroupTotalFilteredState(next)
  }

  /** 改账号名掩码：与账号页表头那颗眼睛走同一个写入函数 */
  function applyNamesHidden(next: boolean): void {
    setNamesHidden(next)
    setNamesHiddenState(next)
  }

  const zoomLabel = zoom === 100 ? t('100%（默认）') : `${zoom}%`

  return (
    <>
      <Card render={<section />} className='panel'>
        <PanelHead title={t('显示模式')} tip={TIPS.displayTheme} />
        <CardContent className='panel-body'>
          <div>
            <SegmentedControl<ThemeMode>
              aria-label={t('显示模式')}
              options={THEME_MODES}
              value={theme}
              onValueChange={next => shared().wbApp?.applyTheme?.(next)}
            />
          </div>
          <div className='settings-state'>{themeStateText(theme)}</div>
        </CardContent>
      </Card>

      {/* 界面缩放仅桌面端可用（浏览器自带 Ctrl +/- 缩放），网页端隐藏 */}
      {!isWeb ? (
        <Card render={<section />} className='panel'>
          <PanelHead title={t('界面缩放')} tip={TIPS.displayZoom} />
          <CardContent className='panel-body'>
            <div className='retention-list'>
              <div className='retention-row'>
                <Label htmlFor='settings-zoom'>{t('缩放比例')}</Label>
                <span className='prompt-input'>
                  {/* 档位是 80%–130% 的 11 个定值，用下拉而不是滑块：每一档都要能精确
                      复述（用户问「我现在多少」时答案是个整数），且组件库目前没有 Slider。
                      展示文案显式给 SelectValue，不依赖 value 自动显示。 */}
                  <Select
                    value={String(zoom)}
                    onValueChange={next => shared().wbApp?.applyZoom?.(Number(next))}
                  >
                    <SelectTrigger
                      id='settings-zoom'
                      className='w-[140px]'
                      aria-label={t('界面缩放比例')}
                    >
                      <SelectValue>{zoomLabel}</SelectValue>
                    </SelectTrigger>
                    <SelectContent>
                      {ZOOM_PERCENTS.map(percent => (
                        <SelectItem key={percent} value={String(percent)}>
                          {percent === 100 ? t('100%（默认）') : `${percent}%`}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </span>
                <div className='hint'>
                  {t('放大或缩小整个界面（文字与控件一起变），效果与浏览器 Ctrl +/- 相同：共 11 档，立即生效并记住。')}
                </div>
              </div>
            </div>
            <div className='settings-state'>
              {zoom === 100 ? STATES.zoomDefault : t('当前按 {n}% 显示。', { n: zoom })}
            </div>
          </CardContent>
        </Card>
      ) : null}

      {mode === 'expert' && !target() && <GraphicsSettingsPanel />}

      <Card render={<section />} className='panel'>
        <PanelHead title={t('语言设置')} tip={TIPS.displayLanguage} />
        <CardContent className='panel-body'>
          <LanguageRow />
          <div className='settings-state'>{STATES.languageHint}</div>
        </CardContent>
      </Card>

      <UnitsPanel snap={snap} />

      {mode === 'expert' ? <BrandingSettingsPanel disabled={snap.busy !== null} /> : null}

      {/* 账号列表：合计口径 / 账号名掩码。与上面三项同属「怎么看这张表」的纯前端
          偏好（localStorage，见 accounts-store 的 GROUP_TOTAL_FILTERED_KEY 与
          NAMES_HIDDEN_KEY）—— 不碰转发、不碰账号数据，所以也不进 settings-state
          的后端快照。账号页有自己的入口改这两项（表头那颗眼睛、合计徽标本身），
          两边读写的是同一份键。 */}
      <Card render={<section />} className='panel'>
        <PanelHead title={t('账号列表')} tip={TIPS.accountList} />
        <CardContent className='panel-body'>
          <div className='settings-switches'>
            <SwitchRow
              id='settings-group-total-filtered'
              label={t('积分合计只统计当前筛选出来的账号')}
              checked={groupTotalFiltered}
              onCheckedChange={applyGroupTotalFiltered}
            />
            <SwitchRow
              id='settings-names-hidden'
              label={t('隐藏账号名（显示成星号）')}
              checked={namesHidden}
              onCheckedChange={applyNamesHidden}
            />
          </div>
          <div className='settings-state'>
            {groupTotalFiltered ? STATES.groupTotalFilteredOn : STATES.groupTotalFilteredOff}
          </div>
        </CardContent>
      </Card>

      {/* 侧边栏菜单：显隐 / 顺序 / 分组。权威副本在库里（kv 的 sidebarLayout
          键，经 /api/sidebar-layout 读写），localStorage 只是首帧缓存 ——
          它走自己的键、不经过 settings-state 的快照，所以放在「显示」分类里。
          布局的唯一真相在 ui/sidebar-layout.js 那个经典脚本里 ——
          app.js 渲染主侧边栏时读的是同一份。 */}
      <SidebarPane />
      {mode === 'basic' ? (
        <ExpertHiddenBanner count={(target() ? 0 : 1) + 1} onSwitchExpert={onSwitchExpert} />
      ) : null}
    </>
  )
}

/**
 * 「界面语言」一行：下拉选 auto 或某个具体语言，选中即整页刷新。
 *
 * ── 为什么不进 settings-state 的后端模型 ──────────────────────
 * 语言只改本机界面文案：不碰转发、不碰账号，跟「主题 / 缩放 / 计量单位」同属纯前端
 * 偏好。所以它只读写 localStorage（键 workbuddy-desktop-locale，见 ui/i18n.js），
 * 与后端 desktop-settings.json 无关，也正因如此这里不需要受控 state —— 切换会
 * location.reload()，重载后本行自然按新值重新渲染。
 *
 * ── 选项文案为什么不都走 t() ─────────────────────────────────
 * 'auto' 的标签是中文键（跟随系统），要翻译；其余语言的 label 是**各语言自己的写法**
 * （English / 日本語 / 한국어 …），选之前就该看得懂，所以照搬 wbI18n.LOCALES，不翻译。
 */
function LanguageRow() {
  const api = window.wbI18n
  const value = api?.rawLocale?.() ?? 'auto'
  const locales = api?.LOCALES ?? []
  const labelOf = (code: string): string => (
    code === 'auto' ? t('跟随系统') : (locales.find(item => item.code === code)?.label ?? code)
  )

  return (
    <div className='retention-list'>
      <div className='retention-row'>
        <Label htmlFor='settings-language'>{t('界面语言')}</Label>
        <span className='prompt-input'>
          {/* 与「界面缩放」同一个 Select 形态：展示文案显式给 SelectValue，不依赖 value 自动显示。
              组件的 onValueChange 可能给 null（被清空），这里只在拿到非空值时切换 */}
          <Select value={value} onValueChange={next => { if (next) api?.setLocale(next) }}>
            <SelectTrigger id='settings-language' className='w-[200px]' aria-label={t('界面语言')}>
              <SelectValue>{labelOf(value)}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value='auto'>{t('跟随系统')}</SelectItem>
              {locales.map(item => (
                <SelectItem key={item.code} value={item.code}>{item.label}</SelectItem>
              ))}
            </SelectContent>
          </Select>
        </span>
      </div>
    </div>
  )
}

