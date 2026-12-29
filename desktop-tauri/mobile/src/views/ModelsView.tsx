import { useCallback, useEffect, useMemo, useState } from 'react'
import {
  refreshModelsCatalog,
  saveCustomProviderModels,
  setModelEnabled,
  type CustomProviderRecord,
  type ManageModel,
  type ManageView,
} from '../core/api'
import { copyText, providerDisplayName } from '../core/format'
import { t } from '../core/i18n'
import {
  fingerprintVerdictMeta,
  isFingerprintStale,
  isNonChatModel,
  loadPersistedFingerprints,
  useFingerprintBankBuiltAt,
  useLastFingerprint,
} from '../core/model-fingerprint'
import { formatUnitPrice, isExplicitFreePrice, pricingSourceLabel, usePricingDisplay } from '../core/pricing'
import {
  getCachedModels,
  isModelsCacheFresh,
  loadCachedModels,
  subscribePageCache,
  updateCachedModels,
} from '../core/page-cache'
import { serverIdentity } from '../core/servers'
import { store, useStore } from '../core/store'
import {
  CommonCard,
  CommonScaffold,
  CommonSwitch,
  EmptyBlock,
  RecordCard,
  SearchField,
  TonalChip,
  TonalIconButton,
} from '../ui/components'
import { GlyphIcon, ProviderAvatar } from '../ui/icons'

const PAGE_SIZE = 50

function isCustomProviderId(id?: string): boolean {
  return typeof id === 'string' && id.startsWith('custom-')
}

function buildCustomManageModels(providers: CustomProviderRecord[]): ManageModel[] {
  const result: ManageModel[] = []
  for (const cp of providers) {
    if (!isCustomProviderId(cp?.id)) continue
    const label = cp.name || cp.id
    const rawMappings = Array.isArray(cp.mappings) ? cp.mappings : []
    const rawModels = Array.isArray(cp.models) ? cp.models : []
    for (const item of rawModels) {
      const id = String(item?.id ?? '').trim()
      if (!id) continue
      const normId = id.toLowerCase()
      const aliases = rawMappings
        .filter(m => {
          const alias = String(m?.alias ?? '').trim()
          const target = String(m?.target ?? '').trim()
          return alias && target.toLowerCase() === normId && alias !== id
        })
        .map(m => String(m.alias).trim())
      result.push({
        id,
        name: id,
        provider: cp.id,
        providerLabel: label,
        enabled: item.enabled !== false,
        aliases,
        kind: item.kind,
        supports_image_generation: item.supports_image_generation,
        supports_image_editing: item.supports_image_editing,
        supports_embeddings: item.supports_embeddings,
        supports_rerank: item.supports_rerank,
        supports_decisions: item.supports_decisions,
        reasoningLevels: item.reasoningLevels ?? null,
        pricing: item.pricing ?? null,
      })
    }
  }
  return result
}

function ModelFingerprintBadge({
  model,
  onOpen,
}: {
  model: ManageModel
  onOpen: () => void
}) {
  const modelId = model.id || model.name || ''
  const provider = model.provider || ''
  const badge = useLastFingerprint(provider, modelId)
  const bankBuiltAt = useFingerprintBankBuiltAt()
  if (!badge) return null
  const meta = fingerprintVerdictMeta(badge.verdict)
  const stale = isFingerprintStale(badge, bankBuiltAt)
  const prob = typeof badge.probability === 'number' ? ` ${Math.round(badge.probability * 100)}%` : ''
  return (
    <button
      type='button'
      className='fc-fp-chip-btn'
      title={
        stale
          ? t('指纹参考库已更新，当前仍保留旧标记，可按需重新探测以刷新。')
          : (badge.summary || meta.label)
      }
      onClick={onOpen}
    >
      <TonalChip tone={meta.tone}>
        {meta.label}{prob}{stale ? ' *' : ''}
      </TonalChip>
    </button>
  )
}

export function ModelsView({ active = true }: { active?: boolean }) {
  const { server, refreshSeq, navTabs } = useStore()
  const pricing = usePricingDisplay()
  const [manage, setManage] = useState<ManageView | null>(() => getCachedModels()?.manage ?? null)
  const [customProviders, setCustomProviders] = useState<CustomProviderRecord[]>(
    () => getCachedModels()?.customProviders ?? [],
  )
  const [loading, setLoading] = useState(() => !getCachedModels() && Boolean(server?.base))
  const [keyword, setKeyword] = useState('')
  const [refreshing, setRefreshing] = useState(false)
  const [visibleLimit, setVisibleLimit] = useState(PAGE_SIZE)

  useEffect(() => {
    return subscribePageCache(() => {
      const cached = getCachedModels()
      if (cached) {
        setManage(cached.manage)
        setCustomProviders(cached.customProviders)
      }
    })
  }, [])

  const loadModels = useCallback(async (force = false) => {
    const id = serverIdentity()
    if (!server?.base) {
      setLoading(false)
      return
    }
    const cached = getCachedModels()
    if (cached) {
      setManage(cached.manage)
      setCustomProviders(cached.customProviders)
    }
    if (!force && isModelsCacheFresh()) {
      setLoading(false)
      return
    }
    setLoading(true)
    try {
      const bundle = await loadCachedModels({ force })
      void loadPersistedFingerprints(force)
      if (serverIdentity() !== id) return
      setManage(bundle.manage)
      setCustomProviders(bundle.customProviders)
    } catch {
      /* ignore */
    } finally {
      if (serverIdentity() === id) setLoading(false)
    }
  }, [server?.base])

  useEffect(() => {
    if (!active || !server?.base) return
    void loadModels(false)
  }, [active, refreshSeq, server?.base, loadModels])

  const models = useMemo(
    () => [...(manage?.models || []), ...buildCustomManageModels(customProviders)],
    [manage?.models, customProviders],
  )

  const filteredModels = useMemo(() => {
    const q = keyword.trim().toLowerCase()
    if (!q) return models
    return models.filter(m => {
      const id = (m.id || m.name || '').toLowerCase()
      const prov = providerDisplayName(m.provider, m.providerLabel).toLowerCase()
      const aliases = (m.aliases || []).join(' ').toLowerCase()
      return id.includes(q) || prov.includes(q) || aliases.includes(q)
    })
  }, [models, keyword])

  useEffect(() => {
    setVisibleLimit(PAGE_SIZE)
  }, [keyword])

  const shownModels = useMemo(() => filteredModels.slice(0, visibleLimit), [filteredModels, visibleLimit])
  const hasMoreModels = shownModels.length < filteredModels.length

  const handleRefreshCatalog = async () => {
    if (refreshing) return
    setRefreshing(true)
    try {
      await refreshModelsCatalog()
      store.toast(t('模型目录已刷新'), 'success')
      await loadModels(true)
      void store.refresh(true)
    } catch (err) {
      store.toast(err instanceof Error ? err.message : t('刷新目录失败'), 'danger')
    } finally {
      setRefreshing(false)
    }
  }

  const handleToggleModel = async (m: ManageModel, next: boolean) => {
    const id = m.id || m.name || ''
    const provider = m.provider || ''
    if (!id) return
    if (isCustomProviderId(provider)) {
      const targetProvider = customProviders.find(cp => cp.id === provider)
      if (!targetProvider) return
      const nextModels = (targetProvider.models || []).map(item => {
        const itemId = String(item.id || '').trim()
        const updatedEnabled = itemId.toLowerCase() === id.toLowerCase() ? next : item.enabled !== false
        const row: {
          id: string
          enabled: boolean
          reasoning: string
          protocol?: string
          imagesEditStyle?: string
          capabilities?: Record<string, unknown>
        } = {
          id: itemId,
          enabled: updatedEnabled,
          reasoning: typeof item.reasoning === 'string' ? item.reasoning : '',
        }
        if (item.protocol) row.protocol = item.protocol
        if (item.imagesEditStyle) row.imagesEditStyle = item.imagesEditStyle
        if (item.capabilities && Object.keys(item.capabilities).length > 0) {
          row.capabilities = item.capabilities
        }
        return row
      })
      const nextMappings = (targetProvider.mappings || [])
        .map(item => ({
          alias: String(item.alias || '').trim(),
          target: String(item.target || '').trim(),
          enabled: item.enabled !== false,
          reasoning: typeof item.reasoning === 'string' ? item.reasoning : '',
        }))
        .filter(item => item.alias && item.target && !(item.alias === id && item.target.toLowerCase() === id.toLowerCase()))

      setCustomProviders(prev =>
        prev.map(cp =>
          cp.id === provider
            ? {
                ...cp,
                models: (cp.models || []).map(item =>
                  String(item.id || '').trim().toLowerCase() === id.toLowerCase()
                    ? { ...item, enabled: next }
                    : item,
                ),
              }
            : cp,
        ),
      )
      try {
        const res = await saveCustomProviderModels({
          providerId: provider,
          models: nextModels,
          mappings: nextMappings,
        })
        if (res?.provider) {
          setCustomProviders(prev => {
            const nextList = prev.map(cp => (cp.id === provider ? res.provider! : cp))
            updateCachedModels({ customProviders: nextList })
            return nextList
          })
        }
        store.toast(next ? t('已启用模型 {id}', { id }) : t('已停用模型 {id}', { id }), 'success')
      } catch (err) {
        store.toast(err instanceof Error ? err.message : t('修改模型状态失败'), 'danger')
        void loadModels(true)
      }
      return
    }
    setManage(prev =>
      prev
        ? {
            ...prev,
            models: (prev.models || []).map(item =>
              item.id === m.id && item.provider === m.provider ? { ...item, enabled: next } : item,
            ),
          }
        : prev,
    )
    try {
      const updated = await setModelEnabled({ id, provider, enabled: next })
      if (updated && typeof updated === 'object' && 'models' in updated) {
        const nextManage = updated as ManageView
        setManage(nextManage)
        updateCachedModels({ manage: nextManage })
      }
      store.toast(next ? t('已启用模型 {id}', { id }) : t('已停用模型 {id}', { id }), 'success')
    } catch (err) {
      store.toast(err instanceof Error ? err.message : t('修改模型状态失败'), 'danger')
      void loadModels(true)
    }
  }

  const stickyHeader = (
    <>
      <SearchField
        value={keyword}
        onChange={setKeyword}
        placeholder={t('搜索模型 ID、别名或提供商…')}
      />
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 8,
          padding: '0 4px',
          fontSize: 12.5,
          color: 'var(--fc-text-secondary)',
        }}
      >
        <span>{t('共 {n} 个模型', { n: filteredModels.length })}</span>
        <div style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
          {filteredModels.some(m => !isNonChatModel(m)) ? (
            <button
              type='button'
              style={{
                display: 'inline-flex',
                alignItems: 'center',
                gap: 4,
                border: 'none',
                background: 'transparent',
                color: 'var(--fc-primary)',
                fontWeight: 600,
                cursor: 'pointer',
                padding: 0,
              }}
              onClick={() => store.openSheet({ kind: 'model-batch-fingerprint', models: filteredModels })}
            >
              <GlyphIcon name='fingerprint' size={14} />
              <span>{t('批量指纹')}</span>
            </button>
          ) : null}
          <button
            type='button'
            style={{
              border: 'none',
              background: 'transparent',
              color: 'var(--fc-primary)',
              fontWeight: 600,
              cursor: 'pointer',
              padding: 0,
            }}
            onClick={() => store.openSheet({ kind: 'model-mappings' })}
          >
            {t('别名映射 ({n})', { n: manage?.mappings?.length || 0 })} →
          </button>
        </div>
      </div>
    </>
  )

  return (
    <CommonScaffold
      title={t('模型')}
      onBack={navTabs.includes('models') ? undefined : () => store.returnFromSubPage()}
      stickyHeader={stickyHeader}
      actions={
        <>
          <TonalIconButton
            icon='dollar'
            label={t('计价')}
            onClick={() => store.openSheet({ kind: 'pricing' })}
          />
          <TonalIconButton
            icon='route'
            label={t('映射')}
            onClick={() => store.openSheet({ kind: 'model-mappings' })}
          />
          <TonalIconButton
            icon='refresh'
            disabled={refreshing}
            spinning={refreshing || loading}
            onClick={handleRefreshCatalog}
            title={t('刷新模型目录')}
          />
        </>
      }
    >
      {!manage && loading ? (
        <CommonCard>
          <div className='fc-inline-loading'>
            <span className='fc-inline-spinner' aria-hidden='true' />
            <span>{t('正在加载模型列表…')}</span>
          </div>
        </CommonCard>
      ) : filteredModels.length === 0 ? (
        <EmptyBlock
          icon='cube'
          title={models.length === 0 ? t('暂无可管理模型') : t('没有找到匹配的模型')}
          description={t('请确认已添加账号并点击右上角刷新目录')}
        />
      ) : (
        <>
          {shownModels.map((m, idx) => {
          const id = m.id || m.name || `model-${idx}`
          const enabled = m.enabled !== false
          const p = m.pricing
          const eff = p?.effective || p?.base
          const srcCurrency = eff?.currency || p?.currency || 'usd'
          const priceText =
            p?.priced && eff
              ? isExplicitFreePrice(p)
                ? t('免费')
                : `${formatUnitPrice(eff.input, pricing.currency, pricing.exchangeRate, srcCurrency)} / ${formatUnitPrice(eff.output, pricing.currency, pricing.exchangeRate, srcCurrency)}`
              : t('未定价')
          const sourceText = p?.priced ? pricingSourceLabel(p.source) : null
          return (
            <RecordCard key={`${m.provider || 'p'}-${id}-${idx}`}>
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: 10, minWidth: 0, flex: 1 }}>
                  <ProviderAvatar provider={m.provider} label={m.providerLabel} size={34} />
                  <div style={{ minWidth: 0, flex: 1 }}>
                    <div
                      className='fc-mono'
                      style={{
                        fontSize: 13.5,
                        fontWeight: 700,
                        overflow: 'hidden',
                        textOverflow: 'ellipsis',
                        whiteSpace: 'nowrap',
                      }}
                    >
                      {id}
                    </div>
                    <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
                      {providerDisplayName(m.provider, m.providerLabel)}
                      {m.aliases?.length ? ` · ${t('别名')} ${m.aliases.join(', ')}` : ''}
                    </div>
                  </div>
                </div>
                <CommonSwitch checked={enabled} onChange={next => void handleToggleModel(m, next)} />
              </div>

              <div
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 8,
                  flexWrap: 'wrap',
                }}
              >
                <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                  <button
                    type='button'
                    className='fc-btn is-sm is-pill'
                    style={{ background: p?.priced ? 'var(--fc-inset)' : 'transparent' }}
                    title={sourceText ? `${sourceText} · ${priceText}/M` : t('设置模型计价')}
                    onClick={() =>
                      store.openSheet({
                        kind: 'pricing',
                        provider: m.provider || '',
                        model: id,
                        pricing: p || null,
                      })
                    }
                  >
                    <GlyphIcon name='dollar' size={13} />
                    <span className='fc-mono'>{priceText}</span>
                    {p?.inPeak ? <span>{t('Peak')}</span> : null}
                  </button>
                  {m.supports_image_generation ? <TonalChip tone='primary'>{t('生图')}</TonalChip> : null}
                  {!m.supports_image_generation && m.supports_image_editing ? <TonalChip tone='primary'>{t('改图')}</TonalChip> : null}
                  {m.supports_embeddings || m.kind === 'embedding' ? <TonalChip tone='primary'>{t('嵌入')}</TonalChip> : null}
                  {m.supports_rerank || m.kind === 'rerank' ? <TonalChip tone='primary'>{t('重排')}</TonalChip> : null}
                  {m.supports_decisions || m.kind === 'decision' ? <TonalChip tone='primary'>{t('决策')}</TonalChip> : null}
                  {m.kind === 'speech' ? <TonalChip tone='primary'>{t('语音')}</TonalChip> : null}
                  {m.kind === 'transcription' ? <TonalChip tone='primary'>{t('转写')}</TonalChip> : null}
                  {!isNonChatModel(m) ? (
                    <ModelFingerprintBadge
                      model={m}
                      onOpen={() => store.openSheet({ kind: 'model-test', model: m, initialMode: 'fingerprint' })}
                    />
                  ) : null}
                </div>
                <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                  <button
                    type='button'
                    className='fc-btn is-sm is-pill'
                    onClick={async () => {
                      const ok = await copyText(id)
                      store.toast(ok ? t('已复制模型 ID') : t('复制失败'), ok ? 'success' : 'danger')
                    }}
                  >
                    <GlyphIcon name='copy' size={13} />
                    <span>{t('复制')}</span>
                  </button>
                  {!isNonChatModel(m) ? (
                    <button
                      type='button'
                      className='fc-btn is-sm is-pill'
                      onClick={() => store.openSheet({ kind: 'model-test', model: m, initialMode: 'fingerprint' })}
                    >
                      <GlyphIcon name='fingerprint' size={13} />
                      <span>{t('指纹')}</span>
                    </button>
                  ) : null}
                  <button
                    type='button'
                    className='fc-btn is-tonal is-sm is-pill'
                    onClick={() => store.openSheet({ kind: 'model-test', model: m, initialMode: 'connectivity' })}
                  >
                    <GlyphIcon name='bolt' size={13} />
                    <span>{t('测试')}</span>
                  </button>
                </div>
              </div>
            </RecordCard>
          )
        })}
          {hasMoreModels ? (
            <button
              type='button'
              className='fc-btn is-sm'
              style={{ width: '100%' }}
              onClick={() => setVisibleLimit(n => n + PAGE_SIZE)}
            >
              {t('加载更多（已显示 {shown} / {total}）', { shown: shownModels.length, total: filteredModels.length })}
            </button>
          ) : null}
        </>
      )}
    </CommonScaffold>
  )
}
