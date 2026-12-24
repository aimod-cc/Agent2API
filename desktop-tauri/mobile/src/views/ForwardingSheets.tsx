import { useEffect, useMemo, useRef, useState } from 'react'
import {
  createKey,
  fetchKeys,
  fetchManageModels,
  fetchModelApiKeys,
  removeModelMapping,
  resetKeyUsage,
  saveModelMapping,
  testModelOnline,
  updateKey,
  type GatewayKey,
  type ManageMapping,
  type ManageModel,
  type ModelTestResponse,
  type ProviderSummary,
} from '../core/api'
import { KeyUsageLimitCard, mobileDraftFromLimit, parseMobileUsageDraft } from './KeyUsageLimitCard'
import {
  DEFAULT_MOBILE_IMAGE_EDIT_PROMPT,
  DEFAULT_MOBILE_IMAGE_GENERATE_PROMPT,
  ModelTestImageParams,
  ModelTestImageResults,
} from './ModelTestImageView'
import { formatDuration, providerDisplayName } from '../core/format'
import { serverIdentity } from '../core/servers'
import { store } from '../core/store'
import {
  BottomSheet,
  CommonCard,
  ConnectedButtonGroup,
  EmptyBlock,
  RecordCard,
  SearchField,
  SectionHeader,
  TonalChip,
} from '../ui/components'
import { GlyphIcon, ProviderAvatar } from '../ui/icons'
import { PickerSheet, PickerTrigger, type PickerOption } from '../ui/pickers'
import { modelApiKeyAllowsTest, modelApiKeyLabel } from '../../../ui-shared/model-api-key'
import { useModelApiKeys } from '../../../ui-shared/use-model-api-keys'
import { useRememberedModelApiKey } from '../../../ui-shared/model-api-key-memory'

type ProtocolType =
  | 'chat_completions'
  | 'responses'
  | 'anthropic'
  | 'gemini'
  | 'images_generations'
  | 'images_edits'
  | 'embeddings'
  | 'rerank'
  | 'decisions'
  | 'systemone'

const PROTOCOL_OPTIONS: ReadonlyArray<{ id: ProtocolType; label: string }> = [
  { id: 'chat_completions', label: 'OpenAI Chat' },
  { id: 'responses', label: 'Responses' },
  { id: 'anthropic', label: 'Anthropic' },
  { id: 'gemini', label: 'Gemini' },
]

const EMBEDDING_PROTOCOL_OPTIONS: ReadonlyArray<{ id: ProtocolType; label: string }> = [
  { id: 'embeddings', label: 'Embeddings' },
]

const RERANK_PROTOCOL_OPTIONS: ReadonlyArray<{ id: ProtocolType; label: string }> = [
  { id: 'rerank', label: 'Rerank' },
]

const DECISION_PROTOCOL_OPTIONS: ReadonlyArray<{ id: ProtocolType; label: string }> = [
  { id: 'decisions', label: 'Decisions' },
  { id: 'systemone', label: 'System One' },
]

/* ─── 1. 在线模型测试抽屉 ────────────────────────────────── */

const getModelTestKeyScope = () => Promise.resolve(serverIdentity())

export function ModelTestSheet({
  model,
  onClose,
}: {
  model: ManageModel
  onClose: () => void
}) {
  const modelId = model.id || model.name || ''
  const provider = model.provider || ''
  const isImage = model.kind === 'image'
    || model.supports_image_generation === true
    || model.supports_image_editing === true
    || model.effectiveProtocol === 'images'
  const supportsImageGen = isImage && (
    model.supports_image_generation === true
    || (model.supports_image_generation !== false && model.supports_image_editing !== true)
  )
  const supportsImageEdit = isImage && model.supports_image_editing === true
  const imageUnavailable = isImage && !supportsImageGen && !supportsImageEdit
  const isEmbedding = model.kind === 'embedding' || model.supports_embeddings === true
  const isRerank = model.kind === 'rerank' || model.supports_rerank === true
  const isDecision = model.kind === 'decision' || model.supports_decisions === true
  const imageProtocolOptions: ReadonlyArray<{ id: ProtocolType; label: string }> = [
    ...(supportsImageGen ? [{ id: 'images_generations' as const, label: '图片生成' }] : []),
    ...(supportsImageEdit ? [{ id: 'images_edits' as const, label: '图片编辑' }] : []),
  ]
  const initialProtocol: ProtocolType = isImage
    ? (supportsImageGen ? 'images_generations' : 'images_edits')
    : isEmbedding ? 'embeddings' : isRerank ? 'rerank' : isDecision ? 'decisions' : 'chat_completions'
  const defaultPromptFor = (proto: ProtocolType): string => (
    proto === 'images_generations'
      ? DEFAULT_MOBILE_IMAGE_GENERATE_PROMPT
      : proto === 'images_edits'
        ? DEFAULT_MOBILE_IMAGE_EDIT_PROMPT
        : isEmbedding ? '你好' : isRerank ? '人工智能' : isDecision ? '订单破损，请尽快退款' : '你好，请用一句话回答1+1等于几？'
  )
  const [protocol, setProtocol] = useState<ProtocolType>(() => initialProtocol)
  const [prompt, setPrompt] = useState(() => defaultPromptFor(initialProtocol))
  const [imageSize, setImageSize] = useState('')
  const [refImages, setRefImages] = useState<string[]>([])
  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState<ModelTestResponse | null>(null)
  const [keyPickerOpen, setKeyPickerOpen] = useState(false)
  const isImageEdit = isImage && protocol === 'images_edits'
  const keyState = useModelApiKeys(() => fetchModelApiKeys())
  const {
    value: apiKeyId,
    ready: keySelectionReady,
    select: setApiKeyId,
  } = useRememberedModelApiKey('model-test', getModelTestKeyScope)
  const selectedKey = keyState.keys.find(key => key.id === apiKeyId)
  const selectedKeyAllowed = Boolean(selectedKey && modelApiKeyAllowsTest(selectedKey, modelId, provider))

  useEffect(() => {
    setProtocol(initialProtocol)
    setPrompt(defaultPromptFor(initialProtocol))
    setImageSize('')
    setRefImages([])
    setResult(null)
  }, [modelId, provider, initialProtocol])

  const handleProtocolChange = (next: ProtocolType) => {
    const prevDefault = defaultPromptFor(protocol)
    setProtocol(next)
    if (!prompt.trim() || prompt.trim() === prevDefault) {
      setPrompt(defaultPromptFor(next))
    }
  }

  const handleRunTest = async () => {
    if (!modelId || !provider || busy || imageUnavailable) return
    if (!selectedKey) {
      store.toast('请先选择一把可用的 API Key', 'danger')
      return
    }
    if (!selectedKeyAllowed) {
      store.toast('所选 API Key 无权调用此模型或提供商', 'danger')
      return
    }
    if (isImageEdit && !refImages.length) {
      store.toast('图片编辑需要至少选择 1 张参考图', 'danger')
      return
    }
    setBusy(true)
    setResult(null)
    try {
      const effectiveProtocol: ProtocolType = isImage
        ? (protocol === 'images_edits' && supportsImageEdit ? 'images_edits' : (supportsImageGen ? 'images_generations' : 'images_edits'))
        : isEmbedding
          ? 'embeddings'
          : isRerank
            ? 'rerank'
            : isDecision
              ? (protocol === 'systemone' ? 'systemone' : 'decisions')
              : protocol
      const res = await testModelOnline({
        provider,
        model: modelId,
        prompt: prompt.trim() || defaultPromptFor(effectiveProtocol),
        protocol: effectiveProtocol,
        ...(isImage && imageSize ? { size: imageSize } : {}),
        ...(effectiveProtocol === 'images_edits' ? { images: refImages } : {}),
      }, { apiKey: selectedKey.key })
      setResult(res)
    } catch (err) {
      setResult({
        ok: false,
        error: err instanceof Error ? err.message : '请求失败',
      })
    } finally {
      setBusy(false)
    }
  }

  const images = Array.isArray(result?.images) ? result.images : []
  const durationMs = result?.durationMs ?? result?.duration_ms
  const accountLabel = result?.accountName || result?.account_name || result?.accountId || result?.account_id
  const succeeded = Boolean(result && !result.error && (result.ok || result.success || result.reply || result.content || images.length > 0))
  const keyWarning = keyState.error
    ? keyState.error
    : !keyState.ready || !keySelectionReady
      ? '正在读取 API Key…'
      : !keyState.keys.length
        ? '没有可用的 API Key，请先在「网关 Key」页创建并启用'
        : !apiKeyId
          ? '请选择一把 API Key'
          : !selectedKey
            ? '所选 API Key 已不可用，请重新选择'
            : !selectedKeyAllowed
              ? '所选 API Key 无权调用此模型或提供商'
              : ''
  const keyWarningIsDanger = Boolean(keyState.error)
    || (keyState.ready && keySelectionReady && (!keyState.keys.length
      || (Boolean(apiKeyId) && !selectedKey)
      || Boolean(selectedKey && !selectedKeyAllowed)))
  const keyOptions: PickerOption[] = keyState.keys.map(key => ({
    value: key.id,
    label: modelApiKeyLabel(key),
    icon: 'key',
  }))

  return (
    <BottomSheet open title='在线模型连通测试' onClose={onClose}>
      <CommonCard>
        <div style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
          <ProviderAvatar provider={provider} label={model.providerLabel} size={42} />
          <div style={{ minWidth: 0, flex: 1 }}>
            <div
              className='fc-mono'
              style={{
                fontSize: 14.5,
                fontWeight: 700,
                overflow: 'hidden',
                textOverflow: 'ellipsis',
                whiteSpace: 'nowrap',
              }}
            >
              {modelId}
            </div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)' }}>
              {providerDisplayName(provider, model.providerLabel)}
            </div>
          </div>
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
            <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
              API Key
            </span>
            <button
              type='button'
              className='fc-btn is-sm is-pill'
              disabled={keyState.loading}
              onClick={() => { void keyState.refresh().catch(() => {}) }}
            >
              <GlyphIcon name='refresh' size={13} />
              <span>{keyState.loading ? '读取中…' : '刷新'}</span>
            </button>
          </div>
          <PickerTrigger
            valueLabel={
              selectedKey
                ? modelApiKeyLabel(selectedKey)
                : apiKeyId ? '所选 API Key 已不可用' : undefined
            }
            placeholder={
              !keySelectionReady || (!keyState.ready && !keyState.error)
                ? '正在读取 API Key…'
                : '选择 API Key…'
            }
            disabled={!keyState.ready || !keySelectionReady || keyState.loading || !keyState.keys.length}
            onClick={() => setKeyPickerOpen(true)}
            ariaLabel='选择 API Key'
          />
          <div
            style={{
              display: 'flex',
              flexDirection: 'column',
              gap: 2,
              fontSize: 11.5,
              color: 'var(--fc-text-secondary)',
              lineHeight: 1.5,
            }}
          >
            <span>模型调用使用所选 Key 的权限，日志记录 Key 名称，不保存密钥值。</span>
            <span>自动记住本次选择，下次打开继续使用；Key 被停用或删除后需重新选择。</span>
          </div>
          {keyWarning ? (
            <div
              role='status'
              className='fc-inner-block'
              style={{
                color: keyWarningIsDanger ? 'var(--fc-danger)' : 'var(--fc-text-secondary)',
                fontSize: 12,
              }}
            >
              {keyWarning}
            </div>
          ) : null}
        </div>

        {!imageUnavailable ? (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
            <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
              调用协议
            </span>
            <ConnectedButtonGroup
              inCard
              options={
                isImage
                  ? imageProtocolOptions
                  : isEmbedding ? EMBEDDING_PROTOCOL_OPTIONS : isRerank ? RERANK_PROTOCOL_OPTIONS : isDecision ? DECISION_PROTOCOL_OPTIONS : PROTOCOL_OPTIONS
              }
              value={protocol}
              onChange={handleProtocolChange}
            />
          </div>
        ) : (
          <div className='fc-inner-block' style={{ color: 'var(--fc-danger)', fontSize: 12.5 }}>
            该提供商当前未启用图片生成或图片编辑通道，请检查并更新提供商插件。
          </div>
        )}

        <textarea
          className='fc-textarea'
          rows={2}
          value={prompt}
          onChange={e => setPrompt(e.target.value)}
          placeholder={
            isImage
              ? (isImageEdit ? '输入图片编辑指令…' : '输入生图提示词…')
              : isEmbedding ? '输入测试文本…' : isRerank ? '输入测试查询语句…' : isDecision ? '输入待评估材料…' : '输入测试提示词…'
          }
        />

        {isImage && !imageUnavailable ? (
          <ModelTestImageParams
            editing={isImageEdit}
            size={imageSize}
            onSizeChange={setImageSize}
            images={refImages}
            onImagesChange={setRefImages}
          />
        ) : null}

        <button
          type='button'
          className='fc-btn is-primary'
          disabled={
            busy || imageUnavailable || !keySelectionReady || !selectedKey || !selectedKeyAllowed
            || (isImageEdit && !refImages.length)
          }
          onClick={handleRunTest}
        >
          <GlyphIcon name='bolt' size={16} />
          <span>{busy ? (isImage ? '正在等待上游出图…' : '正在请求上游模型…') : '发送测试请求'}</span>
        </button>
      </CommonCard>

      {result ? (
        <CommonCard>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
            <span style={{ fontSize: 14, fontWeight: 700 }}>测试结果</span>
            <div style={{ display: 'flex', gap: 6 }}>
              {durationMs !== undefined ? (
                <TonalChip>{formatDuration(durationMs)}</TonalChip>
              ) : null}
              <TonalChip tone={succeeded ? 'success' : 'danger'}>
                {succeeded ? '连通正常' : '调用失败'}
              </TonalChip>
            </div>
          </div>

          {accountLabel ? (
            <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
              命中账号：{accountLabel}
            </div>
          ) : null}

          {result.error ? (
            <div
              className='fc-inner-block'
              style={{ color: 'var(--fc-danger)', fontSize: 13, wordBreak: 'break-word' }}
            >
              {result.error}
            </div>
          ) : null}

          {result.reasoning ? (
            <div
              className='fc-inner-block'
              style={{
                fontSize: 12.5,
                color: 'var(--fc-text-secondary)',
                whiteSpace: 'pre-wrap',
                wordBreak: 'break-word',
              }}
            >
              思考过程：{result.reasoning}
            </div>
          ) : null}

          {images.length > 0 ? (
            <ModelTestImageResults images={images} />
          ) : result.reply || result.content ? (
            <div
              className='fc-inner-block'
              style={{
                fontSize: 13.5,
                color: 'var(--fc-text)',
                whiteSpace: 'pre-wrap',
                wordBreak: 'break-word',
              }}
            >
              {result.reply || result.content}
            </div>
          ) : null}
        </CommonCard>
      ) : null}

      <PickerSheet
        open={keyPickerOpen}
        title='选择 API Key'
        options={keyOptions}
        value={apiKeyId || ''}
        emptyTitle='没有可用的 API Key'
        onSelect={setApiKeyId}
        onClose={() => setKeyPickerOpen(false)}
      />
    </BottomSheet>
  )
}

/* ─── 2. 模型别名映射抽屉 ────────────────────────────────── */

export function ModelMappingSheet({ onClose }: { onClose: () => void }) {
  const [mappings, setMappings] = useState<ManageMapping[]>([])
  const [models, setModels] = useState<ManageModel[]>([])
  const [alias, setAlias] = useState('')
  const [target, setTarget] = useState('')
  const [mapSearch, setMapSearch] = useState('')
  const [targetPickerOpen, setTargetPickerOpen] = useState(false)
  const [busy, setBusy] = useState(false)

  const reload = async () => {
    try {
      const view = await fetchManageModels()
      setMappings(view.mappings || [])
      setModels(view.models || [])
      if (!target && view.models?.[0]?.id) {
        setTarget(view.models[0].id)
      }
    } catch {
      /* ignore */
    }
  }

  useEffect(() => {
    void reload()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  const handleAdd = async () => {
    if (!alias.trim() || !target.trim() || busy) return
    setBusy(true)
    try {
      const matchedModel = models.find(m => (m.id || m.name) === target.trim())
      const updated = await saveModelMapping({
        alias: alias.trim(),
        target: target.trim(),
        provider: matchedModel?.provider,
        enabled: true,
        create: true,
      })
      setMappings(updated.mappings || [])
      setAlias('')
      store.toast('已添加模型别名映射', 'success')
      void store.refresh(true)
    } catch (err) {
      store.toast(err instanceof Error ? err.message : '保存映射失败', 'danger')
    } finally {
      setBusy(false)
    }
  }

  const handleRemove = async (m: ManageMapping) => {
    if (!m.alias || !m.target || busy) return
    setBusy(true)
    try {
      const updated = await removeModelMapping({
        alias: m.alias,
        target: m.target,
        provider: m.provider,
      })
      setMappings(updated.mappings || [])
      store.toast('已移除映射', 'success')
      void store.refresh(true)
    } catch (err) {
      store.toast(err instanceof Error ? err.message : '移除映射失败', 'danger')
    } finally {
      setBusy(false)
    }
  }

  const filteredMappings = mappings.filter(m => {
    const q = mapSearch.trim().toLowerCase()
    if (!q) return true
    return (m.alias || '').toLowerCase().includes(q) || (m.target || '').toLowerCase().includes(q)
  })

  const modelOptions: PickerOption[] = models
    .map(m => {
      const id = m.id || m.name || ''
      return {
        value: id,
        label: id,
        subtitle: providerDisplayName(m.provider, m.providerLabel),
      }
    })
    .filter(item => Boolean(item.value))

  return (
    <BottomSheet
      open
      title='模型别名映射'
      onClose={onClose}
      fixedHeader={
        mappings.length > 0 ? (
          <SearchField
            inSheet
            value={mapSearch}
            onChange={setMapSearch}
            placeholder='搜索别名或目标模型…'
          />
        ) : undefined
      }
    >
      <CommonCard>
        <div style={{ fontSize: 13.5, fontWeight: 700 }}>新增映射规则</div>
        <input
          type='text'
          className='fc-input'
          value={alias}
          onChange={e => setAlias(e.target.value)}
          placeholder='客户端请求的模型名（例如 gpt-4o）'
        />
        <div style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
          <input
            type='text'
            className='fc-input'
            style={{ flex: 1 }}
            value={target}
            onChange={e => setTarget(e.target.value)}
            placeholder='转发到的目标上游模型 ID'
          />
          {modelOptions.length > 0 ? (
            <button
              type='button'
              className='fc-btn is-tonal is-sm'
              onClick={() => setTargetPickerOpen(true)}
            >
              选择
            </button>
          ) : null}
        </div>
        <button
          type='button'
          className='fc-btn is-primary'
          disabled={!alias.trim() || !target.trim() || busy}
          onClick={handleAdd}
        >
          <GlyphIcon name='plus' size={16} />
          <span>添加映射</span>
        </button>
      </CommonCard>

      <SectionHeader title={`当前映射 (${filteredMappings.length})`} />

      {filteredMappings.length === 0 ? (
        <EmptyBlock
          icon='route'
          title={mappings.length === 0 ? '暂无自定义模型映射' : '没有匹配的映射规则'}
          description='通过别名映射可将外部工具固定的模型名无缝指向任意可用上游模型'
        />
      ) : (
        filteredMappings.map((m, idx) => (
          <RecordCard key={`${m.alias}-${m.target}-${idx}`}>
            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 10,
              }}
            >
              <div style={{ minWidth: 0 }}>
                <div className='fc-mono' style={{ fontSize: 14, fontWeight: 700 }}>
                  {m.alias}
                </div>
                <div
                  className='fc-mono'
                  style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginTop: 2 }}
                >
                  → {m.target}
                  {m.provider ? ` (${providerDisplayName(m.provider)})` : ''}
                </div>
              </div>
              <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                {m.dangling ? <TonalChip tone='warning'>目标未挂载</TonalChip> : null}
                <button
                  type='button'
                  className='fc-btn is-danger is-sm is-pill'
                  disabled={busy}
                  onClick={() => void handleRemove(m)}
                >
                  <GlyphIcon name='trash' size={14} />
                </button>
              </div>
            </div>
          </RecordCard>
        ))
      )}
      <PickerSheet
        open={targetPickerOpen}
        title='选择目标模型'
        searchable
        searchPlaceholder='搜索模型 ID 或提供商'
        options={modelOptions}
        value={target}
        onSelect={setTarget}
        onClose={() => setTargetPickerOpen(false)}
      />
    </BottomSheet>
  )
}

/* ─── 3. 网关 API Key 编辑 / 新建抽屉 ───────────────────── */

function toMobileDateTimeInput(ms?: number | null): string {
  if (!ms || !Number.isFinite(ms) || ms <= 0) return ''
  const d = new Date(ms)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`
}

type KeyAccountOption = {
  id: string
  name?: string
  provider: string
  providerLabel?: string
  enabled?: boolean
}

function filterAccountsByProviders(
  list: KeyAccountOption[],
  allowedProviders: string[],
  allowedAccounts: string[],
  providerListMode: 'allow' | 'deny',
): KeyAccountOption[] {
  return list.filter(a => {
    if (allowedProviders.length === 0 || allowedAccounts.includes(a.id)) return true
    return providerListMode === 'deny'
      ? !allowedProviders.includes(a.provider)
      : allowedProviders.includes(a.provider)
  })
}

function computeInitialExpandedProviders(
  list: KeyAccountOption[],
  allowedProviders: string[],
  allowedAccounts: string[],
  providerListMode: 'allow' | 'deny',
): Set<string> {
  const initial = new Set<string>()
  const selectedSet = new Set(allowedAccounts)
  const filtered = filterAccountsByProviders(
    list,
    allowedProviders,
    allowedAccounts,
    providerListMode,
  )
  const distinctProviders = new Set<string>()
  for (const acc of filtered) {
    const providerKey = acc.provider || 'unknown'
    distinctProviders.add(providerKey)
    if (selectedSet.has(acc.id)) initial.add(providerKey)
  }
  if (distinctProviders.size === 1 || filtered.length <= 6) {
    for (const providerKey of distinctProviders) initial.add(providerKey)
  }
  return initial
}

export function KeyEditorSheet({
  item,
  onClose,
}: {
  item?: GatewayKey
  onClose: () => void
}) {
  const isEdit = Boolean(item?.id)
  const [currentItem, setCurrentItem] = useState<GatewayKey | undefined>(item)
  const [name, setName] = useState(item?.name || '')
  const [customKey, setCustomKey] = useState('')
  const [expiresAtInput, setExpiresAtInput] = useState<string>(() => toMobileDateTimeInput(item?.expiresAt))
  const [allowedProviders, setAllowedProviders] = useState<string[]>(
    () => item?.allowedProviders || [],
  )
  const [allowedAccounts, setAllowedAccounts] = useState<string[]>(
    () => item?.allowedAccounts || [],
  )
  const [allowedRoutingGroups, setAllowedRoutingGroups] = useState<string[]>(
    () => item?.allowedRoutingGroups || [],
  )
  const [providerListMode, setProviderListMode] = useState<'allow' | 'deny'>(
    () => (item?.providerListMode === 'deny' ? 'deny' : 'allow'),
  )
  const [accountListMode, setAccountListMode] = useState<'allow' | 'deny'>(
    () => (item?.accountListMode === 'deny' ? 'deny' : 'allow'),
  )
  const [routingGroupListMode, setRoutingGroupListMode] = useState<'allow' | 'deny'>(
    () => (item?.routingGroupListMode === 'deny' ? 'deny' : 'allow'),
  )
  const [maxConcurrentInput, setMaxConcurrentInput] = useState<string>(() =>
    item?.maxConcurrent && item.maxConcurrent > 0 ? String(item.maxConcurrent) : '',
  )
  const [usageDraft, setUsageDraft] = useState(() => mobileDraftFromLimit(item?.usageLimit))
  const cachedKeys = store.getState().keysData
  const [providers, setProviders] = useState<ProviderSummary[]>(() => cachedKeys?.providers || [])
  const [accounts, setAccounts] = useState<KeyAccountOption[]>(
    () => cachedKeys?.accounts || [],
  )
  const [routingGroups, setRoutingGroups] = useState<Array<{ id: string; name: string; model: string }>>(
    () => cachedKeys?.routingGroups || [],
  )
  const [optionsLoading, setOptionsLoading] = useState(() => !cachedKeys)
  const [accountKeyword, setAccountKeyword] = useState('')
  const [expandedProviders, setExpandedProviders] = useState<Set<string>>(() =>
    computeInitialExpandedProviders(
      cachedKeys?.accounts || [],
      item?.allowedProviders || [],
      item?.allowedAccounts || [],
      item?.providerListMode === 'deny' ? 'deny' : 'allow',
    ),
  )
  const [busy, setBusy] = useState(false)
  const [resetting, setResetting] = useState(false)
  const mountAbortRef = useRef<AbortController | null>(null)
  const mountSeqRef = useRef(0)
  const expandedInitializedRef = useRef(Boolean(cachedKeys?.accounts?.length))
  const userToggledExpandedRef = useRef(false)

  const invalidateMountFetch = () => {
    mountSeqRef.current += 1
    mountAbortRef.current?.abort()
    mountAbortRef.current = null
    setOptionsLoading(false)
  }

  useEffect(() => {
    const ac = new AbortController()
    mountAbortRef.current = ac
    const seq = ++mountSeqRef.current
    const startMutationSeq = store.getKeysMutationSeq()
    const identity = serverIdentity()
    fetchKeys(ac.signal)
      .then(res => {
        if (
          ac.signal.aborted
          || seq !== mountSeqRef.current
          || startMutationSeq !== store.getKeysMutationSeq()
          || serverIdentity() !== identity
        ) return
        const nextAccounts = res.accounts || []
        setProviders(res.providers || [])
        setAccounts(nextAccounts)
        setRoutingGroups(res.routingGroups || [])
        store.setKeysData(res, { expectedSeq: startMutationSeq })
        if (!userToggledExpandedRef.current) {
          if (!expandedInitializedRef.current) {
            setExpandedProviders(
              computeInitialExpandedProviders(
                nextAccounts,
                item?.allowedProviders || [],
                item?.allowedAccounts || [],
                item?.providerListMode === 'deny' ? 'deny' : 'allow',
              ),
            )
            if (nextAccounts.length > 0) expandedInitializedRef.current = true
          } else if (item?.allowedAccounts?.length) {
            const selectedSet = new Set(item.allowedAccounts)
            setExpandedProviders(prev => {
              let changed = false
              const next = new Set(prev)
              for (const acc of nextAccounts) {
                const providerKey = acc.provider || 'unknown'
                if (selectedSet.has(acc.id) && !next.has(providerKey)) {
                  next.add(providerKey)
                  changed = true
                }
              }
              return changed ? next : prev
            })
          }
        }
      })
      .catch(() => {})
      .finally(() => {
        if (mountAbortRef.current === ac) mountAbortRef.current = null
        if (seq === mountSeqRef.current && !ac.signal.aborted && serverIdentity() === identity) {
          setOptionsLoading(false)
        }
      })
    return () => {
      mountSeqRef.current += 1
      ac.abort()
      if (mountAbortRef.current === ac) mountAbortRef.current = null
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  const providerFilteredAccounts = useMemo(
    () =>
      filterAccountsByProviders(
        accounts,
        allowedProviders,
        allowedAccounts,
        providerListMode,
      ),
    [accounts, allowedAccounts, allowedProviders, providerListMode],
  )

  const accountGroups = useMemo(() => {
    const q = accountKeyword.trim().toLowerCase()
    const map = new Map<
      string,
      {
        provider: string
        label: string
        items: KeyAccountOption[]
      }
    >()
    for (const acc of providerFilteredAccounts) {
      const providerKey = acc.provider || 'unknown'
      const label = providerDisplayName(providerKey, acc.providerLabel)
      if (q) {
        const hay = `${acc.name || ''} ${acc.id} ${label} ${providerKey}`.toLowerCase()
        if (!hay.includes(q)) continue
      }
      let group = map.get(providerKey)
      if (!group) {
        group = { provider: providerKey, label, items: [] }
        map.set(providerKey, group)
      }
      group.items.push(acc)
    }
    return [...map.values()]
  }, [providerFilteredAccounts, accountKeyword])

  const allGroupsExpanded =
    accountGroups.length > 0 && accountGroups.every(g => expandedProviders.has(g.provider))

  const toggleAccountGroup = (provider: string) => {
    userToggledExpandedRef.current = true
    setExpandedProviders(prev => {
      const next = new Set(prev)
      if (next.has(provider)) next.delete(provider)
      else next.add(provider)
      return next
    })
  }

  const toggleGroupAccounts = (groupAccountIds: string[]) => {
    const allSelected = groupAccountIds.every(id => allowedAccounts.includes(id))
    setAllowedAccounts(prev => {
      if (allSelected) {
        const drop = new Set(groupAccountIds)
        return prev.filter(id => !drop.has(id))
      }
      const next = new Set(prev)
      for (const id of groupAccountIds) next.add(id)
      return [...next]
    })
  }

  const toggleProvider = (id: string) => {
    setAllowedProviders(prev =>
      prev.includes(id) ? prev.filter(p => p !== id) : [...prev, id],
    )
  }

  const toggleAccount = (id: string) => {
    setAllowedAccounts(prev =>
      prev.includes(id) ? prev.filter(a => a !== id) : [...prev, id],
    )
  }

  const toggleRoutingGroup = (id: string) => {
    setAllowedRoutingGroups(prev =>
      prev.includes(id) ? prev.filter(g => g !== id) : [...prev, id],
    )
  }

  const handleResetUsage = async () => {
    if (!item?.id || busy || resetting) return
    const identity = serverIdentity()
    setResetting(true)
    try {
      const updated = await resetKeyUsage(item.id)
      if (serverIdentity() !== identity) return
      invalidateMountFetch()
      if (updated.providers) setProviders(updated.providers)
      if (updated.accounts) {
        setAccounts(updated.accounts)
        if (!userToggledExpandedRef.current && !expandedInitializedRef.current && updated.accounts.length > 0) {
          setExpandedProviders(
            computeInitialExpandedProviders(
              updated.accounts,
              item.allowedProviders || [],
              item.allowedAccounts || [],
              item.providerListMode === 'deny' ? 'deny' : 'allow',
            ),
          )
          expandedInitializedRef.current = true
        }
      }
      if (updated.routingGroups) setRoutingGroups(updated.routingGroups)
      store.setKeysData(updated, { mutation: true })
      const latest = updated.keys?.find(k => k.id === item.id)
      if (latest) setCurrentItem(latest)
      store.toast('已清零 API Key 用量', 'success')
    } catch (err) {
      store.toast(err instanceof Error ? err.message : '清零失败', 'danger')
    } finally {
      setResetting(false)
    }
  }

  const handleSave = async () => {
    if (!name.trim() || busy) return
    const concTrimmed = maxConcurrentInput.trim()
    let parsedConcurrent: number | null = null
    if (concTrimmed) {
      const n = Number(concTrimmed)
      if (!Number.isFinite(n) || !Number.isInteger(n) || n < 0) {
        store.toast('最大并发必须是非负整数（0 或留空表示不限制）', 'danger')
        return
      }
      if (n > 10_000) {
        store.toast('最大并发不能超过 10,000', 'danger')
        return
      }
      parsedConcurrent = n === 0 ? null : n
    }
    let parsedExpiresAt: number | null = null
    if (expiresAtInput.trim()) {
      const ms = new Date(expiresAtInput.trim()).getTime()
      if (!Number.isFinite(ms) || ms <= 0) {
        store.toast('请输入有效的到期时间', 'danger')
        return
      }
      parsedExpiresAt = Math.round(ms)
    }
    const parsedUsage = parseMobileUsageDraft(usageDraft)
    if (!parsedUsage.ok) {
      store.toast(parsedUsage.error, 'danger')
      return
    }
    const identity = serverIdentity()
    setBusy(true)
    try {
      if (isEdit && item?.id) {
        const updated = await updateKey(item.id, {
          name: name.trim(),
          allowedProviders,
          allowedAccounts,
          allowedRoutingGroups,
          providerListMode,
          accountListMode,
          routingGroupListMode,
          expiresAt: parsedExpiresAt,
          maxConcurrent: parsedConcurrent,
          usageLimit: parsedUsage.value,
        })
        if (serverIdentity() !== identity) return
        invalidateMountFetch()
        store.setKeysData(updated, { mutation: true })
        store.toast('已更新 API Key', 'success')
      } else {
        const created = await createKey({
          name: name.trim(),
          key: customKey.trim() || undefined,
          allowedProviders,
          allowedAccounts,
          allowedRoutingGroups,
          allowedModels: [],
          providerListMode,
          accountListMode,
          routingGroupListMode,
          expiresAt: parsedExpiresAt,
          maxConcurrent: parsedConcurrent,
          usageLimit: parsedUsage.value,
        })
        if (serverIdentity() !== identity) return
        invalidateMountFetch()
        store.setKeysData(created, { mutation: true })
        store.toast('已创建 API Key', 'success')
      }
      onClose()
    } catch (err) {
      store.toast(err instanceof Error ? err.message : '保存失败', 'danger')
    } finally {
      setBusy(false)
    }
  }

  return (
    <BottomSheet
      open
      title={isEdit ? '编辑 API Key' : '新建 API Key'}
      onClose={onClose}
      footer={
        <button
          type='button'
          className='fc-btn is-primary'
          style={{ width: '100%' }}
          disabled={!name.trim() || busy}
          onClick={handleSave}
        >
          {busy ? '保存中…' : isEdit ? '保存更改' : '立即创建'}
        </button>
      }
    >
      <CommonCard>
        <div style={{ fontSize: 13, fontWeight: 700 }}>基本信息</div>
        <input
          type='text'
          className='fc-input'
          value={name}
          onChange={e => setName(e.target.value)}
          placeholder='名称（如 Cursor 专用、手机端调用）'
        />
        {!isEdit ? (
          <input
            type='text'
            className='fc-input fc-mono'
            value={customKey}
            onChange={e => setCustomKey(e.target.value)}
            placeholder='自定义密钥串（留空则自动随机生成）'
          />
        ) : null}
      </CommonCard>

      <CommonCard>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
          <span style={{ fontSize: 13, fontWeight: 700 }}>有效期</span>
          {!expiresAtInput.trim() ? <TonalChip tone='success'>永久有效</TonalChip> : null}
        </div>
        <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
          {([null, 1, 7, 30] as const).map(days => (
            <button
              key={days === null ? 'forever' : days}
              type='button'
              className={`fc-btn is-sm is-pill ${days === null && !expiresAtInput.trim() ? 'is-primary' : ''}`}
              onClick={() =>
                setExpiresAtInput(
                  days === null ? '' : toMobileDateTimeInput(Date.now() + days * 24 * 60 * 60 * 1000),
                )
              }
            >
              {days === null ? '永久' : `${days} 天`}
            </button>
          ))}
        </div>
        <input
          type='datetime-local'
          className='fc-input'
          value={expiresAtInput}
          onChange={e => setExpiresAtInput(e.target.value)}
        />
      </CommonCard>

      {providers.length > 0 ? (
        <CommonCard>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
            <span style={{ fontSize: 13, fontWeight: 700 }}>提供商范围</span>
            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
              <button
                type='button'
                className={`fc-btn is-sm is-pill ${providerListMode === 'allow' ? 'is-primary' : ''}`}
                onClick={() => setProviderListMode('allow')}
              >
                白名单
              </button>
              <button
                type='button'
                className={`fc-btn is-sm is-pill ${providerListMode === 'deny' ? 'is-danger' : ''}`}
                onClick={() => setProviderListMode('deny')}
              >
                黑名单
              </button>
            </div>
          </div>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
            {providers.map(p => {
              const id = p.id || ''
              if (!id) return null
              const active = allowedProviders.includes(id)
              return (
                <button
                  key={id}
                  type='button'
                  className={`fc-btn is-sm is-pill ${active ? 'is-primary' : ''}`}
                  onClick={() => toggleProvider(id)}
                >
                  {providerDisplayName(id, p.label)}
                </button>
              )
            })}
          </div>
        </CommonCard>
      ) : null}

      {routingGroups.length > 0 || allowedRoutingGroups.length > 0 ? (
        <CommonCard>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
            <span style={{ fontSize: 13, fontWeight: 700 }}>路由组</span>
            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
              <button
                type='button'
                className={`fc-btn is-sm is-pill ${routingGroupListMode === 'allow' ? 'is-primary' : ''}`}
                onClick={() => setRoutingGroupListMode('allow')}
              >
                白名单
              </button>
              <button
                type='button'
                className={`fc-btn is-sm is-pill ${routingGroupListMode === 'deny' ? 'is-danger' : ''}`}
                onClick={() => setRoutingGroupListMode('deny')}
              >
                黑名单
              </button>
            </div>
          </div>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
            {routingGroups.map(g => {
              const active = allowedRoutingGroups.includes(g.id)
              return (
                <button
                  key={g.id}
                  type='button'
                  className={`fc-btn is-sm is-pill ${active ? 'is-primary' : ''}`}
                  onClick={() => toggleRoutingGroup(g.id)}
                >
                  {`${g.name} (${g.model})`}
                </button>
              )
            })}
          </div>
        </CommonCard>
      ) : null}

      {optionsLoading && accounts.length === 0 ? (
        <CommonCard>
          <div className='fc-inline-loading' style={{ padding: '10px 0' }}>
            <span className='fc-inline-spinner' aria-hidden='true' />
            <span>正在加载账号与范围选项…</span>
          </div>
        </CommonCard>
      ) : accounts.length > 0 || allowedAccounts.length > 0 ? (
        <CommonCard>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
              <span style={{ fontSize: 13, fontWeight: 700 }}>账号</span>
              {allowedAccounts.length > 0 ? (
                <TonalChip tone={accountListMode === 'deny' ? 'danger' : 'primary'}>
                  已选 {allowedAccounts.length}
                </TonalChip>
              ) : null}
            </div>
            <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
              <button
                type='button'
                className={`fc-btn is-sm is-pill ${accountListMode === 'allow' ? 'is-primary' : ''}`}
                onClick={() => setAccountListMode('allow')}
              >
                白名单
              </button>
              <button
                type='button'
                className={`fc-btn is-sm is-pill ${accountListMode === 'deny' ? 'is-danger' : ''}`}
                onClick={() => setAccountListMode('deny')}
              >
                黑名单
              </button>
            </div>
          </div>

          {providerFilteredAccounts.length > 6 ? (
            <SearchField
              inSheet
              value={accountKeyword}
              onChange={setAccountKeyword}
              placeholder='搜索账号名称或提供商…'
            />
          ) : null}

          {accountGroups.length > 1 && !accountKeyword.trim() ? (
            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
                fontSize: 12,
                color: 'var(--fc-text-secondary)',
              }}
            >
              <span>
                共 {accountGroups.length} 个提供商 · {providerFilteredAccounts.length} 个账号
              </span>
              <button
                type='button'
                className='fc-btn is-sm is-pill'
                onClick={() => {
                  userToggledExpandedRef.current = true
                  setExpandedProviders(
                    allGroupsExpanded ? new Set() : new Set(accountGroups.map(g => g.provider)),
                  )
                }}
              >
                {allGroupsExpanded ? '全部折叠' : '全部展开'}
              </button>
            </div>
          ) : null}

          {accountGroups.length === 0 ? (
            <div
              style={{
                textAlign: 'center',
                padding: '12px 0',
                fontSize: 12.5,
                color: 'var(--fc-text-secondary)',
              }}
            >
              没有匹配的账号
            </div>
          ) : (
            <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
              {accountGroups.map(group => {
                const isSingleGroup = accountGroups.length === 1
                const isExpanded =
                  Boolean(accountKeyword.trim()) ||
                  isSingleGroup ||
                  expandedProviders.has(group.provider)
                const groupIds = group.items.map(a => a.id)
                const selectedInGroup = groupIds.filter(id => allowedAccounts.includes(id)).length
                const allInGroupSelected =
                  groupIds.length > 0 && selectedInGroup === groupIds.length

                return (
                  <div
                    key={group.provider}
                    style={{
                      display: 'flex',
                      flexDirection: 'column',
                      gap: 8,
                      borderRadius: 12,
                      background: 'var(--fc-block)',
                      padding: 8,
                    }}
                  >
                    <button
                      type='button'
                      className='fc-group-header-btn'
                      style={{ background: 'transparent', padding: '4px 4px' }}
                      aria-expanded={isExpanded}
                      onClick={() => {
                        if (!isSingleGroup) toggleAccountGroup(group.provider)
                      }}
                    >
                      <span
                        style={{
                          display: 'flex',
                          alignItems: 'center',
                          gap: 8,
                          minWidth: 0,
                          flex: 1,
                        }}
                      >
                        <GlyphIcon
                          name={isExpanded ? 'chevron-down' : 'chevron-right'}
                          size={15}
                        />
                        <ProviderAvatar provider={group.provider} size={20} />
                        <span
                          style={{
                            fontSize: 13,
                            fontWeight: 700,
                            color: 'var(--fc-text)',
                            overflow: 'hidden',
                            textOverflow: 'ellipsis',
                            whiteSpace: 'nowrap',
                          }}
                        >
                          {group.label}
                        </span>
                      </span>
                      <span
                        style={{
                          display: 'inline-flex',
                          alignItems: 'center',
                          gap: 6,
                          flexShrink: 0,
                        }}
                      >
                        {selectedInGroup > 0 ? (
                          <TonalChip tone={accountListMode === 'deny' ? 'danger' : 'primary'}>
                            已选 {selectedInGroup}
                          </TonalChip>
                        ) : null}
                        <span style={{ fontSize: 12, color: 'var(--fc-text-tertiary)' }}>
                          {group.items.length} 个
                        </span>
                      </span>
                    </button>

                    {isExpanded ? (
                      <div style={{ display: 'flex', flexDirection: 'column', gap: 8, paddingTop: 2 }}>
                        {group.items.length >= 2 ? (
                          <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
                            <button
                              type='button'
                              className='fc-btn is-sm is-pill'
                              onClick={() => toggleGroupAccounts(groupIds)}
                            >
                              {allInGroupSelected ? '清空本组' : '全选本组'}
                            </button>
                          </div>
                        ) : null}
                        <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
                          {group.items.map(a => {
                            const active = allowedAccounts.includes(a.id)
                            const activeClass = active
                              ? accountListMode === 'deny'
                                ? 'is-danger'
                                : 'is-primary'
                              : ''
                            return (
                              <button
                                key={a.id}
                                type='button'
                                className={`fc-btn is-sm is-pill ${activeClass}`}
                                onClick={() => toggleAccount(a.id)}
                              >
                                {a.name || a.id}
                              </button>
                            )
                          })}
                        </div>
                      </div>
                    ) : null}
                  </div>
                )
              })}
            </div>
          )}
        </CommonCard>
      ) : null}

      <CommonCard>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
          <span style={{ fontSize: 13, fontWeight: 700 }}>最大并发</span>
          {isEdit && currentItem?.maxConcurrent ? (
            <TonalChip tone='primary'>
              {`当前 ${currentItem.enabled !== false ? Math.max(0, currentItem.inFlight ?? 0) : 0} / ${currentItem.maxConcurrent}`}
            </TonalChip>
          ) : null}
        </div>
        <input
          type='number'
          min={0}
          max={10000}
          step={1}
          inputMode='numeric'
          className='fc-input fc-mono'
          value={maxConcurrentInput}
          disabled={busy}
          onChange={e => setMaxConcurrentInput(e.target.value)}
          placeholder='留空或 0 表示不限制'
        />
        <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
          {[null, 1, 3, 5, 10].map(preset => {
            const label = preset === null ? '不限' : String(preset)
            const active = preset === null
              ? (!maxConcurrentInput.trim() || maxConcurrentInput.trim() === '0')
              : maxConcurrentInput.trim() === String(preset)
            return (
              <button
                key={label}
                type='button'
                disabled={busy}
                className={`fc-btn is-sm is-pill ${active ? 'is-primary' : ''}`}
                onClick={() => setMaxConcurrentInput(preset === null ? '' : String(preset))}
              >
                {label}
              </button>
            )
          })}
        </div>
        <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)', lineHeight: 1.5 }}>
          同一时刻最多同时处理的请求数，超出直接返回 429 拦截。
        </div>
      </CommonCard>

      <KeyUsageLimitCard
        draft={usageDraft}
        onChange={setUsageDraft}
        usage={currentItem?.usage}
        isEdit={isEdit}
        busy={busy}
        resetting={resetting}
        onResetUsage={isEdit ? () => void handleResetUsage() : undefined}
      />
    </BottomSheet>
  )
}
