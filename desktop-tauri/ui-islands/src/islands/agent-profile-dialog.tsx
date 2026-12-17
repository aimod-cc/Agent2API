import * as React from 'react'
import {
  Alert,
  Badge,
  Button,
  Card,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  Empty,
  Field,
  FieldLabel,
  Input,
  SegmentedControl,
  Spinner,
  Switch,
  TooltipProvider,
  cn,
} from '@ui'
import { t } from '../i18n'
import { SearchableSelect } from '../../../ui-shared/searchable-select'
import { AgentIcon, AgentSelect } from './agent-actions'
import { catalogModel, hasCatalogUpdates, refreshCatalogModels, syncCatalogModels, useAgentCatalog, type CatalogModel } from './agent-catalog'
import { cloneProfile, fillDefaultProfile, gatewayUrlFor, profileSignature, protocolLabel, validateDraft } from './agent-model'
import { RiskConfirmDialog } from './agent-preview'
import {
  ClaudeMappingWorkspace,
  detectClaudeDefaultTier,
  type ClaudeTierKey,
} from './agent-profile-claude'
import {
  SingleModelWorkspace,
  SplitModelsWorkspace,
} from './agent-profile-models'
import { computeSourceLineDiff, quickSyntaxCheck } from './agent-source-diff'
import { AgentSourceEditor, type EditableSourceEntry } from './agent-source-editor'
import { applyProfile, confirm, errorMessage, getAgentStore, requestPreview, saveConfiguration, subscribeAgentStore, toast } from './agent-state'
import type { AgentClient, AgentPreview, AgentProfile, AgentSourceOverride } from './agent-types'

type EditorViewMode = 'visual' | 'source'

function urlPlaceholder(clientId: string, protocol: string): string {
  if (clientId === 'workbuddy') return t('https://api.example.com/v1（保存时自动补全完整路径）')
  if (clientId === 'claude-desktop') return t('https://api.example.com（不要附加 /v1/messages）')
  if (protocol === 'anthropic') return t('https://api.anthropic.com（不要附加 /v1/messages）')
  if (protocol === 'gemini') {
    return clientId === 'zcode'
      ? t('https://generativelanguage.googleapis.com/v1beta（通常以 /v1beta 结尾）')
      : t('https://generativelanguage.googleapis.com（不要附加 /v1beta）')
  }
  return t('https://api.example.com/v1（通常以 /v1 结尾）')
}

function DialogClientAvatar({ client }: { client: AgentClient }) {
  const [broken, setBroken] = React.useState(false)
  const hasIcon = Boolean(client.icon) && !broken
  return (
    <span
      className={cn('agent-avatar', hasIcon && 'has-icon', hasIcon && client.iconFull && 'is-full')}
      style={{ '--av-h': String(client.hue) } as React.CSSProperties}
      aria-hidden='true'
    >
      {hasIcon ? <img src={client.icon} alt='' onError={() => setBroken(true)} /> : client.letter}
    </span>
  )
}

function collectSourceOverrides(entries: EditableSourceEntry[]): AgentSourceOverride[] {
  return entries
    .filter(item => !item.deleted && item.editedText !== item.text)
    .map(item => ({ path: item.path, text: item.editedText }))
}

function mergeParsedProfile(current: AgentProfile, parsed: AgentProfile): AgentProfile {
  return {
    ...current,
    ...(parsed.name ? { name: parsed.name } : {}),
    ...(parsed.baseUrl ? { baseUrl: parsed.baseUrl, kind: parsed.kind || current.kind } : {}),
    ...(parsed.protocol ? { protocol: parsed.protocol } : {}),
    ...(parsed.model ? { model: parsed.model } : {}),
    ...(parsed.models?.length ? { models: parsed.models } : {}),
    ...(parsed.claudeModels ? { claudeModels: parsed.claudeModels } : {}),
    ...(parsed.effort !== undefined ? { effort: parsed.effort } : {}),
  }
}

export function ProfileDialog({ client, profile, creating, onClose }: {
  client: AgentClient
  profile: AgentProfile
  creating: boolean
  onClose: () => void
}) {
  const store = React.useSyncExternalStore(subscribeAgentStore, getAgentStore, getAgentStore)
  const native = Boolean(profile.liveId)
  const isClaude = client.id === 'claude-code'
  const canApplyDirectly = !native && client.writable && client.detected
  const canEditSource = client.writable && (native || client.detected)

  const [viewMode, setViewMode] = React.useState<EditorViewMode>('visual')
  const [draft, setDraft] = React.useState(() => cloneProfile(profile))
  const [claudeDefaultTier, setClaudeDefaultTier] = React.useState<ClaudeTierKey>(() => detectClaudeDefaultTier(profile))
  const [advancedOpen, setAdvancedOpen] = React.useState(false)
  const [error, setError] = React.useState('')
  const [saving, setSaving] = React.useState(false)

  // 源文件双模式编辑状态
  const [sourceFiles, setSourceFiles] = React.useState<EditableSourceEntry[]>([])
  const [activeSourcePath, setActiveSourcePath] = React.useState('')
  const [sourceLoading, setSourceLoading] = React.useState(false)
  const [sourceError, setSourceError] = React.useState('')
  const [sourceSignature, setSourceSignature] = React.useState('')
  const [manualDirty, setManualDirty] = React.useState(false)
  const [retainedOverrides, setRetainedOverrides] = React.useState<AgentSourceOverride[]>([])

  // 仅当检测到“覆盖已有条目”的阻塞风险时才触发精简确认框
  const [pendingConfirm, setPendingConfirm] = React.useState<{
    prepared: AgentProfile
    preview: AgentPreview
    overrides?: AgentSourceOverride[]
  } | null>(null)

  const { catalog, loading: catalogLoading, error: catalogError, retry: retryCatalog } = useAgentCatalog(
    draft.kind === 'gateway' && draft.authMode === 'gateway' ? draft.gatewayKeyId : undefined
  )

  const initial = React.useRef(profileSignature(profile))
  const nativeRevision = React.useRef(client.nativeRevision)
  const revision = React.useRef(client.revision)
  const configPath = React.useRef(client.configPath)
  const previewClient = { ...client, nativeRevision: nativeRevision.current, revision: revision.current, configPath: configPath.current }
  const sourceGeneration = React.useRef(0)
  const previousCatalog = React.useRef<CatalogModel[]>([])
  const initialized = React.useRef(!creating)
  const dirty = profileSignature(draft) !== initial.current
  const hasUnsaved = dirty || manualDirty || retainedOverrides.length > 0
  const operation = native ? ('config-edit' as const) : ('config-save-use' as const)
  const busy = saving || sourceLoading

  const single = ['codex', 'claude-code'].includes(client.id) && !draft.baseUrl && draft.authMode === 'preserve' && !draft.models.length
  const validationClient = {
    ...client,
    supportsModels: client.supportsModels && !single,
    ...(native && !profile.enabled && !profile.models.length && !profile.model ? { supportsDefault: false } : {}),
  }

  React.useEffect(() => {
    if (catalogLoading || catalogError) return
    const previous = previousCatalog.current
    previousCatalog.current = catalog
    if (draft.kind !== 'gateway') return
    if (!initialized.current) {
      initialized.current = true
      if (isClaude) {
        setDraft(current => {
          if (current.model || Object.values(current.claudeModels).some(Boolean)) return current
          const preferred = catalog.find(item => item.id === store.defaultModel)
            || catalog.find(item => item.routingGroup)
            || catalog.find(item => item.supportsTools === true)
            || catalog[0]
          if (!preferred) return current
          const next = {
            ...current,
            model: preferred.id,
            claudeModels: { opus: preferred.id, sonnet: preferred.id, haiku: preferred.id, subagent: preferred.id },
          }
          if (profileSignature(current) === initial.current) initial.current = profileSignature(next)
          return next
        })
        return
      }
      setDraft(current => {
        if (current.models.length || current.model) return current
        const next = fillDefaultProfile(client, current, catalog, store.defaultModel)
        if (profileSignature(current) === initial.current) initial.current = profileSignature(next)
        return next
      })
      return
    }
    if (!previous.length || !client.supportsModels) return
    sourceGeneration.current += 1
    setSourceSignature('')
    setDraft(current => ({ ...current, models: refreshCatalogModels(client, current.models, previous, catalog) }))
  }, [catalogLoading, catalogError, catalog, client, isClaude, draft.kind, store.defaultModel])

  React.useEffect(() => () => { sourceGeneration.current += 1 }, [])

  const update = (values: Partial<AgentProfile>) => {
    sourceGeneration.current += 1
    setDraft(current => ({ ...current, ...values }))
    setSourceSignature('')
    setManualDirty(false)
    setRetainedOverrides([])
    setError('')
  }

  const switchMode = (mode: 'gateway' | 'custom') => {
    if (mode === 'gateway') {
      update({
        kind: 'gateway',
        baseUrl: gatewayUrlFor(client.id, store.gateway, draft.protocol),
        authMode: client.id === 'zed' ? 'preserve' : 'gateway',
      })
    } else {
      const preservedKind = profile.kind !== 'gateway' ? profile.kind : 'relay'
      update({
        kind: preservedKind,
        baseUrl: draft.kind === 'gateway' ? '' : draft.baseUrl,
        authMode: client.id === 'zed' ? 'preserve' : draft.authMode === 'gateway' ? 'key' : draft.authMode,
      })
    }
  }

  const prepareForSubmit = (source: AgentProfile): AgentProfile => {
    if (!isClaude) return source
    const fallbackModel = source.claudeModels[claudeDefaultTier]
      || source.model
      || source.claudeModels.sonnet
      || source.claudeModels.opus
      || source.claudeModels.haiku
      || source.claudeModels.subagent
      || ''
    let nextModels = source.models
    if (nextModels.length > 0 && fallbackModel && !nextModels.some(m => m.id === fallbackModel)) {
      const fromCatalog = catalog.find(item => item.id === fallbackModel)
      const entry = fromCatalog
        ? catalogModel(client, fromCatalog)
        : { id: fallbackModel, name: fallbackModel, reasoningLevels: [], effort: '' }
      nextModels = [entry, ...nextModels]
    }
    return { ...source, model: fallbackModel, models: nextModels }
  }

  const isGateway = draft.kind === 'gateway'
  const requiresGatewayKey = isGateway && draft.authMode === 'gateway' && client.id !== 'zed' && store.requiresKey
  const selectedGatewayKey = draft.gatewayKeyId
    ? store.gatewayKeys.find(key => key.id === draft.gatewayKeyId)
    : store.gatewayKeys[0]
  const missingGatewayKey = requiresGatewayKey && !selectedGatewayKey

  const collectUnavailable = (source: AgentProfile): string[] => {
    if (source.kind !== 'gateway' || source.authMode !== 'gateway' || catalogLoading || catalogError) return []
    const raw = isClaude
      ? [source.model, ...Object.values(source.claudeModels), ...source.models.map(m => m.id)]
      : validationClient.supportsModels
        ? [source.model, ...source.models.map(m => m.id)]
        : [source.model]
    const ids = [...new Set(raw.map(id => id.trim()).filter(Boolean))]
    const allowed = new Set(catalog.map(item => item.id.toLowerCase()))
    return ids.filter(id => !allowed.has(id.toLowerCase()))
  }

  const unavailableModels = React.useMemo(
    () => collectUnavailable(draft),
    [draft, isClaude, validationClient.supportsModels, catalogLoading, catalogError, catalog]
  )
  const catalogStale = React.useMemo(
    () => isGateway && !catalogLoading && !catalogError && validationClient.supportsModels && hasCatalogUpdates(validationClient, draft, catalog),
    [isGateway, catalogLoading, catalogError, validationClient, draft, catalog]
  )

  const validateVisualForm = (prepared: AgentProfile): string => {
    if (missingGatewayKey) return t('请先在「网关 Key」页创建并启用一把 Key')
    const message = validateDraft(validationClient, prepared)
    if (message) return message
    if (collectUnavailable(prepared).length) {
      return t('部分已选模型已不可用或所选 Key 无权使用，请移除或更换 Key。')
    }
    return ''
  }

  const loadSourceFiles = async (prepared: AgentProfile, preserveOverrides?: AgentSourceOverride[]) => {
    const generation = ++sourceGeneration.current
    const sig = profileSignature(prepared)
    setSourceLoading(true)
    setSourceError('')
    try {
      const result = await requestPreview(previewClient, prepared, operation, creating, { includeUnchanged: true })
      if (generation !== sourceGeneration.current) return
      const overrideMap = new Map((preserveOverrides || []).map(item => [item.path, item.text]))
      const entries: EditableSourceEntry[] = result.files.map(file => ({
        ...file,
        editedText: overrideMap.get(file.path) ?? file.text,
      }))
      setSourceFiles(entries)
      setSourceSignature(sig)
      setActiveSourcePath(prev => (
        entries.some(item => item.path === prev)
          ? prev
          : entries.find(item => item.changed)?.path || entries[0]?.path || ''
      ))
    } catch (err) {
      if (generation === sourceGeneration.current) setSourceError(errorMessage(err))
    } finally {
      if (generation === sourceGeneration.current) setSourceLoading(false)
    }
  }

  const handleViewModeSwitch = async (nextMode: EditorViewMode) => {
    if (nextMode === viewMode || busy) return
    setError('')

    if (nextMode === 'source') {
      const prepared = prepareForSubmit(draft)
      const invalid = validateVisualForm(prepared)
      if (invalid) {
        setError(invalid)
        return
      }
      setViewMode('source')
      const sig = profileSignature(prepared)
      if (sourceFiles.length && sourceSignature === sig) return
      await loadSourceFiles(prepared, retainedOverrides)
      return
    }

    // 从「源文件」切回「图形化」
    if (!manualDirty) {
      setViewMode('visual')
      return
    }
    const syntaxErr = sourceFiles
      .filter(item => !item.deleted)
      .map(item => quickSyntaxCheck(item.path, item.editedText, client.format))
      .find(Boolean)
    if (syntaxErr) {
      setError(syntaxErr)
      return
    }
    const overrides = collectSourceOverrides(sourceFiles)
    if (!overrides.length) {
      setManualDirty(false)
      setRetainedOverrides([])
      setViewMode('visual')
      return
    }
    const prepared = prepareForSubmit(draft)
    setSourceLoading(true)
    try {
      const checked = await requestPreview(previewClient, prepared, operation, creating, {
        includeUnchanged: true,
        parseProfile: true,
        sourceOverrides: overrides,
      })
      if (checked.parsedProfile) {
        const merged = mergeParsedProfile(prepared, checked.parsedProfile)
        setDraft(merged)
        setSourceSignature(profileSignature(merged))
        if (isClaude) setClaudeDefaultTier(detectClaudeDefaultTier(merged))
      }
      setRetainedOverrides(overrides)
      setViewMode('visual')
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setSourceLoading(false)
    }
  }

  const handleSourceTextChange = (path: string, nextText: string) => {
    setSourceFiles(prev => {
      const updated = prev.map(item => (item.path === path ? { ...item, editedText: nextText } : item))
      const changed = updated.some(item => !item.deleted && item.editedText !== item.text)
      setManualDirty(changed)
      return updated
    })
    setError('')
  }

  const handleResetSourceFromForm = () => {
    setSourceFiles(prev => prev.map(item => ({ ...item, editedText: item.text })))
    setManualDirty(false)
    setRetainedOverrides([])
    setError('')
  }

  const totalSourceDiff = React.useMemo(() => {
    let added = 0
    let removed = 0
    for (const file of sourceFiles) {
      const diff = computeSourceLineDiff(file.before, file.deleted ? '' : file.editedText)
      added += diff.added
      removed += diff.removed
    }
    return { added, removed }
  }, [sourceFiles])

  const close = async () => {
    if (saving) return
    if (hasUnsaved && !await confirm(t('放弃未保存的修改？'), t('关闭后丢弃本次修改，不会保存配置或改动客户端。'), t('放弃修改'))) return
    onClose()
  }

  const saveOnly = async () => {
    if (busy) return
    const prepared = prepareForSubmit(draft)
    const message = validateDraft(validationClient, prepared)
    if (message) { setError(message); return }
    setSaving(true); setError('')
    try {
      await saveConfiguration(previewClient, prepared, creating)
      onClose(); toast(t('配置已保存，可在列表中点击使用'))
    } catch (err) { setError(errorMessage(err)); setSaving(false) }
  }

  const executeApply = async (prepared: AgentProfile, preview: AgentPreview, overrides?: AgentSourceOverride[]) => {
    setSaving(true); setError('')
    try {
      await applyProfile(previewClient, prepared, operation, preview, creating, overrides)
      setPendingConfirm(null)
      onClose()
    } catch (err) {
      setError(errorMessage(err))
      setPendingConfirm(null)
    } finally {
      setSaving(false)
    }
  }

  const saveAndApply = async () => {
    if (busy) return
    const prepared = prepareForSubmit(draft)
    let overrides: AgentSourceOverride[] | undefined

    if (viewMode === 'source') {
      const syntaxErr = sourceFiles
        .filter(item => !item.deleted)
        .map(item => quickSyntaxCheck(item.path, item.editedText, client.format))
        .find(Boolean)
      if (syntaxErr) { setError(syntaxErr); return }
      const edited = collectSourceOverrides(sourceFiles)
      if (edited.length) overrides = edited
    } else {
      const invalid = validateVisualForm(prepared)
      if (invalid) { setError(invalid); return }
      if (retainedOverrides.length) overrides = retainedOverrides
    }

    setSaving(true); setError('')
    try {
      const result = await requestPreview(previewClient, prepared, operation, creating, {
        sourceOverrides: overrides,
      })
      if (result.confirmWarnings?.length) {
        setSaving(false)
        setPendingConfirm({ prepared, preview: result, overrides })
        return
      }
      await executeApply(prepared, result, overrides)
    } catch (err) {
      setError(errorMessage(err))
      setSaving(false)
    }
  }

  const connectionMode: 'gateway' | 'custom' = isGateway ? 'gateway' : 'custom'
  const authOptions = client.id === 'zed'
    ? [{ value: 'preserve', label: t('在客户端管理认证') }]
    : [
      { value: 'key', label: t('API Key') },
      ...(client.supportsEnvKey ? [{ value: 'env', label: t('环境变量') }] : []),
      { value: 'none', label: t('无需认证') },
      ...(draft.sourceId ? [{ value: 'preserve', label: t('保留现有认证') }] : []),
    ]
  const gatewayKeyOptions = [
    { value: '', label: t('第一把启用的 Key') },
    ...store.gatewayKeys.map(key => ({ value: key.id, label: key.name })),
  ]
  const selectedKeyLabel = gatewayKeyOptions.find(opt => opt.value === draft.gatewayKeyId)?.label || t('第一把启用的 Key')
  const resolveLabel = (id: string) => catalog.find(item => item.id === id)?.name || id

  const summaryText = React.useMemo(() => {
    if (viewMode === 'source' && sourceFiles.length) {
      if (totalSourceDiff.added === 0 && totalSourceDiff.removed === 0) return t('源文件与当前磁盘内容一致')
      return t('涉及 {files} 个文件 · 新增 {add} 行，删除 {del} 行', {
        files: sourceFiles.length,
        add: totalSourceDiff.added,
        del: totalSourceDiff.removed,
      })
    }
    if (isClaude) {
      const filled = Object.values(draft.claudeModels).filter(Boolean).length
      const activeId = draft.claudeModels[claudeDefaultTier] || draft.model
      return activeId
        ? t('已配置 {n}/4 个档位映射 · 默认启动 {model}', { n: filled, model: resolveLabel(activeId) })
        : t('已配置 {n}/4 个档位映射', { n: filled })
    }
    if (validationClient.supportsModels) {
      const count = draft.models.filter(m => m.id).length
      if (client.id === 'claude-desktop' && !isGateway && count === 0) {
        return t('留空将由 Claude Desktop 自动读取 /v1/models')
      }
      return draft.model
        ? t('已选 {n} 项 · 默认 {model}', { n: count, model: resolveLabel(draft.model) })
        : t('已选 {n} 项', { n: count })
    }
    return draft.model ? t('当前模型：{model}', { model: resolveLabel(draft.model) }) : t('请选择或填写模型')
  }, [viewMode, sourceFiles.length, totalSourceDiff, isClaude, draft, claudeDefaultTier, validationClient.supportsModels, catalog, client.id, isGateway])

  const changedLineCount = totalSourceDiff.added + totalSourceDiff.removed
  const clientConflicts = client.conflicts || []

  const closeRef = React.useRef(close)
  closeRef.current = close
  React.useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || pendingConfirm || saving) return
      const target = event.target as HTMLElement | null
      if (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)) return
      event.preventDefault()
      void closeRef.current()
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [pendingConfirm, saving])

  return (
    <TooltipProvider>
      <Card render={<section />} className='panel agent-panel agent-subpage'>
        <header className='agent-subpage-head'>
          <div className='flex min-w-0 items-center gap-2.5'>
            <Button
              type='button'
              variant='ghost'
              size='sm'
              disabled={saving}
              className='shrink-0 px-2'
              onClick={() => void close()}
            >
              <span aria-hidden='true'>←</span>
              {t('返回')}
            </Button>
            <span className='text-border-strong' aria-hidden='true'>/</span>
            <DialogClientAvatar client={client} />
            <h2 className='m-0 truncate text-[15px] font-semibold text-foreground'>
              {creating ? t('新增配置') : t('编辑配置')} · {client.name}
            </h2>
            {native ? <Badge variant='success' shape='tag' className='shrink-0'>{t('使用中')}</Badge> : null}
          </div>
          {canEditSource ? (
            <div className='ml-auto flex shrink-0 items-center'>
              <SegmentedControl<EditorViewMode>
                value={viewMode}
                disabled={busy}
                aria-label={t('编辑模式切换')}
                options={[
                  { value: 'visual', label: t('图形化') },
                  { value: 'source', label: t('源文件'), count: changedLineCount > 0 ? changedLineCount : undefined },
                ]}
                onValueChange={next => { void handleViewModeSwitch(next) }}
              />
            </div>
          ) : null}
        </header>

        <div className={cn('agent-subpage-body', viewMode === 'source' && 'is-source')}>
          {viewMode === 'visual' ? (
            <div className='agent-subpage-scroll'>
              <div className='agent-subpage-inner'>
                <section className='agent-conn-bar'>
                  <div className='agent-conn-row'>
                    {client.supportsGateway ? (
                      <Field className='agent-conn-kind gap-1'>
                        <FieldLabel className='text-[11.5px] text-subtle'>{t('连接方式')}</FieldLabel>
                        <SegmentedControl<'gateway' | 'custom'>
                          value={connectionMode}
                          disabled={busy}
                          aria-label={t('连接方式')}
                          options={[
                            { value: 'gateway', label: t('本网关') },
                            { value: 'custom', label: t('自定义服务') },
                          ]}
                          onValueChange={switchMode}
                        />
                      </Field>
                    ) : null}

                    <Field className='min-w-[160px] flex-1 gap-1'>
                      <FieldLabel className='text-[11.5px] text-subtle'>{t('配置名称')}</FieldLabel>
                      <Input
                        value={draft.name}
                        disabled={busy}
                        autoComplete='off'
                        placeholder={client.supportsGateway ? 'Agent2API' : t('填写配置名称')}
                        onChange={e => update({ name: e.currentTarget.value })}
                      />
                    </Field>

                    {isGateway ? (
                      store.requiresKey && client.id !== 'zed' ? (
                        <Field className='w-[210px] shrink-0 gap-1'>
                          <FieldLabel className='text-[11.5px] text-subtle'>{t('网关 Key')}</FieldLabel>
                          <SearchableSelect
                            aria-label={t('网关 Key')}
                            value={draft.gatewayKeyId}
                            displayValue={selectedKeyLabel}
                            disabled={busy}
                            className='w-full'
                            onValueChange={gatewayKeyId => update({ gatewayKeyId })}
                            options={gatewayKeyOptions}
                          />
                        </Field>
                      ) : null
                    ) : (
                      <Field className='min-w-[240px] flex-[1.6] gap-1'>
                        <FieldLabel className='text-[11.5px] text-subtle'>{t('接口地址')}</FieldLabel>
                        <Input
                          value={draft.baseUrl}
                          disabled={busy}
                          autoComplete='off'
                          spellCheck={false}
                          className='font-mono text-xs'
                          placeholder={urlPlaceholder(client.id, draft.protocol)}
                          onChange={e => update({ baseUrl: e.currentTarget.value })}
                        />
                      </Field>
                    )}

                    <div className='flex shrink-0 items-end pb-[1px]'>
                      <Button
                        type='button'
                        variant={advancedOpen ? 'secondary' : 'ghost'}
                        size='sm'
                        className='text-subtle'
                        onClick={() => setAdvancedOpen(v => !v)}
                      >
                        <AgentIcon name='sliders' size={13} />
                        {t('更多')}
                      </Button>
                    </div>
                  </div>

                  {!isGateway ? (
                    <div className='agent-conn-row'>
                      <Field className='w-[175px] shrink-0 gap-1'>
                        <FieldLabel className='text-[11.5px] text-subtle'>{t('认证方式')}</FieldLabel>
                        <AgentSelect
                          label={t('认证方式')}
                          value={draft.authMode === 'gateway' ? 'key' : draft.authMode}
                          options={authOptions}
                          disabled={busy}
                          onChange={authMode => update({ authMode })}
                        />
                      </Field>

                      {draft.authMode === 'key' ? (
                        <Field className='min-w-[220px] flex-1 gap-1'>
                          <FieldLabel className='text-[11.5px] text-subtle'>{t('API Key')}</FieldLabel>
                          <Input
                            type='password'
                            autoComplete='new-password'
                            spellCheck={false}
                            value={draft.apiKey}
                            disabled={busy}
                            placeholder={draft.hasApiKey ? t('留空保留已保存密钥') : t('请输入密钥')}
                            onChange={e => update({ apiKey: e.currentTarget.value })}
                          />
                        </Field>
                      ) : draft.authMode === 'env' ? (
                        <Field className='min-w-[220px] flex-1 gap-1'>
                          <FieldLabel className='text-[11.5px] text-subtle'>{t('环境变量名')}</FieldLabel>
                          <Input
                            value={draft.envKey}
                            disabled={busy}
                            autoComplete='off'
                            spellCheck={false}
                            className='font-mono text-xs'
                            placeholder='OPENAI_API_KEY'
                            onChange={e => update({ envKey: e.currentTarget.value })}
                          />
                        </Field>
                      ) : client.id === 'zed' ? (
                        <div className='flex flex-1 items-end pb-2 text-xs text-muted-foreground'>
                          {t('请在 Zed 提供商设置中保存 API Key；本页不修改系统凭证存储。')}
                        </div>
                      ) : null}

                      {client.protocols.length > 1 ? (
                        <Field className='w-[205px] shrink-0 gap-1'>
                          <FieldLabel className='text-[11.5px] text-subtle'>{t('客户端协议')}</FieldLabel>
                          <AgentSelect
                            label={t('客户端协议')}
                            value={draft.protocol}
                            disabled={busy}
                            options={client.protocols.map(v => ({ value: v, label: protocolLabel(v) }))}
                            onChange={protocol => update({ protocol })}
                          />
                        </Field>
                      ) : null}
                    </div>
                  ) : (
                    <div className='agent-conn-meta'>
                      <span>{t('网关地址')} <code>{draft.baseUrl}</code></span>
                      <span>· {protocolLabel(draft.protocol)}</span>
                      {!store.requiresKey ? <span>· {t('网关未启用 Key 鉴权')}</span> : null}
                      {client.id === 'zed' ? <span>· {t('API Key 在 Zed 中管理')}</span> : null}
                      {draft.note ? <span>· {draft.note}</span> : null}
                      {retainedOverrides.length > 0 ? (
                        <Badge variant='info' shape='tag'>{t('已保留源文件手改内容')}</Badge>
                      ) : null}
                    </div>
                  )}

                  <Collapsible open={advancedOpen} onOpenChange={setAdvancedOpen}>
                    <CollapsibleTrigger render={<span className='sr-only' />} />
                    <CollapsibleContent className='mt-2.5 grid grid-cols-1 gap-3 border-t border-hairline pt-2.5 sm:grid-cols-3'>
                      <Field className='gap-1'>
                        <FieldLabel className='text-[11.5px] text-subtle'>{t('备注')}</FieldLabel>
                        <Input
                          value={draft.note}
                          disabled={busy}
                          autoComplete='off'
                          placeholder={t('例如：主力写代码、省钱备用')}
                          onChange={e => update({ note: e.currentTarget.value })}
                        />
                      </Field>
                      <Field className='gap-1'>
                        <FieldLabel className='text-[11.5px] text-subtle'>{t('客户端协议')}</FieldLabel>
                        <AgentSelect
                          label={t('客户端协议')}
                          value={draft.protocol}
                          disabled={busy || (client.protocols.length === 1 && client.protocols.includes(draft.protocol))}
                          options={client.protocols.map(v => ({ value: v, label: protocolLabel(v) }))}
                          onChange={protocol => update({
                            protocol,
                            ...(isGateway ? { baseUrl: gatewayUrlFor(client.id, store.gateway, protocol) } : {}),
                          })}
                        />
                      </Field>
                      {isGateway ? (
                        <Field className='gap-1'>
                          <FieldLabel className='text-[11.5px] text-subtle'>{t('自定义接口地址')}</FieldLabel>
                          <Input
                            value={draft.baseUrl}
                            disabled={busy}
                            autoComplete='off'
                            spellCheck={false}
                            className='font-mono text-xs'
                            onChange={e => update({ baseUrl: e.currentTarget.value })}
                          />
                        </Field>
                      ) : null}
                      {client.supportsToggle && native ? (
                        <div className='flex items-center justify-between gap-2 rounded-md border border-border bg-surface px-3 py-2 sm:col-span-3'>
                          <span className='text-xs text-foreground'>{t('启用此配置')}</span>
                          <Switch
                            checked={draft.enabled}
                            disabled={busy}
                            aria-label={t('启用此配置')}
                            onCheckedChange={enabled => update({ enabled })}
                          />
                        </div>
                      ) : null}
                    </CollapsibleContent>
                  </Collapsible>
                </section>

                {missingGatewayKey ? (
                  <Alert variant='warning' className='shrink-0'>{t('请先在「网关 Key」页创建并启用一把 Key')}</Alert>
                ) : isGateway && catalogError ? (
                  <Alert variant='warning' className='flex shrink-0 items-center justify-between gap-3'>
                    <span>{t('模型目录读取失败，可手动填写真实模型 ID。')} {catalogError}</span>
                    <Button variant='outline' size='xs' onClick={retryCatalog} disabled={busy}>{t('重试')}</Button>
                  </Alert>
                ) : isGateway && !catalogLoading && !catalog.length ? (
                  <Alert variant='warning' className='shrink-0'>{t('所选 Key 下没有可用的对话模型，请先启用模型或更换 Key。')}</Alert>
                ) : unavailableModels.length > 0 ? (
                  <Alert variant='warning' className='shrink-0'>
                    {t('部分已选模型已不可用或所选 Key 无权使用，请移除或更换 Key。')}
                    <code className='mt-1 block break-all'>{unavailableModels.join('、')}</code>
                  </Alert>
                ) : clientConflicts.length > 0 ? (
                  <Alert variant='warning' className='shrink-0 py-2 text-xs'>
                    {clientConflicts[0]}
                  </Alert>
                ) : null}

                <section className='agent-ws-stage'>
                  {isGateway && catalogLoading ? (
                    <Empty className='my-auto py-12'>
                      <Spinner className='size-5 text-primary' />
                      <span className='mt-2 text-xs text-subtle'>{t('正在读取网关模型与路由组目录…')}</span>
                    </Empty>
                  ) : isClaude ? (
                    <ClaudeMappingWorkspace
                      client={validationClient}
                      draft={draft}
                      catalog={catalog}
                      disabled={busy}
                      native={native}
                      defaultTier={claudeDefaultTier}
                      onDefaultTierChange={setClaudeDefaultTier}
                      update={update}
                    />
                  ) : validationClient.supportsModels ? (
                    <SplitModelsWorkspace
                      client={validationClient}
                      draft={draft}
                      catalog={catalog}
                      disabled={busy}
                      native={native}
                      catalogStale={catalogStale}
                      onSyncCatalog={() => update({ models: syncCatalogModels(validationClient, draft.models, catalog) })}
                      update={update}
                    />
                  ) : (
                    <SingleModelWorkspace
                      client={validationClient}
                      draft={draft}
                      catalog={catalog}
                      disabled={busy}
                      update={update}
                    />
                  )}
                </section>
                {error ? <Alert variant='destructive' className='shrink-0'>{error}</Alert> : null}
              </div>
            </div>
          ) : (
            <div className='agent-subpage-source'>
              <AgentSourceEditor
                files={sourceFiles}
                activePath={activeSourcePath}
                clientFormat={client.format}
                loading={sourceLoading}
                error={sourceError}
                disabled={saving}
                manualDirty={manualDirty}
                onSelectPath={setActiveSourcePath}
                onChangeText={handleSourceTextChange}
                onResetFromForm={handleResetSourceFromForm}
                onRetry={() => { void loadSourceFiles(prepareForSubmit(draft), retainedOverrides) }}
              />
              {error ? <Alert variant='destructive' className='mt-3 shrink-0'>{error}</Alert> : null}
            </div>
          )}
        </div>

        <footer className='agent-subpage-footer'>
            <span className='mr-auto truncate text-xs text-muted-foreground'>{summaryText}</span>
            <Button variant='outline' disabled={saving} onClick={() => void close()}>{t('取消')}</Button>
            {canApplyDirectly ? (
              <>
                {viewMode === 'visual' && !retainedOverrides.length ? (
                  <Button variant='outline' disabled={busy || (!creating && !dirty)} onClick={() => void saveOnly()}>
                    {saving ? t('保存中…') : t('仅保存')}
                  </Button>
                ) : null}
                <Button disabled={busy || (isGateway && catalogLoading)} onClick={() => void saveAndApply()}>
                  {saving ? <Spinner className='size-3.5' /> : null}
                  {saving ? t('应用中…') : t('保存并应用')}
                </Button>
              </>
            ) : native ? (
              <Button
                disabled={busy || (!dirty && !catalogStale && !manualDirty && !retainedOverrides.length)}
                onClick={() => void saveAndApply()}
              >
                {saving ? <Spinner className='size-3.5' /> : null}
                {saving ? t('保存中…') : t('保存')}
              </Button>
            ) : (
              <Button disabled={busy || (!creating && !dirty)} onClick={() => void saveOnly()}>
                {saving ? <Spinner className='size-3.5' /> : null}
                {saving ? t('保存中…') : t('保存')}
              </Button>
            )}
        </footer>
      </Card>

      <RiskConfirmDialog
        open={Boolean(pendingConfirm)}
        title={t('确认覆盖 {name} 中的已有条目？', { name: client.name })}
        description={t('继续应用会更新对应条目，原有配置文件会自动备份。')}
        warnings={pendingConfirm?.preview.confirmWarnings || []}
        preview={pendingConfirm?.preview || null}
        confirmLabel={t('覆盖并应用')}
        busy={saving}
        onConfirm={() => {
          if (pendingConfirm) {
            void executeApply(pendingConfirm.prepared, pendingConfirm.preview, pendingConfirm.overrides)
          }
        }}
        onClose={() => setPendingConfirm(null)}
      />
    </TooltipProvider>
  )
}
