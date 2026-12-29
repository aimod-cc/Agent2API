import { useEffect, useMemo, useState } from 'react'
import {
  normalizeRoutingModel,
  type RouteGroup,
  type RoutingWorkspace,
} from '../core/api'
import { t } from '../core/i18n'
import { BottomSheet, EmptyBlock, ListGroup, ListItem, SearchField, SectionHeader, TonalChip } from '../ui/components'
import { GlyphIcon } from '../ui/icons'

export type RoutingActiveScope =
  | { kind: 'global' }
  | { kind: 'model'; model: string }
  | { kind: 'group'; id: string }

const MODEL_CTRL_RE = /[\u0000-\u001f\u007f-\u009f]/

export function RoutingConfirmSheet({
  open,
  title,
  description,
  confirmLabel,
  destructive = false,
  busy = false,
  onConfirm,
  onClose,
}: {
  open: boolean
  title: string
  description: string
  confirmLabel: string
  destructive?: boolean
  busy?: boolean
  onConfirm: () => void
  onClose: () => void
}) {
  return (
    <BottomSheet
      open={open}
      title={title}
      onClose={() => { if (!busy) onClose() }}
      footer={
        <>
          <button
            type='button'
            className='fc-btn is-tonal'
            style={{ flex: 1 }}
            disabled={busy}
            onClick={onClose}
          >
            {t('取消')}
          </button>
          <button
            type='button'
            className={`fc-btn ${destructive ? 'is-danger' : 'is-primary'}`}
            style={{ flex: 1 }}
            disabled={busy}
            onClick={onConfirm}
          >
            {busy ? t('处理中…') : confirmLabel}
          </button>
        </>
      }
    >
      <div style={{ fontSize: 13.5, lineHeight: 1.55, color: 'var(--fc-text-secondary)' }}>
        {description}
      </div>
    </BottomSheet>
  )
}

export function RoutingScopeSheet({
  open,
  activeScope,
  configuredModels,
  dirtyModels,
  extraModels,
  groups,
  dirtyGroups,
  onSelect,
  onCreateModel,
  onClose,
}: {
  open: boolean
  activeScope: RoutingActiveScope
  configuredModels: string[]
  dirtyModels: ReadonlySet<string>
  extraModels: string[]
  groups: RouteGroup[]
  dirtyGroups: ReadonlySet<string>
  onSelect: (next: RoutingActiveScope) => void
  onCreateModel: () => void
  onClose: () => void
}) {
  const [search, setSearch] = useState('')
  const query = search.trim().toLowerCase()

  useEffect(() => {
    if (open) setSearch('')
  }, [open])

  const groupModelSet = useMemo(
    () => new Set(groups.map(g => normalizeRoutingModel(g.model))),
    [groups],
  )

  const configuredSet = useMemo(
    () => new Set(configuredModels.map(normalizeRoutingModel)),
    [configuredModels],
  )

  const models = useMemo(() => {
    const map = new Map<string, string>()
    for (const model of configuredModels) {
      const k = normalizeRoutingModel(model)
      if (k && !groupModelSet.has(k)) map.set(k, model)
    }
    for (const model of extraModels) {
      const k = normalizeRoutingModel(model)
      if (k && !groupModelSet.has(k) && !map.has(k)) map.set(k, model)
    }
    return [...map.values()].filter(m => !query || m.toLowerCase().includes(query))
  }, [configuredModels, extraModels, groupModelSet, query])

  const filteredGroups = useMemo(
    () =>
      groups.filter(
        g =>
          !query ||
          g.name.toLowerCase().includes(query) ||
          g.model.toLowerCase().includes(query),
      ),
    [groups, query],
  )

  const showGlobal = !query || t('全局默认').toLowerCase().includes(query)
  const isGlobalActive = activeScope.kind === 'global'

  const pick = (next: RoutingActiveScope) => {
    onSelect(next)
    onClose()
  }

  return (
    <BottomSheet
      open={open}
      title={t('选择路由作用域')}
      onClose={onClose}
      fixedHeader={
        <SearchField
          inSheet
          value={search}
          onChange={setSearch}
          placeholder={t('搜索模型或路由组')}
        />
      }
      footer={
        <button
          type='button'
          className='fc-btn is-primary'
          style={{ width: '100%' }}
          onClick={() => {
            onClose()
            onCreateModel()
          }}
        >
          <GlyphIcon name='plus' size={16} />
          <span>{t('新增模型路由')}</span>
        </button>
      }
    >
      {showGlobal ? (
        <>
          <SectionHeader title={t('默认规则')} />
          <ListGroup>
            <ListItem
              icon='globe'
              title={t('全局默认')}
              subtitle={t('所有未单独配置的模型均沿用此规则')}
              trailing={
                <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                  {dirtyModels.has('') ? <TonalChip tone='warning'>{t('未保存')}</TonalChip> : null}
                  {isGlobalActive ? (
                    <span style={{ color: 'var(--fc-primary)', display: 'inline-flex' }}>
                      <GlyphIcon name='check' size={18} />
                    </span>
                  ) : null}
                </div>
              }
              onClick={() => pick({ kind: 'global' })}
            />
          </ListGroup>
        </>
      ) : null}

      {models.length > 0 ? (
        <>
          <SectionHeader
            title={t('模型路由')}
            trailing={<TonalChip>{models.length}</TonalChip>}
          />
          <ListGroup>
            {models.map(model => {
              const key = normalizeRoutingModel(model)
              const active =
                activeScope.kind === 'model' && normalizeRoutingModel(activeScope.model) === key
              const isConfigured = configuredSet.has(key)
              const isDirty = dirtyModels.has(key)
              return (
                <ListItem
                  key={key}
                  icon='route'
                  title={<span className='fc-mono'>{model}</span>}
                  subtitle={isConfigured ? t('独立配置') : t('继承全局')}
                  trailing={
                    <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                      {isDirty ? <TonalChip tone='warning'>{t('未保存')}</TonalChip> : null}
                      {active ? (
                        <span style={{ color: 'var(--fc-primary)', display: 'inline-flex' }}>
                          <GlyphIcon name='check' size={18} />
                        </span>
                      ) : null}
                    </div>
                  }
                  onClick={() => pick({ kind: 'model', model: key })}
                />
              )
            })}
          </ListGroup>
        </>
      ) : null}

      {filteredGroups.length > 0 ? (
        <>
          <SectionHeader
            title={t('自定义路由组')}
            trailing={<TonalChip>{filteredGroups.length}</TonalChip>}
          />
          <ListGroup>
            {filteredGroups.map(group => {
              const active = activeScope.kind === 'group' && activeScope.id === group.id
              const includedCount = group.members.filter(m => m.included).length
              const isDirty = dirtyGroups.has(group.id)
              return (
                <ListItem
                  key={group.id}
                  icon='cube'
                  title={group.name}
                  subtitle={`${group.model} · ${t('{n} 项参与', { n: includedCount })}`}
                  trailing={
                    <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                      {isDirty ? <TonalChip tone='warning'>{t('未保存')}</TonalChip> : null}
                      {active ? (
                        <span style={{ color: 'var(--fc-primary)', display: 'inline-flex' }}>
                          <GlyphIcon name='check' size={18} />
                        </span>
                      ) : null}
                    </div>
                  }
                  onClick={() => pick({ kind: 'group', id: group.id })}
                />
              )
            })}
          </ListGroup>
        </>
      ) : null}

      {!showGlobal && models.length === 0 && filteredGroups.length === 0 ? (
        <EmptyBlock icon='route' title={t('没有匹配的模型或路由组')} />
      ) : null}
    </BottomSheet>
  )
}

export function RoutingCreateModelSheet({
  open,
  workspace,
  groups,
  busy,
  onOpenExisting,
  onCreate,
  onClose,
}: {
  open: boolean
  workspace: RoutingWorkspace | null
  groups: RouteGroup[]
  busy: boolean
  onOpenExisting: (model: string) => void
  onCreate: (model: string) => Promise<boolean>
  onClose: () => void
}) {
  const [input, setInput] = useState('')
  const [error, setError] = useState('')

  useEffect(() => {
    if (open) {
      setInput('')
      setError('')
    }
  }, [open])

  const groupModels = useMemo(
    () => new Set(groups.map(g => normalizeRoutingModel(g.model))),
    [groups],
  )
  const configuredSet = useMemo(
    () => new Set((workspace?.configuredModels || []).map(normalizeRoutingModel)),
    [workspace?.configuredModels],
  )

  const normalizedInput = normalizeRoutingModel(input)
  const query = normalizedInput

  const candidates = useMemo(() => {
    const lastUsed = workspace?.modelLastUsed || {}
    const list = (workspace?.models || []).filter(m => {
      const k = normalizeRoutingModel(m)
      return k && !groupModels.has(k)
    })
    list.sort((a, b) => {
      const ta = lastUsed[a] || lastUsed[normalizeRoutingModel(a)] || 0
      const tb = lastUsed[b] || lastUsed[normalizeRoutingModel(b)] || 0
      if (ta !== tb) return tb - ta
      return a.localeCompare(b)
    })
    return list.filter(m => !query || m.toLowerCase().includes(query))
  }, [workspace?.models, workspace?.modelLastUsed, groupModels, query])

  const validateAndSubmit = async (rawModel: string) => {
    if (busy) return
    const model = normalizeRoutingModel(rawModel)
    if (!model) {
      setError(t('请输入或选择模型名称'))
      return
    }
    if (MODEL_CTRL_RE.test(rawModel) || Array.from(model).length > 256) {
      setError(t('模型 ID 格式不正确'))
      return
    }
    if (groupModels.has(model)) {
      setError(t('此模型 ID 已被自定义路由组占用'))
      return
    }
    if (configuredSet.has(model)) {
      onOpenExisting(model)
      onClose()
      return
    }
    setError('')
    const ok = await onCreate(model)
    if (ok) onClose()
  }

  return (
    <BottomSheet
      open={open}
      title={t('新增模型路由')}
      onClose={() => { if (!busy) onClose() }}
      fixedHeader={
        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <SearchField
            inSheet
            value={input}
            onChange={v => {
              setInput(v)
              if (error) setError('')
            }}
            placeholder={t('搜索或直接输入模型 ID')}
          />
          {error ? (
            <div style={{ fontSize: 12, color: 'var(--fc-danger)', padding: '0 4px' }}>{error}</div>
          ) : null}
        </div>
      }
      footer={
        <>
          <button
            type='button'
            className='fc-btn is-tonal'
            style={{ flex: 1 }}
            disabled={busy}
            onClick={onClose}
          >
            {t('取消')}
          </button>
          <button
            type='button'
            className='fc-btn is-primary'
            style={{ flex: 2 }}
            disabled={busy || !normalizedInput}
            onClick={() => void validateAndSubmit(input)}
          >
            {busy
              ? t('创建中…')
              : configuredSet.has(normalizedInput)
                ? t('打开已有配置')
                : t('创建独立配置')}
          </button>
        </>
      }
    >
      {candidates.length === 0 ? (
        <EmptyBlock
          icon='route'
          title={normalizedInput ? t('未在目录中找到匹配模型') : t('暂无可选模型')}
          description={
            normalizedInput
              ? t('可直接点击下方「创建独立配置」为该模型建立规则')
              : t('请先在账号页添加账号或手动输入模型 ID')
          }
        />
      ) : (
        <ListGroup>
          {candidates.slice(0, 120).map(model => {
            const key = normalizeRoutingModel(model)
            const exists = configuredSet.has(key)
            return (
              <ListItem
                key={key}
                title={<span className='fc-mono'>{model}</span>}
                subtitle={exists ? t('已有独立配置') : t('继承全局')}
                trailing={
                  <TonalChip tone={exists ? 'primary' : 'neutral'}>
                    {exists ? t('打开') : t('创建')}
                  </TonalChip>
                }
                onClick={() => void validateAndSubmit(model)}
              />
            )
          })}
        </ListGroup>
      )}
    </BottomSheet>
  )
}
