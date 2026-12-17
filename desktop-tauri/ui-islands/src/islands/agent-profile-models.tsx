import * as React from 'react'
import {
  Alert,
  Badge,
  Button,
  Empty,
  Field,
  FieldLabel,
  Input,
  Label,
  Popover,
  PopoverContent,
  PopoverTrigger,
  RadioGroup,
  RadioGroupItem,
  SearchInput,
  SegmentedControl,
  cn,
} from '@ui'
import { t } from '../i18n'
import { newId } from '../../../ui-shared/ids'
import { AgentIcon, AgentSelect } from './agent-actions'
import { catalogModel, type CatalogModel } from './agent-catalog'
import {
  AGENT_MODEL_LIMIT,
  blankModel,
  recommendedModelLimit,
  selectProfileModels,
} from './agent-model'
import {
  commonReasoningLevels,
  defaultModelLevels,
  highestReasoningLevel,
  isLegacyKimiClient,
  modelFieldNote,
  modelFields,
  modelLevels,
  supportsModelDefaultEffort,
  supportsModelReasoningLevels,
} from './agent-model-config'
import {
  CatalogEntryText,
  CatalogGroupText,
  GatewayCatalogPicker,
  catalogSearchTokens,
  filterCatalogItems,
  matchesCatalogTokens,
  type CatalogTab,
} from './agent-model-picker'
import { ReasoningLevelsEditor, ReasoningLevelsSummary } from './agent-reasoning-levels'
import { toast } from './agent-state'
import type { AgentClient, AgentModel, AgentProfile } from './agent-types'

function formatTokenCount(n?: number | null): string {
  if (n == null) return '—'
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(n % 1_000_000 === 0 ? 0 : 1)}M`
  if (n >= 1000) return `${Math.round(n / 1000)}K`
  return String(n)
}

function capLabel(key: string): string {
  return {
    supportsTools: t('工具调用'),
    supportsImages: t('图片输入'),
    supportsVideo: t('视频输入'),
    supportsReasoning: t('思考能力'),
  }[key] || key
}

/**
 * 场景 B：多模型客户端（Codex / OpenCode / WorkBuddy 等）左右双栏工作台
 * 在二级页面中自然纵向展开，左栏目录吸顶跟随，右栏支持同时展开多个模型调整参数与思考档位。
 */
export function SplitModelsWorkspace({
  client,
  draft,
  catalog,
  disabled,
  native,
  catalogStale = false,
  onSyncCatalog,
  update,
}: {
  client: AgentClient
  draft: AgentProfile
  catalog: CatalogModel[]
  disabled: boolean
  native: boolean
  catalogStale?: boolean
  onSyncCatalog?: () => void
  update: (patch: Partial<AgentProfile>) => void
}) {
  const isGateway = draft.kind === 'gateway'
  const sourceIds = React.useRef(new Set(native ? draft.models.map(m => m.id) : []))
  const keys = React.useRef(new WeakMap<AgentModel, string>())
  const rowKey = (model: AgentModel) => {
    let key = keys.current.get(model)
    if (!key) { key = newId(); keys.current.set(model, key) }
    return key
  }

  const groupCount = React.useMemo(() => catalog.filter(item => item.routingGroup).length, [catalog])
  const [tab, setTab] = React.useState<CatalogTab>(groupCount > 0 ? 'group' : 'model')
  const [search, setSearch] = React.useState('')
  const [selectedSearch, setSelectedSearch] = React.useState('')
  const [trimOpen, setTrimOpen] = React.useState(false)
  const [expandedKeys, setExpandedKeys] = React.useState<Set<string>>(() => new Set())
  const [manualId, setManualId] = React.useState('')
  const [manualName, setManualName] = React.useState('')

  React.useEffect(() => {
    if (groupCount === 0 && tab === 'group') setTab('model')
  }, [groupCount, tab])

  const selectedIds = React.useMemo(() => new Set(draft.models.map(m => m.id).filter(Boolean)), [draft.models])
  const catalogById = React.useMemo(() => new Map(catalog.map(m => [m.id, m])), [catalog])
  const remaining = Math.max(0, AGENT_MODEL_LIMIT - draft.models.length)
  const recLimit = recommendedModelLimit(client.id)
  const selectedCount = draft.models.filter(m => m.id).length
  const overRecommended = recLimit !== null && selectedCount > recLimit
  const nonToolCount = React.useMemo(() => draft.models.filter(m => m.supportsTools === false).length, [draft.models])
  const nonReasoningCount = React.useMemo(() => draft.models.filter(m => m.supportsReasoning === false).length, [draft.models])
  const hasTrimOptions = isGateway && (nonToolCount > 0 || nonReasoningCount > 0 || overRecommended)
  const filteredSelected = React.useMemo(() => {
    const tokens = catalogSearchTokens(selectedSearch)
    return draft.models
      .map((item, index) => ({ item, index }))
      .filter(({ item }) => matchesCatalogTokens(`${item.id} ${item.name}`, tokens))
  }, [draft.models, selectedSearch])
  const fields = modelFields(client, draft)
  const supportsLevelsEditor = supportsModelReasoningLevels(client)
  const visibleCapabilities = fields.filter(
    key => key.startsWith('supports') && !(supportsLevelsEditor && key === 'supportsReasoning'),
  )
  const legacyKimi = isLegacyKimiClient(client)
  const fieldNote = modelFieldNote(client)
  const allFilteredExpanded = filteredSelected.length > 0 && filteredSelected.every(({ item }) => expandedKeys.has(rowKey(item)))

  const toggleExpandKey = (key: string) => {
    setExpandedKeys(prev => {
      const next = new Set(prev)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  }

  const toggleAllExpanded = () => {
    if (allFilteredExpanded) {
      setExpandedKeys(new Set())
    } else {
      setExpandedKeys(new Set(filteredSelected.map(({ item }) => rowKey(item))))
    }
  }

  const replaceModels = (models: AgentModel[]) => {
    update(selectProfileModels(draft, models))
  }

  const toggleItem = (item: CatalogModel, checked: boolean) => {
    if (checked) {
      if (selectedIds.has(item.id) || remaining <= 0) return
      replaceModels([...draft.models, catalogModel(client, item, draft.protocol)])
    } else {
      replaceModels(draft.models.filter(m => m.id !== item.id))
    }
  }

  const batchAdd = (items: CatalogModel[]) => {
    if (disabled || remaining <= 0) return
    const seen = new Set(selectedIds)
    const missing: CatalogModel[] = []
    for (const item of items) {
      if (!item.id || seen.has(item.id)) continue
      seen.add(item.id)
      missing.push(item)
    }
    if (!missing.length) return
    const additions = missing.slice(0, remaining).map(item => catalogModel(client, item, draft.protocol))
    replaceModels([...draft.models, ...additions])
    if (missing.length > remaining) {
      toast(t('已达最多 {limit} 个模型上限，已补充前 {added} 个', { limit: AGENT_MODEL_LIMIT, added: additions.length }), 'err')
    }
  }

  const batchRemove = (ids: string[]) => {
    if (disabled || !ids.length) return
    const removeSet = new Set(ids)
    replaceModels(draft.models.filter(m => !removeSet.has(m.id)))
  }

  const trimToLimit = (limit: number) => {
    if (disabled || draft.models.length <= limit) return
    const defaultItem = draft.model ? draft.models.find(m => m.id === draft.model) : undefined
    const rest = defaultItem ? draft.models.filter(m => m.id !== defaultItem.id) : draft.models
    const next = defaultItem ? [defaultItem, ...rest.slice(0, Math.max(0, limit - 1))] : rest.slice(0, limit)
    replaceModels(next)
    setTrimOpen(false)
  }

  const removeFilteredSelected = () => {
    if (disabled || !filteredSelected.length) return
    const dropIndices = new Set(filteredSelected.map(entry => entry.index))
    replaceModels(draft.models.filter((_, index) => !dropIndices.has(index)))
    setSelectedSearch('')
  }

  const addManual = () => {
    if (disabled || draft.models.length >= AGENT_MODEL_LIMIT) return
    const cleanId = manualId.trim()
    if (cleanId && selectedIds.has(cleanId)) return
    const initialLevels = supportsLevelsEditor ? commonReasoningLevels(client, draft.protocol) : []
    const initialEffort = highestReasoningLevel(client, initialLevels, draft.protocol)
    const nextModel: AgentModel = {
      ...blankModel(),
      id: cleanId,
      name: manualName.trim(),
      ...(initialLevels.length > 0 ? { reasoningLevels: initialLevels, supportsReasoning: true, effort: initialEffort } : {}),
    }
    const key = rowKey(nextModel)
    setExpandedKeys(prev => new Set([...prev, key]))
    setManualId('')
    setManualName('')
    update({
      models: [...draft.models, nextModel],
      ...(!draft.model && cleanId ? { model: cleanId } : {}),
    })
  }

  const patchModel = (index: number, patch: Partial<AgentModel>) => {
    const target = draft.models[index]
    if (!target) return
    const key = rowKey(target)
    const next: AgentModel = { ...target, ...patch }
    if (patch.reasoningLevels !== undefined) {
      const normalized = modelLevels(client, patch.reasoningLevels, draft.protocol)
      next.reasoningLevels = normalized
      const hasThinking = normalized.some(level => level !== 'none' && level !== 'off')
      if (patch.supportsReasoning === undefined) {
        if (client.id === 'kimi-code') {
          next.supportsReasoning = hasThinking ? true : null
        } else {
          next.supportsReasoning = hasThinking
        }
      }
      if (next.effort && !normalized.includes(next.effort)) {
        next.effort = ''
      } else if (!next.effort && target.reasoningLevels.length === 0 && normalized.length > 0) {
        next.effort = highestReasoningLevel(client, normalized, draft.protocol)
      }
    }
    keys.current.set(next, key)
    const nextModels = draft.models.map((item, i) => (i === index ? next : item))
    const resetEffort = (patch.effort !== undefined && ['claude-code', 'codex'].includes(client.id))
      || (next.supportsReasoning === false && target.id === draft.model)
      || (patch.reasoningLevels !== undefined && target.id === draft.model && draft.effort !== '' && !next.reasoningLevels.includes(draft.effort))
    update({
      models: nextModels,
      ...(patch.id !== undefined && draft.model === target.id ? { model: patch.id } : {}),
      ...(resetEffort ? { effort: '' } : {}),
    })
  }

  const removeModel = (index: number) => {
    replaceModels(draft.models.filter((_, i) => i !== index))
  }

  return (
    <div className='agent-split-wrap'>
      <div className='agent-split-board'>
        <div className='agent-split-col agent-split-col-picker'>
          {isGateway ? (
            <GatewayCatalogPicker
              catalog={catalog}
              tab={tab}
              onTabChange={setTab}
              search={search}
              onSearchChange={setSearch}
              selectedIds={selectedIds}
              remaining={remaining}
              disabled={disabled}
              onToggleItem={toggleItem}
              onBatchAdd={batchAdd}
              onBatchRemove={batchRemove}
            />
          ) : (
            <div className='flex flex-1 flex-col gap-3 p-3.5'>
              <div className='text-[13px] font-semibold text-foreground'>{t('添加自定义模型')}</div>
              <Field className='gap-1.5'>
                <FieldLabel className='text-xs text-subtle'>{t('模型 ID')}</FieldLabel>
                <Input
                  value={manualId}
                  disabled={disabled}
                  autoComplete='off'
                  spellCheck={false}
                  placeholder={client.id === 'claude-desktop' ? t('例如：claude-sonnet-4-6') : t('例如：gpt-5.3-codex')}
                  className='font-mono text-[12.5px]'
                  onChange={e => setManualId(e.currentTarget.value)}
                  onKeyDown={e => { if (e.key === 'Enter') { e.preventDefault(); addManual() } }}
                />
              </Field>
              {client.id !== 'zcode' ? (
                <Field className='gap-1.5'>
                  <FieldLabel className='text-xs text-subtle'>{t('展示名称（选填）')}</FieldLabel>
                  <Input
                    value={manualName}
                    disabled={disabled}
                    autoComplete='off'
                    placeholder={t('留空则直接使用模型 ID')}
                    onChange={e => setManualName(e.currentTarget.value)}
                    onKeyDown={e => { if (e.key === 'Enter') { e.preventDefault(); addManual() } }}
                  />
                </Field>
              ) : null}
              <Button type='button' size='sm' className='self-start' disabled={disabled || remaining <= 0} onClick={addManual}>
                <AgentIcon name='plus' size={13} />
                {t('添加到右侧列表')}
              </Button>
            </div>
          )}
        </div>

        <div className='agent-split-col agent-split-col-selected'>
          <div className='agent-split-col-head'>
            <span className='text-[13px] font-semibold text-foreground'>{t('已选模型')}</span>
            <Badge
              variant={draft.models.length >= AGENT_MODEL_LIMIT ? 'destructive' : overRecommended ? 'warning' : 'outline'}
              shape='tag'
            >
              {overRecommended && recLimit ? `${selectedCount} / ≤${recLimit}` : selectedCount}
            </Badge>
            <div className='ml-auto flex flex-wrap items-center gap-1'>
              {isGateway && catalogStale && onSyncCatalog ? (
                <Button type='button' variant='ghost' size='xs' disabled={disabled} onClick={onSyncCatalog}>
                  <AgentIcon name='refresh' size={12} />
                  {t('同步目录能力')}
                </Button>
              ) : null}
              {hasTrimOptions ? (
                <Popover open={trimOpen} onOpenChange={setTrimOpen}>
                  <PopoverTrigger
                    disabled={disabled}
                    render={<Button type='button' variant='ghost' size='xs' />}
                  >
                    <AgentIcon name='sliders' size={12} />
                    {t('精简')}
                  </PopoverTrigger>
                  <PopoverContent align='end' className='agent-action-menu'>
                    {overRecommended && recLimit ? (
                      <Button type='button' variant='ghost' onClick={() => trimToLimit(recLimit)}>
                        {t('保留前 {n} 个', { n: recLimit })}
                      </Button>
                    ) : null}
                    {nonToolCount > 0 ? (
                      <Button
                        type='button'
                        variant='ghost'
                        onClick={() => {
                          replaceModels(draft.models.filter(m => m.supportsTools !== false))
                          setTrimOpen(false)
                        }}
                      >
                        {t('移除不支持工具 ({n})', { n: nonToolCount })}
                      </Button>
                    ) : null}
                    {nonReasoningCount > 0 ? (
                      <Button
                        type='button'
                        variant='ghost'
                        onClick={() => {
                          replaceModels(draft.models.filter(m => m.supportsReasoning !== false))
                          setTrimOpen(false)
                        }}
                      >
                        {t('移除不支持思考 ({n})', { n: nonReasoningCount })}
                      </Button>
                    ) : null}
                  </PopoverContent>
                </Popover>
              ) : null}
              {isGateway ? (
                <Button type='button' variant='ghost' size='xs' disabled={disabled || remaining <= 0} onClick={addManual}>
                  <AgentIcon name='plus' size={12} />
                  {t('手动补充')}
                </Button>
              ) : null}
              {filteredSelected.length > 0 ? (
                <Button type='button' variant='ghost' size='xs' onClick={toggleAllExpanded}>
                  {allFilteredExpanded ? t('全部收起') : t('全部展开')}
                </Button>
              ) : null}
              {draft.models.length > 0 ? (
                <Button
                  type='button'
                  variant='ghost'
                  size='xs'
                  disabled={disabled}
                  className='text-subtle hover:text-destructive'
                  onClick={() => {
                    setSelectedSearch('')
                    setExpandedKeys(new Set())
                    replaceModels([])
                  }}
                >
                  {t('清空')}
                </Button>
              ) : null}
            </div>
          </div>

          {overRecommended && recLimit ? (
            <Alert variant='warning' className='agent-codex-limit-alert'>
              <span className='min-w-0 flex-1 text-[11.5px] leading-snug'>
                {t('Codex 单目录建议不超过 {n} 个模型，超出可能导致客户端列表截断或卡顿。', { n: recLimit })}
              </span>
              <Button type='button' variant='outline' size='xs' className='shrink-0' disabled={disabled} onClick={() => trimToLimit(recLimit)}>
                {t('保留前 {n} 个', { n: recLimit })}
              </Button>
            </Alert>
          ) : null}

          {draft.models.length > 6 || selectedSearch.trim() ? (
            <div className='agent-split-search agent-selected-search'>
              <SearchInput
                className='min-w-0 flex-1'
                value={selectedSearch}
                disabled={disabled}
                placeholder={t('搜索已选模型…')}
                clearLabel={t('清空')}
                onValueChange={setSelectedSearch}
              />
              {selectedSearch.trim() && filteredSelected.length > 0 && filteredSelected.length < draft.models.length ? (
                <Button
                  type='button'
                  variant='ghost'
                  size='xs'
                  disabled={disabled}
                  className='shrink-0 text-subtle hover:text-destructive'
                  onClick={removeFilteredSelected}
                >
                  {t('移除匹配 ({n})', { n: filteredSelected.length })}
                </Button>
              ) : null}
            </div>
          ) : null}

          <div className='agent-split-list agent-selected-list p-2.5'>
            {draft.models.length === 0 ? (
              <Empty className='my-auto py-12'>
                <span>{isGateway ? t('从左侧勾选路由组或模型') : client.id === 'claude-desktop' ? t('留空由 Claude Desktop 自动读取 /v1/models，也可在左侧手动添加 claude-* 模型') : t('在左侧输入模型 ID 并添加')}</span>
              </Empty>
            ) : filteredSelected.length === 0 ? (
              <Empty className='my-auto py-10'>
                <span>{t('没有匹配的已选模型')}</span>
                <Button type='button' variant='outline' size='xs' onClick={() => setSelectedSearch('')}>
                  {t('清空搜索')}
                </Button>
              </Empty>
            ) : (
              filteredSelected.map(({ item, index }) => {
                const key = rowKey(item)
                const known = catalogById.get(item.id)
                const isGroup = Boolean(known?.routingGroup)
                const isDefault = client.supportsDefault && Boolean(item.id) && item.id === draft.model
                const expanded = expandedKeys.has(key)
                const declaredLevels = modelLevels(client, item.reasoningLevels, draft.protocol)
                const levels = declaredLevels.length > 0
                  ? declaredLevels
                  : (!known && item.supportsReasoning !== false ? defaultModelLevels(client, draft.protocol) : [])
                const showContext = fields.includes('contextWindow')
                const showOutput = fields.includes('maxOutputTokens')
                const showTools = visibleCapabilities.includes('supportsTools')
                const showImages = visibleCapabilities.includes('supportsImages')
                const showReasoning = supportsLevelsEditor
                  || visibleCapabilities.includes('supportsReasoning')
                  || (client.supportsEffort && (item.supportsReasoning != null || levels.length > 0))
                const showSummary = (isGroup && known?.memberCount != null)
                  || showContext || showOutput || showTools || showImages || showReasoning

                return (
                  <div key={key} className={cn('agent-selected-card', isDefault && 'is-default')}>
                    <div className='agent-selected-card-head'>
                      <button
                        type='button'
                        className='agent-selected-card-toggle'
                        onClick={() => toggleExpandKey(key)}
                      >
                        <div className='flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5'>
                          {isGroup ? <Badge variant='brand' shape='tag'>{t('路由组')}</Badge> : null}
                          <code className='max-w-full truncate text-[13px] font-semibold text-foreground'>
                            {item.id || item.name || t('模型 {n}', { n: index + 1 })}
                          </code>
                          {isDefault ? <Badge variant='success' shape='tag'>{t('默认')}</Badge> : null}
                          {item.id && item.name && item.name !== item.id ? (
                            <span className='min-w-0 max-w-full truncate text-[11.5px] text-muted-foreground'>{item.name}</span>
                          ) : null}
                        </div>
                        {showSummary ? (
                          <div className='mt-1 flex flex-wrap items-center gap-x-2.5 gap-y-1 text-[11.5px] text-muted-foreground'>
                            {isGroup && known?.memberCount != null ? (
                              <>
                                <span>
                                  {t('{n} 个成员模型', { n: known.memberCount })}
                                  {showContext && item.contextWindow != null ? ` · ${t('上下文')} ${formatTokenCount(item.contextWindow)}` : ''}
                                </span>
                                {supportsLevelsEditor ? (
                                  <ReasoningLevelsSummary
                                    client={client}
                                    protocol={draft.protocol}
                                    levels={item.reasoningLevels}
                                    effort={item.effort}
                                    supportsReasoning={item.supportsReasoning}
                                  />
                                ) : null}
                              </>
                            ) : (
                              <>
                                {showContext ? <span>{t('上下文')} <strong className='font-medium text-foreground'>{formatTokenCount(item.contextWindow)}</strong></span> : null}
                                {showOutput ? <span>{t('输出')} <strong className='font-medium text-foreground'>{formatTokenCount(item.maxOutputTokens)}</strong></span> : null}
                                {showTools ? <span>{t('工具')} <strong className={item.supportsTools ? 'text-success' : 'text-subtle'}>{item.supportsTools ? '✓' : item.supportsTools === false ? '✕' : '—'}</strong></span> : null}
                                {showImages ? <span>{t('图片')} <strong className={item.supportsImages ? 'text-success' : 'text-subtle'}>{item.supportsImages ? '✓' : item.supportsImages === false ? '✕' : '—'}</strong></span> : null}
                                {supportsLevelsEditor ? (
                                  <ReasoningLevelsSummary
                                    client={client}
                                    protocol={draft.protocol}
                                    levels={item.reasoningLevels}
                                    effort={item.effort}
                                    supportsReasoning={item.supportsReasoning}
                                  />
                                ) : showReasoning ? (
                                  <span>{t('思考')} <strong className={item.supportsReasoning ? 'text-success' : 'text-subtle'}>{item.supportsReasoning ? '✓' : item.supportsReasoning === false ? '✕' : '—'}</strong></span>
                                ) : null}
                              </>
                            )}
                          </div>
                        ) : null}
                      </button>

                      <div className='flex shrink-0 items-center gap-1'>
                        {client.supportsDefault && item.id && !isDefault ? (
                          <Button type='button' variant='ghost' size='xs' disabled={disabled} onClick={() => update({ model: item.id, effort: '' })}>
                            {t('设为默认')}
                          </Button>
                        ) : null}
                        <Button
                          type='button'
                          variant='ghost'
                          size='icon-xs'
                          aria-label={expanded ? t('收起参数') : t('展开参数')}
                          onClick={() => toggleExpandKey(key)}
                        >
                          <span className={cn('agent-chevron', expanded && 'is-open')}><AgentIcon name='chevron' size={13} /></span>
                        </Button>
                        <Button
                          type='button'
                          variant='ghost'
                          size='icon-xs'
                          disabled={disabled}
                          className='text-subtle hover:text-destructive'
                          aria-label={t('移除')}
                          onClick={() => removeModel(index)}
                        >
                          <AgentIcon name='trash' size={13} />
                        </Button>
                      </div>
                    </div>

                    {expanded ? (
                      <div className='grid grid-cols-1 gap-2.5 border-t border-hairline bg-surface p-3 sm:grid-cols-2'>
                        {isGateway && known ? (
                          <div className='flex items-center justify-end sm:col-span-2'>
                            <Button
                              type='button'
                              variant='outline'
                              size='xs'
                              disabled={disabled}
                              onClick={() => patchModel(index, catalogModel(client, known, draft.protocol))}
                            >
                              {t('重新填入目录能力')}
                            </Button>
                          </div>
                        ) : null}

                        {supportsLevelsEditor ? (
                          <ReasoningLevelsEditor
                            client={client}
                            protocol={draft.protocol}
                            model={item}
                            known={isGateway ? known : undefined}
                            disabled={disabled}
                            onChangeLevels={nextLevels => patchModel(index, { reasoningLevels: nextLevels })}
                            onChangeEffort={effort => patchModel(index, { effort })}
                          />
                        ) : null}

                        <Field className='gap-1'>
                          <FieldLabel className='text-[11px] text-subtle'>{t('模型 ID')}</FieldLabel>
                          <Input
                            value={item.id}
                            disabled={disabled || sourceIds.current.has(item.id)}
                            autoComplete='off'
                            spellCheck={false}
                            className='h-8 font-mono text-xs'
                            onChange={e => patchModel(index, { id: e.currentTarget.value })}
                          />
                        </Field>
                        {client.id !== 'zcode' ? (
                          <Field className='gap-1'>
                            <FieldLabel className='text-[11px] text-subtle'>{t('模型展示名')}</FieldLabel>
                            <Input
                              value={item.name}
                              disabled={disabled}
                              autoComplete='off'
                              className='h-8 text-xs'
                              onChange={e => patchModel(index, { name: e.currentTarget.value })}
                            />
                          </Field>
                        ) : null}
                        {fields.includes('contextWindow') ? (
                          <Field className='gap-1'>
                            <FieldLabel className='text-[11px] text-subtle'>{t('上下文窗口')}</FieldLabel>
                            <Input
                              type='number'
                              min={1}
                              max={100_000_000}
                              step={1}
                              disabled={disabled}
                              className='h-8 text-xs'
                              placeholder={t('留空保留 / 未声明')}
                              value={item.contextWindow ?? ''}
                              onChange={e => patchModel(index, { contextWindow: e.currentTarget.value === '' ? null : Number(e.currentTarget.value) })}
                            />
                          </Field>
                        ) : null}
                        {fields.includes('maxOutputTokens') ? (
                          <Field className='gap-1'>
                            <FieldLabel className='text-[11px] text-subtle'>{t('最大输出 Token')}</FieldLabel>
                            <Input
                              type='number'
                              min={1}
                              max={100_000_000}
                              step={1}
                              disabled={disabled}
                              className='h-8 text-xs'
                              placeholder={t('留空保留 / 未声明')}
                              value={item.maxOutputTokens ?? ''}
                              onChange={e => patchModel(index, { maxOutputTokens: e.currentTarget.value === '' ? null : Number(e.currentTarget.value) })}
                            />
                          </Field>
                        ) : null}
                        {visibleCapabilities.map(capKey => (
                          <Field key={capKey} className='gap-1'>
                            <FieldLabel className='text-[11px] text-subtle'>{capLabel(capKey)}</FieldLabel>
                            <AgentSelect
                              label={capLabel(capKey)}
                              disabled={disabled}
                              value={item[capKey as keyof AgentModel] === true ? 'on' : item[capKey as keyof AgentModel] === false && client.id !== 'kimi-code' ? 'off' : 'inherit'}
                              options={[
                                { value: 'inherit', label: t('未声明 / 保留') },
                                { value: 'on', label: t('支持') },
                                ...(client.id === 'kimi-code' ? [] : [{ value: 'off', label: t('不支持') }]),
                              ]}
                              onChange={value => {
                                const patch: Partial<AgentModel> = { [capKey]: value === 'inherit' ? null : value === 'on' }
                                if (capKey === 'supportsReasoning' && value === 'off') patch.effort = ''
                                patchModel(index, patch)
                              }}
                            />
                          </Field>
                        ))}
                        {!supportsLevelsEditor && supportsModelDefaultEffort(client) && item.supportsReasoning !== false && !(client.id === 'kimi-code' && legacyKimi) && (levels.length > 0 || item.effort) ? (
                          <Field className='gap-1 sm:col-span-2'>
                            <FieldLabel className='text-[11px] text-subtle'>{t('模型思考等级')}</FieldLabel>
                            <AgentSelect
                              label={t('模型思考等级')}
                              value={item.effort}
                              disabled={disabled}
                              options={[
                                { value: '', label: t('模型默认') },
                                ...[...new Set([...levels, ...(item.effort ? [item.effort] : [])])].map(v => ({ value: v, label: v })),
                              ]}
                              onChange={effort => patchModel(index, { effort })}
                            />
                          </Field>
                        ) : null}
                      </div>
                    ) : null}
                  </div>
                )
              })
            )}
          </div>
        </div>
      </div>
      {fieldNote ? <p className='m-0 mt-2 text-[11.5px] text-muted-foreground'>{fieldNote}</p> : null}
    </div>
  )
}

/**
 * 场景 C：单模型客户端（如 Gemini CLI）
 */
export function SingleModelWorkspace({
  client,
  draft,
  catalog,
  disabled,
  update,
}: {
  client: AgentClient
  draft: AgentProfile
  catalog: CatalogModel[]
  disabled: boolean
  update: (patch: Partial<AgentProfile>) => void
}) {
  const isGateway = draft.kind === 'gateway' && catalog.length > 0
  const groupCount = React.useMemo(() => catalog.filter(item => item.routingGroup).length, [catalog])
  const modelCount = catalog.length - groupCount
  const current = catalog.find(m => m.id === draft.model)
  const [tab, setTab] = React.useState<CatalogTab>(
    current ? (current.routingGroup ? 'group' : 'model') : (groupCount > 0 ? 'group' : 'model')
  )
  const [search, setSearch] = React.useState('')

  React.useEffect(() => {
    if (groupCount === 0 && tab === 'group') setTab('model')
  }, [groupCount, tab])

  const matches = React.useMemo(() => filterCatalogItems(catalog, tab, search), [catalog, tab, search])
  const allowed = client.id === 'claude-code' ? ['low', 'medium', 'high', 'xhigh', 'max', 'auto'] : ['none', 'minimal', 'low', 'medium', 'high', 'xhigh']
  const levels = current?.reasoningLevels.filter(level => allowed.includes(level)) || []

  if (!isGateway) {
    return (
      <div className='flex flex-1 flex-col justify-center rounded-md border border-border bg-surface-inset p-6'>
        <div className='mx-auto flex w-full max-w-[440px] flex-col gap-3'>
          <Field className='gap-1.5'>
            <FieldLabel>{t('模型 ID')}</FieldLabel>
            <Input
              value={draft.model}
              disabled={disabled}
              autoComplete='off'
              spellCheck={false}
              placeholder={client.id === 'gemini-cli' ? 'gemini-2.5-pro' : t('填写真实模型 ID')}
              className='font-mono text-[13px]'
              onChange={e => update({ model: e.currentTarget.value, effort: '' })}
            />
          </Field>
          {client.supportsEffort && (levels.length > 0 || draft.effort) ? (
            <Field className='gap-1.5'>
              <FieldLabel>{t('思考等级')}</FieldLabel>
              <AgentSelect
                label={t('思考等级')}
                value={draft.effort}
                disabled={disabled}
                options={[
                  { value: '', label: t('模型默认') },
                  ...[...new Set([...levels, ...(draft.effort ? [draft.effort] : [])])].map(v => ({ value: v, label: v })),
                ]}
                onChange={effort => update({ effort })}
              />
            </Field>
          ) : null}
        </div>
      </div>
    )
  }

  return (
    <div className='agent-single-board'>
      <div className='agent-split-col-head'>
        <SegmentedControl<CatalogTab>
          value={tab}
          aria-label={t('选择类型')}
          options={[
            { value: 'group', label: t('路由组'), count: groupCount },
            { value: 'model', label: t('模型'), count: modelCount },
          ]}
          onValueChange={next => {
            setTab(next)
            setSearch('')
          }}
        />
        <SearchInput
          className='ml-auto w-[260px]'
          value={search}
          disabled={disabled}
          placeholder={tab === 'group' ? t('搜索路由组…') : t('搜索模型…')}
          clearLabel={t('清空')}
          onValueChange={setSearch}
        />
      </div>

      <RadioGroup
        value={draft.model}
        onValueChange={value => update({ model: value, effort: '' })}
        className='agent-split-list gap-1 p-2'
      >
        {tab === 'group' ? (
          matches.length > 0 ? (
            matches.map(item => (
              <Label key={item.id} className='agent-picker-row' data-checked={draft.model === item.id ? '' : undefined}>
                <RadioGroupItem value={item.id} disabled={disabled} />
                <CatalogGroupText item={item} />
              </Label>
            ))
          ) : (
            <Empty className='py-10'>{search ? t('没有匹配的路由组') : t('暂无可用路由组')}</Empty>
          )
        ) : matches.length > 0 ? (
          matches.map(item => (
            <Label key={item.id} className='agent-picker-row' data-checked={draft.model === item.id ? '' : undefined}>
              <RadioGroupItem value={item.id} disabled={disabled} />
              <CatalogEntryText id={item.id} name={item.name} idClass='text-[13px]' />
            </Label>
          ))
        ) : (
          <Empty className='py-10'>{t('没有匹配的模型')}</Empty>
        )}
      </RadioGroup>
    </div>
  )
}
