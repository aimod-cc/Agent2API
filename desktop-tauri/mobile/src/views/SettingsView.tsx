import { useEffect, useRef, useState } from 'react'
import { compactRequestsDb, fetchGatewayConfig, fetchStorageInfo, saveGatewayConfig, type StorageSummary } from '../core/api'
import { logout } from '../core/auth'
import { probe } from '../core/client'
import { formatBytes, formatNumber } from '../core/format'
import { localeOptions, rawLocale, setLocale, t } from '../core/i18n'
import { isChineseUnits, type UnitsPreference } from '../core/units'
import { baseLabel, serverIdentity } from '../core/servers'
import { useLoginNoAutoOpen } from '../../../ui-shared/login-browser-prefs'
import { store, useStore, type ThemeMode } from '../core/store'
import {
  CommonCard,
  CommonScaffold,
  CommonSwitch,
  getTabMeta,
  ListGroup,
  ListItem,
  SectionHeader,
  SegmentedControl,
  TAB_CATALOG,
  TonalChip,
} from '../ui/components'
import { GlyphIcon } from '../ui/icons'
import { PickerSheet, PickerTrigger, type PickerOption } from '../ui/pickers'
import { SettingsUpdatesSection } from './SettingsUpdatesSection'

const THEME_OPTIONS: ReadonlyArray<{ id: ThemeMode; label: string }> = [
  { id: 'system', label: '跟随系统' },
  { id: 'light', label: '浅色' },
  { id: 'dark', label: '深色' },
]

const UNITS_OPTIONS: ReadonlyArray<{ id: UnitsPreference; label: string }> = [
  { id: 'auto', label: '跟随设置' },
  { id: 'zh', label: '万 / 亿' },
  { id: 'en', label: 'k / M / B' },
]

export function SettingsView({ active = true }: { active?: boolean }) {
  const {
    server,
    servers,
    packaged,
    theme,
    unitsPref,
    gatewayLocale,
    navTabs,
    session,
    loading,
    sessionError,
    refreshSeq,
  } = useStore()
  const currentLocale = rawLocale()
  const [loginNoAutoOpen, setLoginNoAutoOpen] = useLoginNoAutoOpen()
  const [newAccountsDisabled, setNewAccountsDisabled] = useState(false)
  const [newAccountsDisabledBusy, setNewAccountsDisabledBusy] = useState(false)
  const [langPickerOpen, setLangPickerOpen] = useState(false)
  const [storage, setStorage] = useState<StorageSummary | null>(null)
  const [compacting, setCompacting] = useState(false)
  const [probing, setProbing] = useState(false)
  const [gatewayVer, setGatewayVer] = useState<string>('')
  const configFetchedAtRef = useRef(0)
  const configRefreshSeqRef = useRef(-1)
  const metaFetchedAtRef = useRef(0)
  const metaRefreshSeqRef = useRef(-1)

  useEffect(() => {
    if (!active || !session) return
    const now = Date.now()
    if (
      configRefreshSeqRef.current === refreshSeq
      && configFetchedAtRef.current > 0
      && now - configFetchedAtRef.current < 60_000
    ) {
      return
    }
    configRefreshSeqRef.current = refreshSeq
    configFetchedAtRef.current = now
    const controller = new AbortController()
    fetchGatewayConfig(controller.signal)
      .then(cfg => setNewAccountsDisabled(cfg?.newAccountsDisabledByDefault === true))
      .catch(() => {})
    return () => controller.abort()
  }, [active, session, server, refreshSeq])

  async function toggleNewAccountsDisabled(next: boolean) {
    if (!session || newAccountsDisabledBusy) return
    const prev = newAccountsDisabled
    setNewAccountsDisabled(next)
    setNewAccountsDisabledBusy(true)
    try {
      const saved = await saveGatewayConfig({ newAccountsDisabledByDefault: next })
      const val = typeof saved?.newAccountsDisabledByDefault === 'boolean' ? saved.newAccountsDisabledByDefault : next
      setNewAccountsDisabled(val)
      store.toast(val ? t('已开启：新导入/添加的账号将默认设为禁用') : t('已关闭：新导入/添加的账号将默认启用'))
    } catch (error) {
      setNewAccountsDisabled(prev)
      store.toast(t('保存失败：{message}', { message: error instanceof Error ? error.message : String(error) }))
    } finally {
      setNewAccountsDisabledBusy(false)
    }
  }

  useEffect(() => {
    if (!active || !server?.base) return
    const now = Date.now()
    if (
      metaRefreshSeqRef.current === refreshSeq
      && metaFetchedAtRef.current > 0
      && now - metaFetchedAtRef.current < 60_000
    ) {
      return
    }
    metaRefreshSeqRef.current = refreshSeq
    metaFetchedAtRef.current = now
    const controller = new AbortController()
    const id = serverIdentity()
    fetchStorageInfo(controller.signal)
      .then(info => {
        if (serverIdentity() === id) setStorage(info)
      })
      .catch(() => {})
    probe(server.base)
      .then(res => {
        if (serverIdentity() === id && res.version) setGatewayVer(res.version)
      })
      .catch(() => {})
    return () => controller.abort()
  }, [active, refreshSeq, server?.base])

  const handleCompactDb = async () => {
    if (compacting) return
    setCompacting(true)
    try {
      await compactRequestsDb()
      store.toast('数据库压缩整理完成', 'success')
      const fresh = await fetchStorageInfo().catch(() => null)
      if (fresh) setStorage(fresh)
    } catch (err) {
      store.toast(err instanceof Error ? err.message : '压缩失败', 'danger')
    } finally {
      setCompacting(false)
    }
  }

  const handleCheckGateway = async () => {
    if (!server?.base || probing) return
    setProbing(true)
    try {
      const res = await probe(server.base)
      if (res.ok) {
        if (res.version) setGatewayVer(res.version)
        store.toast(
          `网关在线${res.version ? ` v${res.version}` : ''} · 延迟 ${res.latencyMs ?? 1} ms`,
          'success',
        )
      } else {
        store.toast('无法连接网关，请检查服务器地址', 'danger')
      }
    } finally {
      setProbing(false)
    }
  }

  const handleLogout = async () => {
    await logout()
    store.clearCredentials()
    store.toast('已退出当前网关会话', 'info')
  }

  const hiddenTabs = TAB_CATALOG.filter(item => !navTabs.includes(item.id))
  const localeList: PickerOption[] = [
    { value: 'auto', label: t('跟随系统') },
    ...localeOptions().map(item => ({ value: item.code, label: item.label })),
  ]
  const currentLocaleLabel = localeList.find(o => o.value === currentLocale)?.label || t('跟随系统')
  const chineseActive = isChineseUnits()
  const navSummary = navTabs.map(id => t(getTabMeta(id).label)).join(' · ')

  return (
    <CommonScaffold title={t('设置')}>
      {hiddenTabs.length > 0 ? (
        <>
          <SectionHeader title={t('更多功能')} />
          <ListGroup>
            {hiddenTabs.map(item => (
              <ListItem
                key={item.id}
                icon={item.icon}
                title={t(item.label)}
                subtitle={t(item.subtitle)}
                chevron
                onClick={() => store.setTab(item.id)}
              />
            ))}
          </ListGroup>
        </>
      ) : null}

      <SectionHeader
        title='网关连接'
        trailing={
          packaged && servers.length > 1 ? (
            <span style={{ fontSize: 12, color: 'var(--fc-text-tertiary)' }}>
              已存 {servers.length} 台
            </span>
          ) : null
        }
      />
      <ListGroup>
        <ListItem
          icon='server'
          title={server?.name || (server?.base ? baseLabel(server.base) : '未配置服务器')}
          subtitle={server?.base || '点击添加网关服务器地址'}
          trailing={
            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
              <TonalChip
                tone={
                  sessionError
                    ? 'danger'
                    : loading
                      ? 'primary'
                      : session
                        ? 'success'
                        : 'neutral'
                }
              >
                {sessionError ? '离线' : loading ? '连接中' : session ? '在线' : '未连接'}
              </TonalChip>
              <button
                type='button'
                className='fc-btn is-sm is-pill'
                disabled={probing}
                onClick={e => {
                  e.stopPropagation()
                  void handleCheckGateway()
                }}
              >
                {probing ? '测速中' : '测速'}
              </button>
            </div>
          }
          chevron={packaged}
          onClick={() => packaged && store.openSheet({ kind: 'servers' })}
        />
      </ListGroup>

      <SectionHeader title='监控与转发' />
      <ListGroup>
        <ListItem
          icon='activity'
          title='请求日志'
          subtitle={
            storage?.database?.requests !== undefined
              ? `已记录 ${formatNumber(storage.database.requests)} 条下游调用明细`
              : '查看每次模型调用的状态码、耗时与 Token'
          }
          chevron
          onClick={() => store.openSheet({ kind: 'requests' })}
        />
        <ListItem
          icon='terminal'
          title='运行日志'
          subtitle='查看网关系统事件与开启调试日志'
          chevron
          onClick={() => store.openSheet({ kind: 'logs' })}
        />
        <ListItem
          icon='sliders'
          title='转发与超时参数'
          subtitle='自动续写、失败重试次数、连接超时与协议兼容开关'
          chevron
          onClick={() => store.openSheet({ kind: 'forwarding-config' })}
        />
        <ListItem
          icon='clock'
          title={t('余额查询调度')}
          subtitle={t('调用后快速补查、空闲账号自动降频、禁用账号策略与同出口错峰')}
          chevron
          onClick={() => store.openSheet({ kind: 'usage-schedule' })}
        />
        <ListItem
          icon='bell'
          title='系统通知'
          subtitle='登录成功/失败提醒、自动签到失败通知（Webhook / Telegram / Bark）'
          chevron
          onClick={() => store.openSheet({ kind: 'notifications' })}
        />
        <ListItem
          icon='dollar'
          title='模型计价与汇率'
          subtitle='自定义模型单价、同款参考、提供商倍率及美元/人民币切换'
          chevron
          onClick={() => store.openSheet({ kind: 'pricing' })}
        />
      </ListGroup>

      <SectionHeader title='外观与偏好' />
      <CommonCard>
        <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
          <span className='fc-list-icon-well'>
            <GlyphIcon name='moon' size={18} />
          </span>
          <span style={{ fontSize: 14.5, fontWeight: 600 }}>界面主题</span>
        </div>
        <SegmentedControl
          inCard
          options={THEME_OPTIONS}
          value={theme}
          onChange={next => store.setTheme(next)}
        />

        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 12,
            paddingTop: 4,
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
            <span className='fc-list-icon-well'>
              <GlyphIcon name='globe' size={18} />
            </span>
            <span style={{ fontSize: 14.5, fontWeight: 600 }}>{t('界面语言')}</span>
          </div>
          <PickerTrigger
            inList
            valueLabel={currentLocaleLabel}
            onClick={() => setLangPickerOpen(true)}
            ariaLabel={t('界面语言')}
          />
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 8, paddingTop: 6 }}>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
              <span className='fc-list-icon-well'>
                <GlyphIcon name='database' size={18} />
              </span>
              <span style={{ fontSize: 14.5, fontWeight: 600 }}>{t('数据单位')}</span>
            </div>
            <span style={{ fontSize: 12, color: 'var(--fc-text-tertiary)' }}>
              {unitsPref === 'auto'
                ? gatewayLocale
                  ? `${t('数据库')}: ${chineseActive ? '万/亿' : 'k/M/B'}`
                  : chineseActive
                    ? '万 / 亿'
                    : 'k / M / B'
                : chineseActive
                  ? '万 / 亿'
                  : 'k / M / B'}
            </span>
          </div>
          <SegmentedControl
            inCard
            options={UNITS_OPTIONS.map(o => ({ id: o.id, label: t(o.label) }))}
            value={unitsPref}
            onChange={next => store.setUnitsPref(next)}
          />
        </div>
      </CommonCard>

      <ListGroup>
        <ListItem
          icon='link'
          title={t('使用系统浏览器时不自动打开')}
          subtitle={t('仅生成只读授权链接供复制，不自动跳转浏览器')}
          trailing={
            <CommonSwitch
              checked={loginNoAutoOpen}
              onChange={setLoginNoAutoOpen}
            />
          }
        />
        {session ? (
          <ListItem
            icon='shield'
            title={t('新导入/添加的账号默认设为禁用')}
            subtitle={t('不自动查余额、签到或转发，配好独立代理后再手动启用')}
            trailing={
              <CommonSwitch
                checked={newAccountsDisabled}
                disabled={newAccountsDisabledBusy}
                onChange={next => void toggleNewAccountsDisabled(next)}
              />
            }
          />
        ) : null}
        <ListItem
          icon='sliders'
          title={t('自定义底部导航栏')}
          subtitle={navSummary}
          chevron
          onClick={() => store.openSheet({ kind: 'nav-customizer' })}
        />
        {!packaged ? (
          <ListItem
            icon='monitor'
            title={t('切换到桌面版网页')}
            subtitle={t('在电脑版完整管理界面中打开当前网关')}
            chevron
            onClick={() => {
              const w = window.innerWidth || document.documentElement.clientWidth || 0
              const h = window.innerHeight || document.documentElement.clientHeight || 0
              const coarse = Boolean(window.matchMedia?.('(pointer: coarse)').matches)
              const narrowNow = (w > 0 && w <= 767) || (coarse && h > 0 && h <= 500)
              try { sessionStorage.removeItem('agent2api.autoMobile') } catch { /* ignore */ }
              if (narrowNow) {
                try { localStorage.setItem('agent2api.uiView', 'desktop') } catch { /* ignore */ }
                window.location.href = '/?view=desktop'
              } else {
                try { localStorage.removeItem('agent2api.uiView') } catch { /* ignore */ }
                window.location.href = '/'
              }
            }}
          />
        ) : null}
      </ListGroup>

      <PickerSheet
        open={langPickerOpen}
        title={t('选择界面语言')}
        options={localeList}
        value={currentLocale}
        onSelect={next => setLocale(next)}
        onClose={() => setLangPickerOpen(false)}
      />

      <SettingsUpdatesSection
        active={active}
        gatewayVer={gatewayVer}
        onGatewayVersionChange={setGatewayVer}
      />

      <SectionHeader title={t('数据与安全')} />
      <ListGroup>
        <ListItem
          icon='database'
          title='数据库空间'
          subtitle={
            storage?.database?.bytes
              ? `当前占用 ${formatBytes(storage.database.bytes)}`
              : '点击压缩整理历史数据库碎片'
          }
          trailing={
            <button
              type='button'
              className='fc-btn is-tonal is-sm is-pill'
              disabled={compacting}
              onClick={e => {
                e.stopPropagation()
                void handleCompactDb()
              }}
            >
              {compacting ? '整理中…' : '压缩整理'}
            </button>
          }
        />
        <ListItem
          icon='shield'
          title='修改管理员密码'
          subtitle='更新当前网关管理面板的登录密码'
          chevron
          onClick={() => store.openSheet({ kind: 'password' })}
        />
        <ListItem
          icon='link'
          title='第三方登录 (OAuth)'
          subtitle='配置 Google / GitHub / OIDC 登录白名单与绑定账号'
          chevron
          onClick={() => store.openSheet({ kind: 'oauth' })}
        />
        <ListItem
          icon='logout'
          title={<span style={{ color: 'var(--fc-danger)' }}>退出当前网关登录</span>}
          subtitle='清除本地保存的会话令牌与 API Key'
          onClick={() => void handleLogout()}
        />
      </ListGroup>
    </CommonScaffold>
  )
}
