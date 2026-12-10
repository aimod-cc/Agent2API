import { useEffect, useState } from 'react'
import {
  clearAccountRateLimits,
  deleteAccount,
  fetchAccount,
  fetchAccountUsage,
  fetchCustomProviders,
  fetchUsageSnapshot,
  fetchProxyPool,
  promoteAccount,
  refreshAccount,
  setAccountEnabled,
  updateAccountPatch,
  updateCustomProvider,
  type Account,
  type CustomProviderSummary,
  type ProxyPoolItem,
  type UsageRow,
} from '../core/api'
import { formatDateTime, providerDisplayName } from '../core/format'
import { t } from '../core/i18n'
import { usageDisplayOf } from '../core/usage'
import { store } from '../core/store'
import { BottomSheet, CommonCard, CommonSwitch, ListGroup, ListItem, SegmentedControl } from '../ui/components'
import { PickerSheet, PickerTrigger, type PickerOption } from '../ui/pickers'
import { GlyphIcon, ProviderAvatar } from '../ui/icons'
import { accountTitle, isAccountBalancePaused, isAccountRateLimited } from './AccountsView'
import { MobileAccountCaptchaCard } from './MobileAccountCaptchaCard'
import {
  normalizeUsageScheduleMode,
  usageQueryOf,
  USAGE_QUERY_MAX_SECONDS,
  USAGE_QUERY_MIN_SECONDS,
  type UsageScheduleMode,
} from '../../../ui-shared/usage-query-settings'
import {
  formatExtraBodyDraft,
  headersRecordToRows,
  MAX_CUSTOM_HEADERS,
  MAX_HEADER_NAME_CHARS,
  MAX_HEADER_VALUE_CHARS,
  normalizeExtraBodyMode,
  parseExtraBodyDraft,
  parseHeaderRows,
  type CustomHeaderRow,
  type ExtraBodyMode,
} from '../../../ui-shared/custom-provider-payload'

type UsageIntervalUnit = 'seconds' | 'minutes' | 'hours'

const USAGE_UNIT_SECONDS: Record<UsageIntervalUnit, number> = {
  seconds: 1,
  minutes: 60,
  hours: 3600,
}

function splitUsageInterval(seconds: number): { value: string; unit: UsageIntervalUnit } {
  if (seconds > 0 && seconds % 3600 === 0) return { value: String(seconds / 3600), unit: 'hours' }
  if (seconds > 0 && seconds % 60 === 0) return { value: String(seconds / 60), unit: 'minutes' }
  if (seconds > 0) return { value: String(seconds), unit: 'seconds' }
  return { value: '10', unit: 'minutes' }
}

const ACCOUNT_CONCURRENCY_MAX = 999
const ACCOUNT_RPM_MAX = 100_000
const ACCOUNT_RPM_WAIT_DEFAULT = 60
const ACCOUNT_RPM_WAIT_MAX = 300

export function AccountDetailSheet({
  account: initialAccount,
  onClose,
}: {
  account: Account
  onClose: () => void
}) {
  const [account, setAccount] = useState<Account>(initialAccount)
  const [nameInput, setNameInput] = useState(() => accountTitle(initialAccount))
  const [concInput, setConcInput] = useState(() => String(Number(initialAccount.maxConcurrent) || 0))
  const [rpmInput, setRpmInput] = useState(() => String(Number(initialAccount.maxRpm) || 0))
  const [rpmWaitInput, setRpmWaitInput] = useState(() =>
    String(typeof initialAccount.rpmWaitSeconds === 'number' ? initialAccount.rpmWaitSeconds : ACCOUNT_RPM_WAIT_DEFAULT),
  )
  const initialUsageQuery = usageQueryOf(initialAccount)
  const initialInterval = splitUsageInterval(initialUsageQuery.enabled ? initialUsageQuery.interval : 0)
  const [usageAutoEnabled, setUsageAutoEnabled] = useState(() => initialUsageQuery.enabled)
  const [usageIntervalInput, setUsageIntervalInput] = useState(() => initialInterval.value)
  const [usageIntervalUnit, setUsageIntervalUnit] = useState<UsageIntervalUnit>(() => initialInterval.unit)
  const [usageScheduleMode, setUsageScheduleMode] = useState<UsageScheduleMode>(
    () => normalizeUsageScheduleMode(initialUsageQuery.scheduleMode),
  )
  const [usage, setUsage] = useState<UsageRow | null>(null)
  const [usageBusy, setUsageBusy] = useState(false)
  const [proxies, setProxies] = useState<ProxyPoolItem[]>([])
  const [busyAction, setBusyAction] = useState('')
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [proxyPickerOpen, setProxyPickerOpen] = useState(false)
  const [customProvider, setCustomProvider] = useState<CustomProviderSummary | null>(null)
  const [providerHeaders, setProviderHeaders] = useState<CustomHeaderRow[]>([])
  const [providerExtraBodyText, setProviderExtraBodyText] = useState('')
  const [providerExtraBodyMode, setProviderExtraBodyMode] = useState<ExtraBodyMode>('default')
  const [providerPayloadOpen, setProviderPayloadOpen] = useState(false)
  const [breakerNow, setBreakerNow] = useState(() => Date.now())
  const breakerUntil = Number(account.breakerUntil) || 0
  const breakerRemaining = breakerUntil > breakerNow
    ? Math.max(1, Math.ceil((breakerUntil - breakerNow) / 1000))
    : 0

  useEffect(() => {
    if (breakerUntil <= Date.now()) return
    const timer = window.setInterval(() => {
      const now = Date.now()
      setBreakerNow(now)
      if (now >= breakerUntil) window.clearInterval(timer)
    }, 1000)
    return () => window.clearInterval(timer)
  }, [breakerUntil])

  useEffect(() => {
    const controller = new AbortController()
    fetchAccount(initialAccount.id, controller.signal)
      .then(fresh => {
        setAccount(fresh)
        setNameInput(accountTitle(fresh))
        setConcInput(String(Number(fresh.maxConcurrent) || 0))
        setRpmInput(String(Number(fresh.maxRpm) || 0))
        setRpmWaitInput(
          String(typeof fresh.rpmWaitSeconds === 'number' ? fresh.rpmWaitSeconds : ACCOUNT_RPM_WAIT_DEFAULT),
        )
        const uq = usageQueryOf(fresh)
        const sp = splitUsageInterval(uq.enabled ? uq.interval : 0)
        setUsageAutoEnabled(uq.enabled)
        setUsageIntervalInput(sp.value)
        setUsageIntervalUnit(sp.unit)
        setUsageScheduleMode(normalizeUsageScheduleMode(uq.scheduleMode))
      })
      .catch(() => {})
    fetchProxyPool(controller.signal)
      .then(pool => setProxies((pool.items || []).filter(p => p.enabled !== false)))
      .catch(() => {})
    fetchUsageSnapshot(controller.signal, [initialAccount.id])
      .then(snapshot => {
        const row = snapshot.results?.find(item => item.id === initialAccount.id) || null
        setUsage(current => current ?? row)
      })
      .catch(() => {})
    if (String(initialAccount.provider || '').startsWith('custom-')) {
      fetchCustomProviders(controller.signal)
        .then(res => {
          const hit = (res.providers || []).find(item => item.id === initialAccount.provider) || null
          if (!hit) return
          const rows = headersRecordToRows(hit.headers)
          const bodyText = formatExtraBodyDraft(hit.extraBody)
          setCustomProvider(hit)
          setProviderHeaders(rows)
          setProviderExtraBodyText(bodyText)
          setProviderExtraBodyMode(normalizeExtraBodyMode(hit.extraBodyMode))
          if (rows.length > 0 || bodyText.trim()) setProviderPayloadOpen(true)
        })
        .catch(() => {})
    }
    return () => controller.abort()
  }, [initialAccount.id, initialAccount.provider])

  const handleQueryUsage = async () => {
    if (usageBusy) return
    setUsageBusy(true)
    try {
      const res = await fetchAccountUsage(account.id)
      const row = res.results?.[0] || null
      setUsage(row)
      void store.refresh(true)
      if (!row) {
        store.toast(t('未返回可识别的余额数据'), 'info')
        return
      }
      const display = usageDisplayOf(row)
      if (display.status === 'error') {
        store.toast(display.messages[0] || display.summary, 'danger')
      } else if (display.status === 'notice' || display.status === 'empty' || display.status === 'unknown') {
        store.toast(display.messages[0] || display.summary, 'info')
      } else {
        store.toast('已更新余额信息', 'success')
      }
    } catch (err) {
      store.toast(err instanceof Error ? err.message : '查询余额失败', 'danger')
    } finally {
      setUsageBusy(false)
    }
  }

  const runAction = async (key: string, fn: () => Promise<void>) => {
    if (busyAction) return
    setBusyAction(key)
    try {
      await fn()
      const fresh = await fetchAccount(account.id).catch(() => null)
      if (fresh) {
        setAccount(fresh)
        setConcInput(String(Number(fresh.maxConcurrent) || 0))
        setRpmInput(String(Number(fresh.maxRpm) || 0))
        setRpmWaitInput(
          String(typeof fresh.rpmWaitSeconds === 'number' ? fresh.rpmWaitSeconds : ACCOUNT_RPM_WAIT_DEFAULT),
        )
        const uq = usageQueryOf(fresh)
        const sp = splitUsageInterval(uq.enabled ? uq.interval : 0)
        setUsageAutoEnabled(uq.enabled)
        setUsageIntervalInput(sp.value)
        setUsageIntervalUnit(sp.unit)
        setUsageScheduleMode(normalizeUsageScheduleMode(uq.scheduleMode))
      }
      void store.refresh(true)
    } catch (err) {
      if (key === 'refresh') {
        const fresh = await fetchAccount(account.id).catch(() => null)
        if (fresh) setAccount(fresh)
        void store.refresh(true)
      }
      store.toast(err instanceof Error ? err.message : '操作失败', 'danger')
    } finally {
      setBusyAction('')
    }
  }

  const limited = isAccountRateLimited(account)
  const balancePaused = isAccountBalancePaused(account)
  const enabled = account.enabled !== false
  const proxySource = account.proxy?.config?.source || account.proxy?.source
  const currentProxyId =
    !account.proxy || proxySource === 'system'
      ? 'system'
      : proxySource === 'direct'
        ? 'direct'
        : proxySource === 'pool'
          ? (account.proxy.config?.proxyId || account.proxy.id || 'custom')
          : 'custom'
  const usageDisplay = usage ? usageDisplayOf(usage) : null
  const usageColor = usageDisplay?.tone === 'danger'
    ? 'var(--fc-danger)'
    : usageDisplay?.tone === 'warning'
      ? 'var(--fc-warning)'
      : usageDisplay?.tone === 'muted'
        ? 'var(--fc-text-secondary)'
        : 'var(--fc-primary)'

  return (
    <BottomSheet open title='账号详情' onClose={onClose}>
      <CommonCard>
        <div style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
          <ProviderAvatar provider={account.provider} size={46} />
          <div style={{ flex: 1, minWidth: 0 }}>
            <div
              style={{
                fontSize: 16,
                fontWeight: 700,
                overflow: 'hidden',
                textOverflow: 'ellipsis',
                whiteSpace: 'nowrap',
              }}
            >
              {accountTitle(account)}
            </div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
              {providerDisplayName(account.provider)}
              {account.email ? ` · ${account.email}` : ''}
            </div>
          </div>
          <CommonSwitch
            checked={enabled}
            disabled={Boolean(busyAction)}
            onChange={next =>
              void runAction('toggle', async () => {
                await setAccountEnabled(account.id, next)
                store.toast(next ? '已启用账号' : '已停用账号', 'success')
              })
            }
          />
        </div>

        {account.needsRelogin ? (
          <div
            className='fc-inner-block'
            style={{ color: 'var(--fc-danger)', fontSize: 12.5, fontWeight: 600 }}
          >
            需重新登录：{account.needsReloginReason || '凭证已失效'}
          </div>
        ) : null}

        {breakerRemaining > 0 ? (
          <div
            className='fc-inner-block'
            style={{ color: 'var(--fc-warning)', fontSize: 12.5, fontWeight: 600 }}
          >
            <div>{t('熔断中 · 剩余 {seconds} 秒', { seconds: breakerRemaining })}</div>
            <div style={{ fontSize: 11.5, fontWeight: 400, marginTop: 4, color: 'var(--fc-text-secondary)' }}>
              {Number(account.breakerFailures) > 0
                ? t('连续失败 {count} 次触发熔断，路由正在跳过该账号。到期后自动试探恢复，模型测试通过也会立即解除。', { count: Number(account.breakerFailures) })
                : t('连续失败触发熔断，路由正在跳过该账号。到期后自动试探恢复，模型测试通过也会立即解除。')}
            </div>
          </div>
        ) : null}

        {limited ? (
          <div
            className='fc-inner-block'
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 10,
            }}
          >
            <span style={{ fontSize: 12.5, color: 'var(--fc-warning)', fontWeight: 600 }}>
              {balancePaused ? '上游已报余额不足，已暂停派单（余额回升后自动恢复）' : '当前账号存在限流或路由冷却记录'}
            </span>
            <button
              type='button'
              className='fc-btn is-sm is-pill'
              style={{ background: 'var(--fc-warning-soft)', color: 'var(--fc-warning)' }}
              disabled={Boolean(busyAction)}
              onClick={() =>
                void runAction('clear-limit', async () => {
                  await clearAccountRateLimits(account.id)
                  store.toast('已清除限流冷却', 'success')
                })
              }
            >
              清除冷却
            </button>
          </div>
        ) : null}

        <div style={{ display: 'grid', gridTemplateColumns: 'repeat(3, 1fr)', gap: 8 }}>
          <button
            type='button'
            className='fc-btn is-tonal is-sm'
            style={{ height: 38 }}
            disabled={Boolean(busyAction)}
            onClick={() =>
              void runAction('promote', async () => {
                await promoteAccount(account.id)
                store.toast('已设为首选账号', 'success')
              })
            }
          >
            设为首选
          </button>
          <button
            type='button'
            className='fc-btn is-sm'
            style={{ height: 38 }}
            disabled={Boolean(busyAction)}
            onClick={() =>
              void runAction('refresh', async () => {
                await refreshAccount(account.id)
                store.toast('令牌刷新完成', 'success')
              })
            }
          >
            刷新令牌
          </button>
          <button
            type='button'
            className='fc-btn is-sm'
            style={{ height: 38 }}
            disabled={usageBusy}
            onClick={handleQueryUsage}
          >
            {usageBusy ? '查询中…' : '查余额'}
          </button>
        </div>
      </CommonCard>

      {usageDisplay ? (
        <CommonCard>
          <div style={{ display: 'flex', alignItems: 'baseline', justifyContent: 'space-between', gap: 10 }}>
            <div style={{ fontSize: 13.5, fontWeight: 700 }}>额度与余额</div>
            {usageDisplay.freshness ? (
              <span style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)' }}>{usageDisplay.freshness}</span>
            ) : null}
          </div>
          <div className='fc-inner-block' style={{ display: 'flex', flexDirection: 'column', gap: 7 }}>
            <div style={{ fontSize: 14, fontWeight: 700, color: usageColor }}>
              {usageDisplay.summary}
            </div>
            {usageDisplay.rows.map((item, idx) => (
              <div
                key={`${item.label}-${idx}`}
                style={{
                  display: 'flex',
                  justifyContent: 'space-between',
                  gap: 14,
                  fontSize: 12.5,
                  color: 'var(--fc-text-secondary)',
                }}
              >
                <span style={{ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis' }}>{item.label}</span>
                <span className='fc-mono' style={{ textAlign: 'right' }}>{item.value}</span>
              </div>
            ))}
            {usageDisplay.messages.map((message, idx) => (
              <div
                key={`${message}-${idx}`}
                style={{
                  fontSize: 11.5,
                  lineHeight: 1.45,
                  color: usageDisplay.tone === 'warning' || usageDisplay.tone === 'danger'
                    ? usageColor
                    : 'var(--fc-text-tertiary)',
                }}
              >
                {message}
              </div>
            ))}
          </div>
        </CommonCard>
      ) : null}

      <CommonCard>
        <div style={{ fontSize: 13.5, fontWeight: 700 }}>备注名与网络代理</div>
        <div style={{ display: 'flex', gap: 8 }}>
          <input
            type='text'
            className='fc-input'
            value={nameInput}
            onChange={e => setNameInput(e.target.value)}
            placeholder='输入账号备注名称'
          />
          <button
            type='button'
            className='fc-btn is-primary'
            disabled={!nameInput.trim() || Boolean(busyAction)}
            onClick={() =>
              void runAction('rename', async () => {
                await updateAccountPatch(account.id, { name: nameInput.trim() })
                store.toast('已更新账号名称', 'success')
              })
            }
          >
            保存
          </button>
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 6, marginTop: 4 }}>
          <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)', fontWeight: 600 }}>
            出站网络代理
          </span>
          <PickerTrigger
            valueLabel={
              currentProxyId === 'system'
                ? '系统代理'
                : currentProxyId === 'direct'
                  ? '直连'
                  : proxies.find(p => p.id === currentProxyId)?.name
                    || account.proxy?.label
                    || (() => {
                      const hit = proxies.find(p => p.id === currentProxyId)
                      return hit ? `${hit.protocol}://${hit.host}:${hit.port}` : currentProxyId
                    })()
            }
            disabled={busyAction === 'proxy'}
            onClick={() => setProxyPickerOpen(true)}
            ariaLabel='出站网络代理'
          />
          <PickerSheet
            open={proxyPickerOpen}
            title='出站网络代理'
            value={currentProxyId}
            options={[
              { value: 'system', label: '系统代理' },
              { value: 'direct', label: '直连' },
              ...proxies.map<PickerOption>(p => ({
                value: p.id,
                label: p.name || `${p.protocol}://${p.host}:${p.port}`,
                subtitle: p.name ? `${p.protocol}://${p.host}:${p.port}` : undefined,
              })),
            ]}
            onSelect={val => {
              const proxyPayload =
                val === 'system'
                  ? null
                  : val === 'direct'
                    ? { source: 'direct' }
                    : { source: 'pool', proxyId: val }
              void runAction('proxy', async () => {
                await updateAccountPatch(account.id, { proxy: proxyPayload })
                store.toast('已更新账号出站代理', 'success')
              })
            }}
            onClose={() => setProxyPickerOpen(false)}
          />
        </div>
      </CommonCard>

      {(store.getState().session?.accountVerificationProviders ?? []).includes(account.provider || '') ? (
        <MobileAccountCaptchaCard accountId={account.id} />
      ) : null}

      <CommonCard>
        <div>
          <div style={{ fontSize: 13.5, fontWeight: 700 }}>{t('并发与请求速率')}</div>
          <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
            {t('按 60 秒滑动窗口控制单账号请求速率；超速时优先切换其他账号，全满后排队等待')}
          </div>
        </div>
        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
            <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)', fontWeight: 600 }}>
              {t('并发上限')}
            </span>
            <input
              type='number'
              min={0}
              max={ACCOUNT_CONCURRENCY_MAX}
              step={1}
              className='fc-input'
              value={concInput}
              onChange={e => setConcInput(e.target.value)}
              placeholder='0'
            />
          </div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
            <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)', fontWeight: 600 }}>
              {t('请求速率上限（RPM）')}
            </span>
            <input
              type='number'
              min={0}
              max={ACCOUNT_RPM_MAX}
              step={1}
              className='fc-input'
              value={rpmInput}
              onChange={e => setRpmInput(e.target.value)}
              placeholder='0'
            />
          </div>
        </div>
        {Number(rpmInput) > 0 ? (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
            <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)', fontWeight: 600 }}>
              {t('超速最长等待（秒）')}
            </span>
            <input
              type='number'
              min={0}
              max={ACCOUNT_RPM_WAIT_MAX}
              step={1}
              className='fc-input'
              value={rpmWaitInput}
              onChange={e => setRpmWaitInput(e.target.value)}
              placeholder={String(ACCOUNT_RPM_WAIT_DEFAULT)}
            />
            <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)', lineHeight: 1.45 }}>
              {t('可用账号均达速率上限时的最长排队时长；填 0 表示不等待，直接返回 429。')}
            </div>
          </div>
        ) : (
          <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)' }}>
            {t('填 0 表示不限制')}
          </div>
        )}
        <button
          type='button'
          className='fc-btn is-primary'
          disabled={Boolean(busyAction)}
          onClick={() => {
            const conc = Number(concInput.trim() || '0')
            if (!Number.isInteger(conc) || conc < 0 || conc > ACCOUNT_CONCURRENCY_MAX) {
              store.toast(t('并发上限必须是 0~{max} 的整数', { max: ACCOUNT_CONCURRENCY_MAX }), 'danger')
              return
            }
            const rpm = Number(rpmInput.trim() || '0')
            if (!Number.isInteger(rpm) || rpm < 0 || rpm > ACCOUNT_RPM_MAX) {
              store.toast(t('请求速率上限必须是 0~{max} 的整数', { max: ACCOUNT_RPM_MAX }), 'danger')
              return
            }
            const rpmWait = Number(rpmWaitInput.trim() || '0')
            if (!Number.isInteger(rpmWait) || rpmWait < 0 || rpmWait > ACCOUNT_RPM_WAIT_MAX) {
              store.toast(t('超速最长等待必须是 0~{max} 的整数秒', { max: ACCOUNT_RPM_WAIT_MAX }), 'danger')
              return
            }
            void runAction('limits', async () => {
              await updateAccountPatch(account.id, {
                maxConcurrent: conc,
                maxRpm: rpm,
                rpmWaitSeconds: rpmWait,
              })
              store.toast(t('已更新并发与速率限制'), 'success')
            })
          }}
        >
          {busyAction === 'limits' ? t('保存中…') : t('保存速率设置')}
        </button>
      </CommonCard>

      <CommonCard>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
          <div>
            <div style={{ fontSize: 13.5, fontWeight: 700 }}>{t('自动余额查询')}</div>
            <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
              {t('配置该账号的自动查询间隔与调度覆盖模式')}
            </div>
          </div>
          <CommonSwitch
            checked={usageAutoEnabled}
            disabled={Boolean(busyAction)}
            onChange={setUsageAutoEnabled}
          />
        </div>

        {usageAutoEnabled ? (
          <>
            <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)', fontWeight: 600 }}>
                {t('查询间隔')}
              </span>
              <div style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
                <input
                  type='number'
                  min={1}
                  step={1}
                  className='fc-input'
                  style={{ width: 100, flex: 'none' }}
                  value={usageIntervalInput}
                  onChange={e => setUsageIntervalInput(e.target.value)}
                />
                <div style={{ flex: 1 }}>
                  <SegmentedControl
                    inCard
                    options={[
                      { id: 'seconds' as UsageIntervalUnit, label: t('秒') },
                      { id: 'minutes' as UsageIntervalUnit, label: t('分钟') },
                      { id: 'hours' as UsageIntervalUnit, label: t('小时') },
                    ]}
                    value={usageIntervalUnit}
                    onChange={setUsageIntervalUnit}
                  />
                </div>
              </div>
            </div>

            <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
                <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)', fontWeight: 600 }}>
                  {t('调度模式')}
                </span>
                {usageScheduleMode === 'global' ? (
                  <button
                    type='button'
                    onClick={() => store.openSheet({ kind: 'usage-schedule' })}
                    style={{
                      border: 0,
                      background: 'transparent',
                      padding: 0,
                      fontSize: 12,
                      fontWeight: 500,
                      color: 'var(--fc-primary)',
                      cursor: 'pointer',
                    }}
                  >
                    {t('调整全局策略')}
                  </button>
                ) : null}
              </div>
              <SegmentedControl
                inCard
                options={[
                  { id: 'global' as UsageScheduleMode, label: t('遵循全局策略') },
                  { id: 'fixed' as UsageScheduleMode, label: t('严格固定间隔') },
                ]}
                value={usageScheduleMode}
                onChange={setUsageScheduleMode}
              />
              <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)', lineHeight: 1.45 }}>
                {usageScheduleMode === 'fixed'
                  ? t('跳过全局调用补查、空闲/禁用降频与同出口错峰，严格按上方间隔刷新。')
                  : t('跟随全局余额查询调度策略（调用后补查、空闲/禁用降频、同出口错峰）。')}
              </div>
            </div>
          </>
        ) : null}

        <button
          type='button'
          className='fc-btn is-primary'
          disabled={Boolean(busyAction)}
          onClick={() => {
            const current = usageQueryOf(account)
            const rawNum = Number(usageIntervalInput)
            const seconds = usageAutoEnabled
              ? Math.round(rawNum * USAGE_UNIT_SECONDS[usageIntervalUnit])
              : current.interval
            if (usageAutoEnabled) {
              if (!Number.isFinite(rawNum) || rawNum <= 0) {
                store.toast(t('请填写查询间隔'), 'danger')
                return
              }
              if (seconds < USAGE_QUERY_MIN_SECONDS || seconds > USAGE_QUERY_MAX_SECONDS) {
                store.toast(t('查询间隔必须是 {min} 秒 ~ 24 小时', { min: USAGE_QUERY_MIN_SECONDS }), 'danger')
                return
              }
            }
            void runAction('usageQuery', async () => {
              await updateAccountPatch(account.id, {
                usageQuery: {
                  enabled: usageAutoEnabled,
                  interval: seconds,
                  retries: current.retries,
                  timeoutSeconds: current.timeoutSeconds,
                  scheduleMode: usageAutoEnabled
                    ? usageScheduleMode
                    : normalizeUsageScheduleMode(current.scheduleMode),
                },
              })
              store.toast(t('已更新自动查询设置'), 'success')
            })
          }}
        >
          {busyAction === 'usageQuery' ? t('保存中…') : t('保存查询设置')}
        </button>
      </CommonCard>

      {customProvider?.id ? (
        <CommonCard>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
            <div>
              <div style={{ fontSize: 13.5, fontWeight: 700 }}>{t('自定义请求头与请求体')}</div>
              <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
                {t('作用于「{name}」名下全部账号', { name: customProvider.name || customProvider.id })}
              </div>
            </div>
            <button
              type='button'
              className='fc-btn is-sm is-tonal'
              onClick={() => setProviderPayloadOpen(open => !open)}
            >
              {providerPayloadOpen ? t('收起') : t('展开')}
            </button>
          </div>

          {providerPayloadOpen ? (
            <>
              <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
                  <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)', fontWeight: 600 }}>
                    {t('自定义请求头')}
                  </span>
                  <button
                    type='button'
                    className='fc-btn is-sm'
                    disabled={Boolean(busyAction) || providerHeaders.length >= MAX_CUSTOM_HEADERS}
                    onClick={() => setProviderHeaders(rows => [...rows, { key: '', value: '' }])}
                  >
                    {t('+ 添加请求头')}
                  </button>
                </div>
                {providerHeaders.length === 0 ? (
                  <div className='fc-inner-block' style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)' }}>
                    {t('未配置；需要时可添加静态 HTTP 请求头，最多 {max} 条。', { max: MAX_CUSTOM_HEADERS })}
                  </div>
                ) : (
                  <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
                    {providerHeaders.map((row, idx) => (
                      <div key={idx} style={{ display: 'flex', gap: 6, alignItems: 'center' }}>
                        <input
                          type='text'
                          className='fc-input fc-mono'
                          style={{ flex: 1, minWidth: 0 }}
                          maxLength={MAX_HEADER_NAME_CHARS}
                          placeholder={t('Header 名称，如 X-Tenant-Id')}
                          value={row.key}
                          onChange={e =>
                            setProviderHeaders(list =>
                              list.map((item, i) => (i === idx ? { ...item, key: e.target.value } : item)),
                            )
                          }
                        />
                        <input
                          type='text'
                          className='fc-input fc-mono'
                          style={{ flex: 1.2, minWidth: 0 }}
                          maxLength={MAX_HEADER_VALUE_CHARS}
                          placeholder={t('Header 值')}
                          value={row.value}
                          onChange={e =>
                            setProviderHeaders(list =>
                              list.map((item, i) => (i === idx ? { ...item, value: e.target.value } : item)),
                            )
                          }
                        />
                        <button
                          type='button'
                          className='fc-btn is-sm'
                          aria-label={t('移除请求头')}
                          onClick={() => setProviderHeaders(list => list.filter((_, i) => i !== idx))}
                        >
                          ×
                        </button>
                      </div>
                    ))}
                  </div>
                )}
              </div>

              <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)', fontWeight: 600 }}>
                  {t('自定义请求体（JSON）')}
                </span>
                <SegmentedControl
                  inCard
                  options={[
                    { id: 'default' as ExtraBodyMode, label: t('缺省补充') },
                    { id: 'override' as ExtraBodyMode, label: t('强制覆盖') },
                  ]}
                  value={providerExtraBodyMode}
                  onChange={setProviderExtraBodyMode}
                />
                <textarea
                  className='fc-input fc-mono'
                  rows={4}
                  spellCheck={false}
                  style={{ height: 'auto', minHeight: 84, padding: '8px 10px', lineHeight: 1.45, resize: 'vertical' }}
                  placeholder={'{\n  "safety_identifier": "usr_9f81c2a0"\n}'}
                  value={providerExtraBodyText}
                  onChange={e => setProviderExtraBodyText(e.target.value)}
                />
                <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)', lineHeight: 1.45 }}>
                  {providerExtraBodyMode === 'override'
                    ? t('合并到发往上游的请求体顶层并强制覆盖同名字段；不支持修改 model、stream 或内部字段。')
                    : t('仅在客户端未传入对应顶层字段（或为 null）时注入，保留客户端显式参数；不支持修改 model、stream 或内部字段。')}
                </div>
              </div>

              <button
                type='button'
                className='fc-btn is-primary'
                disabled={Boolean(busyAction)}
                onClick={() => {
                  const headersResult = parseHeaderRows(providerHeaders, t)
                  if ('error' in headersResult) {
                    store.toast(headersResult.error, 'danger')
                    return
                  }
                  const bodyResult = parseExtraBodyDraft(providerExtraBodyText, t)
                  if ('error' in bodyResult) {
                    store.toast(bodyResult.error, 'danger')
                    return
                  }
                  const providerId = customProvider.id || ''
                  void runAction('providerPayload', async () => {
                    const saved = await updateCustomProvider({
                      id: providerId,
                      headers: headersResult.headers,
                      extraBody: bodyResult.extraBody,
                      extraBodyMode: providerExtraBodyMode,
                    })
                    if (saved.provider) {
                      setCustomProvider(saved.provider)
                      setProviderHeaders(headersRecordToRows(saved.provider.headers))
                      setProviderExtraBodyText(formatExtraBodyDraft(saved.provider.extraBody))
                      setProviderExtraBodyMode(normalizeExtraBodyMode(saved.provider.extraBodyMode))
                    }
                    store.toast(t('已保存自定义请求配置'), 'success')
                  })
                }}
              >
                {busyAction === 'providerPayload' ? t('保存中…') : t('保存请求配置')}
              </button>
            </>
          ) : null}
        </CommonCard>
      ) : null}

      <ListGroup>
        <ListItem
          icon='key'
          title='访问令牌到期'
          trailing={
            <span className='fc-mono' style={{ fontSize: 12 }}>
              {formatDateTime(
                account.accessTokenExpiresAt || account.tokenExpiresAt || account.expiresAt,
              )}
            </span>
          }
        />
        <ListItem
          icon='history'
          title='刷新令牌到期'
          trailing={
            <span
              className='fc-mono'
              style={{ fontSize: 12, color: account.needsRelogin ? 'var(--fc-danger)' : undefined }}
            >
              {account.needsRelogin
                ? t('已失效')
                : account.refreshTokenLongLived
                  ? t('长期有效')
                  : formatDateTime(account.refreshTokenExpiresAt || account.refreshExpiresAt)}
            </span>
          }
        />
      </ListGroup>

      {!confirmDelete ? (
        <button
          type='button'
          className='fc-btn is-danger'
          style={{ width: '100%' }}
          onClick={() => setConfirmDelete(true)}
        >
          <GlyphIcon name='trash' size={16} />
          <span>删除该账号</span>
        </button>
      ) : (
        <CommonCard>
          <div style={{ fontSize: 13.5, fontWeight: 700, color: 'var(--fc-danger)' }}>
            确定要永久删除「{accountTitle(account)}」吗？
          </div>
          <div style={{ display: 'flex', gap: 10 }}>
            <button
              type='button'
              className='fc-btn'
              style={{ flex: 1 }}
              onClick={() => setConfirmDelete(false)}
            >
              取消
            </button>
            <button
              type='button'
              className='fc-btn is-danger'
              style={{ flex: 1 }}
              disabled={Boolean(busyAction)}
              onClick={() =>
                void runAction('delete', async () => {
                  await deleteAccount(account.id)
                  store.toast('账号已删除', 'success')
                  onClose()
                })
              }
            >
              确认删除
            </button>
          </div>
        </CommonCard>
      )}
    </BottomSheet>
  )
}
