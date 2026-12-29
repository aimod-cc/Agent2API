import { useEffect, useMemo, useRef, useState } from 'react'
import { cloneKey, deleteKey, updateKey, type GatewayKey } from '../core/api'
import { copyText, providerDisplayName } from '../core/format'
import { t } from '../core/i18n'
import { isKeysCacheFresh, loadCachedKeys } from '../core/page-cache'
import { serverIdentity } from '../core/servers'
import { store, useStore } from '../core/store'
import {
  DEFAULT_KEY_LIST_FILTERS,
  computeKeyFilterCounts,
  countExtraKeyFilters,
  hasActiveKeyFilters,
  isKeyActiveConcurrent,
  isKeyExpiredAt,
  isKeyExpiringSoonAt,
  isKeyUsageExceeded,
  isKeyUsageNearLimit,
  matchesKeyFilters,
  type KeyListFilters,
} from '../../../ui-shared/keys-filter'
import {
  BottomSheet,
  CommonCard,
  CommonScaffold,
  CommonSwitch,
  EmptyBlock,
  RecordCard,
  SearchField,
  TonalChip,
  TonalIconButton,
} from '../ui/components'
import { GlyphIcon } from '../ui/icons'
import { PERIOD_KEYS, formatCompactNum, formatMetricShort, periodShort } from './KeyUsageLimitCard'
import { KeysFilterSheet } from './KeysFilterSheet'

type ConfirmAction = {
  kind: 'delete' | 'clone'
  item: GatewayKey
}

export function KeysView({ active = true }: { active?: boolean }) {
  const { server, refreshSeq, navTabs, keysData } = useStore()
  const [loading, setLoading] = useState(() => !keysData && Boolean(server?.base))
  const [loadError, setLoadError] = useState('')
  const [revealedIds, setRevealedIds] = useState<Record<string, boolean>>({})
  const [keyword, setKeyword] = useState('')
  const [filters, setFilters] = useState<KeyListFilters>(DEFAULT_KEY_LIST_FILTERS)
  const [filterOpen, setFilterOpen] = useState(false)
  const [busyKeyId, setBusyKeyId] = useState<string | null>(null)
  const [busyAction, setBusyAction] = useState<'toggle' | 'clone' | 'delete' | null>(null)
  const [confirmAction, setConfirmAction] = useState<ConfirmAction | null>(null)
  const loadSeqRef = useRef(0)

  const abortPendingLoad = (resetLoading = false) => {
    loadSeqRef.current += 1
    if (resetLoading) setLoading(false)
  }

  const loadKeys = async (force = false) => {
    const seq = ++loadSeqRef.current
    const id = serverIdentity()
    if (!server?.base) {
      setLoading(false)
      return
    }
    if (!force && isKeysCacheFresh()) {
      setLoading(false)
      setLoadError('')
      return
    }
    setLoading(true)
    setLoadError('')
    try {
      await loadCachedKeys({ force })
    } catch (err) {
      if (seq !== loadSeqRef.current || serverIdentity() !== id) return
      const msg = err instanceof Error ? err.message : t('加载 API Key 失败')
      setLoadError(msg)
      if (store.getState().keysData) {
        store.toast(msg, 'danger')
      }
    } finally {
      if (seq === loadSeqRef.current && serverIdentity() === id) {
        setLoading(false)
      }
    }
  }

  useEffect(() => {
    if (!active || !server?.base) return
    void loadKeys(false)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, refreshSeq, server?.base])

  const allKeys = keysData?.keys || []
  const accountLabelMap = useMemo(() => {
    const map = new Map<string, string>()
    for (const acc of keysData?.accounts || []) {
      const prov = providerDisplayName(acc.provider, acc.providerLabel)
      map.set(acc.id, `${prov} ${acc.name || acc.id}`)
    }
    return map
  }, [keysData?.accounts])

  const groupLabelMap = useMemo(() => {
    const map = new Map<string, string>()
    for (const grp of keysData?.routingGroups || []) {
      map.set(grp.id, `${grp.name} ${grp.model}`)
    }
    return map
  }, [keysData?.routingGroups])

  const queryMatched = useMemo(() => {
    const q = keyword.trim().toLowerCase()
    if (!q) return allKeys
    return allKeys.filter(k => {
      const providers = (k.allowedProviders || []).map(p => `${p} ${providerDisplayName(p)}`)
      const accounts = (k.allowedAccounts || []).map(id => accountLabelMap.get(id) || id)
      const groups = (k.allowedRoutingGroups || []).map(id => groupLabelMap.get(id) || id)
      const models = k.allowedModels || []
      const hay = [k.name, k.masked, k.key, ...providers, ...accounts, ...groups, ...models]
        .filter(Boolean)
        .join(' ')
        .toLowerCase()
      return hay.includes(q)
    })
  }, [allKeys, keyword, accountLabelMap, groupLabelMap])

  const filterNow = useMemo(() => Date.now(), [keysData, filters, keyword])
  const filterCounts = useMemo(
    () => computeKeyFilterCounts(queryMatched, filters, filterNow),
    [queryMatched, filters, filterNow],
  )
  const filteredKeys = useMemo(
    () => queryMatched.filter(k => matchesKeyFilters(k, filters, filterNow)),
    [queryMatched, filters, filterNow],
  )
  const hasFilters = hasActiveKeyFilters(filters)
  const extraFilterCount = countExtraKeyFilters(filters)
  const hasFiltersOrQuery = hasFilters || Boolean(keyword.trim())

  const handleToggleKey = async (item: GatewayKey, next: boolean) => {
    if (!item.id || busyKeyId) return
    const id = serverIdentity()
    abortPendingLoad(true)
    setBusyKeyId(item.id)
    setBusyAction('toggle')
    try {
      const updated = await updateKey(item.id, { enabled: next })
      if (serverIdentity() !== id) return
      store.setKeysData(updated, { mutation: true })
      store.toast(next ? t('已启用 Key') : t('已停用 Key'), 'success')
    } catch (err) {
      store.toast(err instanceof Error ? err.message : t('更新 Key 失败'), 'danger')
    } finally {
      setBusyKeyId(null)
      setBusyAction(null)
    }
  }

  const handleConfirmAction = async () => {
    const targetId = confirmAction?.item.id
    if (!confirmAction || !targetId || busyKeyId) return
    const { kind } = confirmAction
    const id = serverIdentity()
    abortPendingLoad(true)
    setBusyKeyId(targetId)
    setBusyAction(kind)
    try {
      if (kind === 'delete') {
        const updated = await deleteKey(targetId)
        if (serverIdentity() !== id) return
        store.setKeysData(updated, { mutation: true })
        store.toast(t('已删除 Key'), 'success')
      } else {
        const updated = await cloneKey(targetId)
        if (serverIdentity() !== id) return
        store.setKeysData(updated, { mutation: true })
        const createdName = updated.created?.name?.trim()
        store.toast(
          createdName ? t('已克隆为「{name}」', { name: createdName }) : t('Key 已克隆'),
          'success',
        )
      }
      setConfirmAction(null)
    } catch (err) {
      store.toast(
        err instanceof Error
          ? err.message
          : kind === 'delete'
            ? t('删除 Key 失败')
            : t('克隆 Key 失败'),
        'danger',
      )
    } finally {
      setBusyKeyId(null)
      setBusyAction(null)
    }
  }

  const stickyHeader =
    allKeys.length > 0 ? (
      <>
        <SearchField
          value={keyword}
          onChange={setKeyword}
          placeholder={t('搜索名称、Key 尾号、提供商或模型…')}
        />
        <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
          <div className='fc-filter-bar' style={{ flex: 1, minWidth: 0 }}>
            <button
              type='button'
              className={`fc-filter-pill ${!hasFilters ? 'is-active' : ''}`}
              onClick={() => setFilters(DEFAULT_KEY_LIST_FILTERS)}
            >
              <span>{t('全部')}</span>
              <span style={{ opacity: 0.72 }}>{queryMatched.length}</span>
            </button>
            <button
              type='button'
              className={`fc-filter-pill ${filters.status === 'enabled' ? 'is-active' : ''}`}
              onClick={() =>
                setFilters(prev => ({
                  ...prev,
                  status: prev.status === 'enabled' ? 'all' : 'enabled',
                }))
              }
            >
              <span>{t('启用中')}</span>
              <span style={{ opacity: 0.72 }}>{filterCounts.status.enabled}</span>
            </button>
            <button
              type='button'
              className={`fc-filter-pill ${filters.status === 'disabled' ? 'is-active' : ''}`}
              onClick={() =>
                setFilters(prev => ({
                  ...prev,
                  status: prev.status === 'disabled' ? 'all' : 'disabled',
                }))
              }
            >
              <span>{t('已停用')}</span>
              <span style={{ opacity: 0.72 }}>{filterCounts.status.disabled}</span>
            </button>
            <button
              type='button'
              className={`fc-filter-pill ${filters.usage === 'exceeded' ? 'is-active' : ''}`}
              onClick={() =>
                setFilters(prev => ({
                  ...prev,
                  usage: prev.usage === 'exceeded' ? 'all' : 'exceeded',
                }))
              }
            >
              <span>{t('已达上限')}</span>
              <span style={{ opacity: 0.72 }}>{filterCounts.usage.exceeded}</span>
            </button>
            <button
              type='button'
              className={`fc-filter-pill ${filters.expiry === 'expired' ? 'is-active' : ''}`}
              onClick={() =>
                setFilters(prev => ({
                  ...prev,
                  expiry: prev.expiry === 'expired' ? 'all' : 'expired',
                }))
              }
            >
              <span>{t('已到期')}</span>
              <span style={{ opacity: 0.72 }}>{filterCounts.expiry.expired}</span>
            </button>
            <button
              type='button'
              className={`fc-filter-pill ${filters.expiry === 'expiring_soon' ? 'is-active' : ''}`}
              onClick={() =>
                setFilters(prev => ({
                  ...prev,
                  expiry: prev.expiry === 'expiring_soon' ? 'all' : 'expiring_soon',
                }))
              }
            >
              <span>{t('即将到期')}</span>
              <span style={{ opacity: 0.72 }}>{filterCounts.expiry.expiring_soon}</span>
            </button>
            <button
              type='button'
              className={`fc-filter-pill ${filters.concurrency === 'active' ? 'is-active' : ''}`}
              onClick={() =>
                setFilters(prev => ({
                  ...prev,
                  concurrency: prev.concurrency === 'active' ? 'all' : 'active',
                }))
              }
            >
              <span>{t('正在并发')}</span>
              <span style={{ opacity: 0.72 }}>{filterCounts.concurrency.active}</span>
            </button>
            <button
              type='button'
              className={`fc-filter-pill ${filters.restrictedOnly ? 'is-active' : ''}`}
              onClick={() =>
                setFilters(prev => ({
                  ...prev,
                  restrictedOnly: !prev.restrictedOnly,
                }))
              }
            >
              <span>{t('设有限制')}</span>
              <span style={{ opacity: 0.72 }}>{filterCounts.restrictedOnly}</span>
            </button>
          </div>
          <button
            type='button'
            className={`fc-filter-pill ${extraFilterCount > 0 ? 'is-active' : ''}`}
            style={{ flex: 'none' }}
            onClick={() => setFilterOpen(true)}
          >
            <GlyphIcon name='filter' size={14} />
            <span>{t('筛选')}</span>
            {extraFilterCount > 0 ? (
              <span className='fc-filter-badge'>{extraFilterCount}</span>
            ) : null}
          </button>
        </div>
      </>
    ) : undefined

  const initialLoading = !keysData && loading

  return (
    <CommonScaffold
      title={t('Key')}
      badge={
        <TonalChip tone='primary'>
          {initialLoading
            ? '…'
            : hasFiltersOrQuery
              ? `${filteredKeys.length}/${allKeys.length}`
              : allKeys.length}
        </TonalChip>
      }
      onBack={navTabs.includes('keys') ? undefined : () => store.returnFromSubPage()}
      stickyHeader={stickyHeader}
      actions={
        <>
          <TonalIconButton
            icon='refresh'
            title={t('刷新')}
            disabled={loading || Boolean(busyKeyId)}
            spinning={loading}
            onClick={() => void loadKeys(true)}
          />
          <TonalIconButton
            icon='plus'
            label={t('新建 Key')}
            primary
            onClick={() => store.openSheet({ kind: 'key-editor' })}
          />
        </>
      }
    >
      <CommonCard>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
          <div>
            <div style={{ fontSize: 14, fontWeight: 700 }}>{t('网关接口鉴权')}</div>
            <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
              {initialLoading
                ? t('正在读取鉴权配置…')
                : keysData?.authRequired
                  ? t('已开启鉴权，调用接口须携带已启用的 Key')
                  : t('当前未强制校验密钥，创建并启用后可分发给客户端')}
            </div>
          </div>
          <TonalChip tone={initialLoading ? 'neutral' : keysData?.authRequired ? 'success' : 'neutral'}>
            {initialLoading ? t('加载中…') : keysData?.authRequired ? t('需 Key') : t('开放')}
          </TonalChip>
        </div>
      </CommonCard>

      {initialLoading ? (
        <CommonCard>
          <div className='fc-inline-loading'>
            <span className='fc-inline-spinner' aria-hidden='true' />
            <span>{t('正在加载 API Key 列表…')}</span>
          </div>
        </CommonCard>
      ) : !keysData && loadError ? (
        <EmptyBlock
          icon='alert'
          title={t('加载 API Key 失败')}
          description={loadError}
          action={
            <button
              type='button'
              className='fc-btn is-primary is-pill'
              onClick={() => void loadKeys(true)}
            >
              <GlyphIcon name='refresh' size={16} />
              <span>{t('重试')}</span>
            </button>
          }
        />
      ) : filteredKeys.length === 0 ? (
        <EmptyBlock
          icon='key'
          title={allKeys.length === 0 ? t('还没有创建网关 API Key') : t('没有匹配的 Key')}
          description={
            allKeys.length === 0
              ? t('支持限制每把 Key 允许访问的提供商或模型范围')
              : t('可尝试调整筛选条件或清空关键词')
          }
          action={
            allKeys.length === 0 ? (
              <button
                type='button'
                className='fc-btn is-primary is-pill'
                onClick={() => store.openSheet({ kind: 'key-editor' })}
              >
                <GlyphIcon name='plus' size={16} />
                <span>{t('创建第一把 Key')}</span>
              </button>
            ) : hasFiltersOrQuery ? (
              <button
                type='button'
                className='fc-btn is-tonal is-pill'
                onClick={() => {
                  setFilters(DEFAULT_KEY_LIST_FILTERS)
                  setKeyword('')
                }}
              >
                <span>{t('重置筛选')}</span>
              </button>
            ) : null
          }
        />
      ) : (
        filteredKeys.map((item, idx) => {
          const id = item.id || `key-${idx}`
          const revealed = Boolean(revealedIds[id])
          const isBusy = Boolean(item.id && busyKeyId === item.id)
          const isCloning = isBusy && busyAction === 'clone'
          const isDeleting = isBusy && busyAction === 'delete'
          const secret = item.key || item.masked || ''
          const displaySecret = revealed
            ? secret
            : item.masked || (secret ? `${secret.slice(0, 6)}••••${secret.slice(-4)}` : '••••')
          const provList = item.allowedProviders || []
          const expired = isKeyExpiredAt(item, filterNow)
          const expiringSoon = !expired && isKeyExpiringSoonAt(item, filterNow)
          const nearLimit = isKeyUsageNearLimit(item)
          const activeConcurrent = isKeyActiveConcurrent(item)

          return (
            <RecordCard key={id}>
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
                <div style={{ minWidth: 0, flex: 1 }}>
                  <div style={{ fontSize: 15, fontWeight: 700 }}>{item.name || t('未命名 Key')}</div>
                  <div
                    className='fc-mono'
                    style={{
                      fontSize: 12,
                      color: 'var(--fc-text-secondary)',
                      marginTop: 2,
                      overflow: 'hidden',
                      textOverflow: 'ellipsis',
                      whiteSpace: 'nowrap',
                    }}
                  >
                    {displaySecret}
                  </div>
                </div>
                <CommonSwitch
                  checked={item.enabled !== false}
                  disabled={Boolean(busyKeyId)}
                  onChange={next => void handleToggleKey(item, next)}
                />
              </div>

              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap' }}>
                <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
                  {expired ? (
                    <TonalChip tone='danger'>{t('已过期')}</TonalChip>
                  ) : item.expiresAt ? (
                    <TonalChip tone={expiringSoon ? 'warning' : 'neutral'}>
                      {expiringSoon
                        ? t('即将到期 {date}', {
                            date: new Date(item.expiresAt).toLocaleString([], {
                              month: '2-digit',
                              day: '2-digit',
                              hour: '2-digit',
                              minute: '2-digit',
                            }),
                          })
                        : t('到期 {date}', {
                            date: new Date(item.expiresAt).toLocaleString([], {
                              month: '2-digit',
                              day: '2-digit',
                              hour: '2-digit',
                              minute: '2-digit',
                            }),
                          })}
                    </TonalChip>
                  ) : null}
                  {provList.length > 0 ? (
                    <TonalChip tone={item.providerListMode === 'deny' ? 'danger' : 'primary'}>
                      {item.providerListMode === 'deny' ? `${t('排除')} ` : ''}
                      {provList.slice(0, 2).map(p => providerDisplayName(p)).join('、')}
                      {provList.length > 2 ? ` +${provList.length - 2}` : ''}
                    </TonalChip>
                  ) : (
                    <TonalChip>{t('全提供商可用')}</TonalChip>
                  )}
                  {(item.allowedRoutingGroups?.length || 0) > 0 ? (
                    <TonalChip tone={item.routingGroupListMode === 'deny' ? 'danger' : 'primary'}>
                      {item.routingGroupListMode === 'deny'
                        ? t('排除 {n} 路由组', { n: item.allowedRoutingGroups?.length || 0 })
                        : t('限 {n} 路由组', { n: item.allowedRoutingGroups?.length || 0 })}
                    </TonalChip>
                  ) : null}
                  {(item.allowedAccounts?.length || 0) > 0 ? (
                    <TonalChip tone={item.accountListMode === 'deny' ? 'danger' : 'primary'}>
                      {item.accountListMode === 'deny'
                        ? t('排除 {n} 账号', { n: item.allowedAccounts?.length || 0 })
                        : t('限 {n} 账号', { n: item.allowedAccounts?.length || 0 })}
                    </TonalChip>
                  ) : null}
                  {(item.allowedModels?.length || 0) > 0 ? (
                    <TonalChip tone={item.modelListMode === 'deny' ? 'danger' : 'neutral'}>
                      {item.modelListMode === 'deny'
                        ? t('排除 {n} 模型', { n: item.allowedModels?.length || 0 })
                        : t('限 {n} 模型', { n: item.allowedModels?.length || 0 })}
                    </TonalChip>
                  ) : null}
                  {item.maxConcurrent && item.maxConcurrent > 0 ? (
                    <TonalChip
                      tone={
                        item.enabled !== false && (item.inFlight ?? 0) >= item.maxConcurrent
                          ? 'warning'
                          : activeConcurrent
                            ? 'primary'
                            : 'neutral'
                      }
                    >
                      {t('并发 {cur}/{max}', {
                        cur: item.enabled !== false ? Math.max(0, item.inFlight ?? 0) : 0,
                        max: item.maxConcurrent,
                      })}
                    </TonalChip>
                  ) : activeConcurrent ? (
                    <TonalChip tone='primary'>
                      {t('运行中 {cur} 并发', { cur: Math.max(0, item.inFlight ?? 0) })}
                    </TonalChip>
                  ) : null}
                  {isKeyUsageExceeded(item) ? (
                    <TonalChip tone='danger'>{t('已达上限')}</TonalChip>
                  ) : nearLimit ? (
                    <TonalChip tone='warning'>{t('即将超限')}</TonalChip>
                  ) : null}
                  {item.usageLimit ? (
                    PERIOD_KEYS.filter(period => Boolean(item.usageLimit?.[period])).map(period => {
                      const cap = item.usageLimit?.[period] as number
                      const used = item.usage
                        ? item.usageLimit?.metric === 'tokens'
                          ? item.usage[period].tokens
                          : item.usage[period].requests
                        : 0
                      const hit = used >= cap
                      return (
                        <TonalChip key={period} tone={hit ? 'danger' : 'neutral'}>
                          {`${periodShort(period)} ${formatMetricShort(item.usageLimit!.metric, used)} / ${formatMetricShort(item.usageLimit!.metric, cap)}`}
                        </TonalChip>
                      )
                    })
                  ) : item.usage && (item.usage.total.tokens > 0 || item.usage.total.requests > 0) ? (
                    <TonalChip tone='neutral'>
                      {t('已用 {tokens} · {requests} 次', {
                        tokens: formatCompactNum(item.usage.total.tokens),
                        requests: Math.max(0, Math.round(item.usage.total.requests)).toLocaleString('en-US'),
                      })}
                    </TonalChip>
                  ) : null}
                  {item.usage && (item.usage.daily.tokens > 0 || item.usage.daily.requests > 0) ? (
                    <TonalChip tone='neutral'>
                      {t('今日 {tokens} tokens · {requests} 次', {
                        tokens: formatCompactNum(item.usage.daily.tokens),
                        requests: Math.max(0, Math.round(item.usage.daily.requests)).toLocaleString('en-US'),
                      })}
                    </TonalChip>
                  ) : null}
                </div>

                <div
                  style={{
                    display: 'flex',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                    gap: 8,
                    flexWrap: 'wrap',
                    width: '100%',
                    paddingTop: 4,
                  }}
                >
                  <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
                    {item.key ? (
                      <button
                        type='button'
                        className='fc-btn is-sm is-pill'
                        onClick={() => setRevealedIds(prev => ({ ...prev, [id]: !revealed }))}
                        aria-label={revealed ? t('隐藏密钥') : t('显示密钥')}
                      >
                        <GlyphIcon name={revealed ? 'eye-off' : 'eye'} size={14} />
                      </button>
                    ) : null}
                    {item.key ? (
                      <button
                        type='button'
                        className='fc-btn is-tonal is-sm is-pill'
                        onClick={async () => {
                          const ok = await copyText(item.key || '')
                          store.toast(ok ? t('已复制 API Key') : t('复制失败'), ok ? 'success' : 'danger')
                        }}
                      >
                        <GlyphIcon name='copy' size={13} />
                        <span>{t('复制')}</span>
                      </button>
                    ) : null}
                  </div>
                  <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
                    <button
                      type='button'
                      className='fc-btn is-sm is-pill'
                      disabled={Boolean(busyKeyId)}
                      onClick={() => setConfirmAction({ kind: 'clone', item })}
                      aria-label={t('克隆')}
                    >
                      <span>{isCloning ? t('克隆中…') : t('克隆')}</span>
                    </button>
                    <button
                      type='button'
                      className='fc-btn is-sm is-pill'
                      disabled={Boolean(busyKeyId)}
                      onClick={() => store.openSheet({ kind: 'key-editor', item })}
                      aria-label={t('编辑')}
                    >
                      <GlyphIcon name='edit' size={14} />
                    </button>
                    <button
                      type='button'
                      className='fc-btn is-danger is-sm is-pill'
                      disabled={Boolean(busyKeyId)}
                      onClick={() => setConfirmAction({ kind: 'delete', item })}
                      aria-label={t('删除')}
                    >
                      {isDeleting ? (
                        <span className='fc-conn-spinner' aria-hidden='true' />
                      ) : (
                        <GlyphIcon name='trash' size={14} />
                      )}
                    </button>
                  </div>
                </div>
              </div>
            </RecordCard>
          )
        })
      )}

      <KeysFilterSheet
        open={filterOpen}
        filters={filters}
        counts={filterCounts}
        onChange={setFilters}
        onReset={() => setFilters(DEFAULT_KEY_LIST_FILTERS)}
        onClose={() => setFilterOpen(false)}
      />

      <BottomSheet
        open={Boolean(confirmAction)}
        title={confirmAction?.kind === 'delete' ? t('删除 API Key') : t('克隆 API Key')}
        onClose={() => {
          if (!busyAction) setConfirmAction(null)
        }}
        footer={
          <div style={{ display: 'flex', gap: 10 }}>
            <button
              type='button'
              className='fc-btn'
              style={{ flex: 1 }}
              disabled={Boolean(busyAction)}
              onClick={() => setConfirmAction(null)}
            >
              {t('取消')}
            </button>
            <button
              type='button'
              className={`fc-btn ${confirmAction?.kind === 'delete' ? 'is-danger' : 'is-primary'}`}
              style={{ flex: 1 }}
              disabled={Boolean(busyAction)}
              onClick={() => void handleConfirmAction()}
            >
              {confirmAction?.kind === 'delete'
                ? busyAction === 'delete'
                  ? t('删除中…')
                  : t('确认删除')
                : busyAction === 'clone'
                  ? t('克隆中…')
                  : t('确认克隆')}
            </button>
          </div>
        }
      >
        {confirmAction ? (
          <CommonCard>
            <div
              style={{
                fontSize: 14,
                fontWeight: 700,
                color: confirmAction.kind === 'delete' ? 'var(--fc-danger)' : 'var(--fc-text)',
              }}
            >
              {confirmAction.kind === 'delete'
                ? t('确定要删除「{name}」吗？', { name: confirmAction.item.name || t('未命名 Key') })
                : t('确定要克隆「{name}」吗？', { name: confirmAction.item.name || t('未命名 Key') })}
            </div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', lineHeight: 1.55 }}>
              {confirmAction.kind === 'delete'
                ? t('删除后无法恢复，使用该密钥的客户端将立即失去访问权限。')
                : t('将复制当前 Key 的权限、限额与范围配置，并生成一把新的密钥。')}
            </div>
          </CommonCard>
        ) : null}
      </BottomSheet>
    </CommonScaffold>
  )
}
