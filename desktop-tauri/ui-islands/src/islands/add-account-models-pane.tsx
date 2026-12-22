/**
 * 「添加账号 / 新建自定义提供商」弹窗中的「模型列表」分栏。
 *
 * 统一覆盖三种场景：
 *   1. 新建自定义提供商（isCustom && customMode === 'create'）：
 *      用当前草稿连接参数（protocol / baseUrl / apiKey / noAuth / headers / proxy / userAgent）
 *      调用 POST /api/custom-providers/fetch-models 拉取上游模型，支持搜索、筛选、勾选、手动添加；
 *      勾选结果保存在 AddAccountSettingsProvider.customModelIds，提交创建时一并写入。
 *   2. 向已有自定义提供商追加账号（isCustom && customMode === 'existing'）：
 *      展示该提供商已有模型，并可拉取上游新模型或手动补充；新勾选的模型可在提交时一并导入。
 *   3. 内置 / 插件提供商添加账号（!isCustom）：
 *      展示该提供商当前已缓存模型及「新发现模型自动启用」全局开关（默认关闭）；
 *      若已有账号或支持无账号刷新，可直接刷新目录，并像自定义提供商一样搜索、勾选启停。
 */

import * as React from 'react'
import {
  Alert,
  Badge,
  Button,
  Checkbox,
  Input,
  SearchInput,
  SegmentedControl,
  Switch,
} from '@ui'
import { t } from '../i18n'
import { SettingGroup } from './accounts-settings-fields'
import {
  accountCountOf,
  accountRequest,
  describeError,
  markProviderModelsConfigured,
  shared,
  toast,
} from './add-account-bridge'
import { readCustomCreateDraft, type CustomMode } from './add-custom-provider'
import { useAddAccountProxy } from './add-account-proxy'
import { useAddAccountSettings } from './add-account-settings'
import type { ManageModel } from './models-custom-source'

export function normalizeModelKey(id: string): string {
  return id.trim().toLowerCase()
}

export function mergeUniqueModelIds(existing: readonly string[], incoming: readonly string[]): string[] {
  const seen = new Set<string>()
  const out: string[] = []
  for (const raw of [...existing, ...incoming]) {
    const id = String(raw ?? '').trim()
    const key = normalizeModelKey(id)
    if (!id || seen.has(key)) continue
    seen.add(key)
    out.push(id)
  }
  return out
}

export function effectiveBuiltinEnabled(
  model: Pick<ManageModel, 'id' | 'enabled'>,
  changes: Readonly<Record<string, boolean>>,
): boolean {
  return Object.hasOwn(changes, model.id) ? changes[model.id] : model.enabled
}

type FilterMode = 'all' | 'enabled' | 'disabled'

export function AddAccountModelsPane({
  isCustom,
  customMode,
  provider,
  providerLabel,
  busy,
}: {
  isCustom: boolean
  customMode: CustomMode
  provider: string
  providerLabel: string
  busy: boolean
}): React.ReactElement {
  if (isCustom) {
    return (
      <CustomModelsPane
        mode={customMode}
        providerId={provider}
        busy={busy}
      />
    )
  }
  return (
    <BuiltinModelsPane
      provider={provider}
      providerLabel={providerLabel}
      busy={busy}
    />
  )
}

function CustomModelsPane({
  mode,
  providerId,
  busy,
}: {
  mode: CustomMode
  providerId: string
  busy: boolean
}): React.ReactElement {
  const settings = useAddAccountSettings()
  const proxy = useAddAccountProxy()
  const [fetching, setFetching] = React.useState(false)
  const [fetched, setFetched] = React.useState(false)
  const [errorText, setErrorText] = React.useState('')
  const [upstreamIds, setUpstreamIds] = React.useState<string[]>([])
  const [manualInput, setManualInput] = React.useState('')
  const [keyword, setKeyword] = React.useState('')
  const [filter, setFilter] = React.useState<FilterMode>('all')

  const existingRecord = React.useMemo(
    () => (mode === 'existing' && providerId ? (shared().wbProviders?.customList?.() || []).find(item => item.id === providerId) : undefined),
    [mode, providerId],
  )
  const existingModelIds = React.useMemo(
    () => mergeUniqueModelIds(
      [],
      (existingRecord?.models || []).map(item => String(item?.id ?? '')),
    ),
    [existingRecord],
  )
  const existingSet = React.useMemo(
    () => new Set(existingModelIds.map(normalizeModelKey)),
    [existingModelIds],
  )

  const selectedSet = React.useMemo(
    () => new Set(settings.customModelIds.map(normalizeModelKey)),
    [settings.customModelIds],
  )

  const allDisplayIds = React.useMemo(
    () => mergeUniqueModelIds(
      mergeUniqueModelIds(existingModelIds, settings.customModelIds),
      upstreamIds,
    ),
    [existingModelIds, settings.customModelIds, upstreamIds],
  )

  const needle = keyword.trim().toLowerCase()
  const filteredIds = React.useMemo(() => {
    return allDisplayIds.filter(id => {
      const key = normalizeModelKey(id)
      const isAdded = existingSet.has(key)
      const isSelected = isAdded || selectedSet.has(key)
      if (filter === 'enabled' && !isSelected) return false
      if (filter === 'disabled' && isSelected) return false
      if (!needle) return true
      return id.toLowerCase().includes(needle)
    })
  }, [allDisplayIds, existingSet, selectedSet, filter, needle])

  const selectableFilteredIds = React.useMemo(
    () => filteredIds.filter(id => !existingSet.has(normalizeModelKey(id))),
    [filteredIds, existingSet],
  )

  function toggleModel(id: string, checked: boolean) {
    const key = normalizeModelKey(id)
    if (existingSet.has(key)) return
    settings.setModelsConfigured(true)
    settings.setCustomModelIds(prev => {
      if (checked) return mergeUniqueModelIds(prev, [id])
      return prev.filter(item => normalizeModelKey(item) !== key)
    })
  }

  function selectFiltered() {
    if (!selectableFilteredIds.length) return
    settings.setModelsConfigured(true)
    settings.setCustomModelIds(prev => mergeUniqueModelIds(prev, selectableFilteredIds))
  }

  function clearSelected() {
    settings.setModelsConfigured(true)
    settings.setCustomModelIds([])
  }

  function addManualModel() {
    const raw = manualInput.trim()
    if (!raw) return
    const items = raw.split(/[\n,]+/).map(item => item.trim()).filter(Boolean)
    if (!items.length) return
    const toAdd = items.filter(id => !existingSet.has(normalizeModelKey(id)))
    if (!toAdd.length) {
      toast(t('输入的模型已存在于当前列表中'), 'warn')
      setManualInput('')
      return
    }
    setUpstreamIds(prev => mergeUniqueModelIds(prev, toAdd))
    settings.setCustomModelIds(prev => mergeUniqueModelIds(prev, toAdd))
    settings.setModelsConfigured(true)
    setManualInput('')
  }

  async function fetchModels() {
    if (fetching || busy) return
    setErrorText('')
    let body: Record<string, unknown>
    if (mode === 'existing' && providerId) {
      body = { providerId }
    } else {
      const draft = readCustomCreateDraft()
      if (!draft.baseUrl) {
        setErrorText(t('请先在「连接与凭证」中填写 Base URL，再获取上游模型。'))
        return
      }
      if (draft.headersError) {
        setErrorText(draft.headersError)
        return
      }
      let proxyPayload: unknown = null
      try {
        proxyPayload = proxy.read()
      } catch (err) {
        setErrorText(describeError(err))
        return
      }
      body = {
        protocol: draft.protocol,
        baseUrl: draft.baseUrl,
        ...(draft.noAuth ? { noAuth: true } : draft.apiKey ? { apiKey: draft.apiKey } : {}),
        ...(draft.headers ? { headers: draft.headers } : {}),
        ...(proxyPayload ? { proxy: proxyPayload } : {}),
        ...(settings.userAgent.trim() ? { userAgent: settings.userAgent.trim() } : {}),
      }
    }

    setFetching(true)
    try {
      const data = await shared().wbProviders?.customRequest?.(
        'POST',
        '/api/custom-providers/fetch-models',
        body,
      ) as { models?: unknown[] } | null | undefined
      const ids = mergeUniqueModelIds(
        [],
        (Array.isArray(data?.models) ? data.models : []).map(item => String(item ?? '')),
      )
      setUpstreamIds(prev => mergeUniqueModelIds(ids, prev))
      setFetched(true)
      settings.setModelsConfigured(true)
      if (!ids.length) {
        toast(t('上游返回了空模型列表，可手动输入模型 ID 添加'), 'warn')
      } else {
        toast(t('已获取 {count} 个模型，请勾选需要启用的模型', { count: ids.length }), 'ok')
      }
    } catch (error) {
      const message = describeError(error)
      setErrorText(message)
      toast(t('获取模型失败：{reason}', { reason: message }), 'err')
    } finally {
      setFetching(false)
    }
  }

  const totalSelected = existingModelIds.length + settings.customModelIds.length

  return (
    <div className='acct-models-pane flex min-h-0 flex-1 flex-col gap-3.5'>
      <SettingGroup
        title={t('上游模型获取')}
        action={
          <Badge shape='tag' variant={settings.customModelIds.length > 0 ? 'brand' : 'secondary'}>
            {mode === 'existing'
              ? t('已有 {existing} · 待新增 {added}', { existing: existingModelIds.length, added: settings.customModelIds.length })
              : t('已选 {count} 个', { count: settings.customModelIds.length })}
          </Badge>
        }
      >
        <div className='flex flex-col gap-3 px-3.5 py-3'>
          <div className='flex flex-wrap items-center gap-2'>
            <Button
              type='button'
              size='sm'
              disabled={fetching || busy}
              onClick={() => { void fetchModels() }}
            >
              {fetching ? t('获取中…') : fetched ? t('重新获取上游模型') : t('从上游获取模型')}
            </Button>
            <div className='flex min-w-[200px] flex-1 items-center gap-1.5'>
              <Input
                type='text'
                value={manualInput}
                disabled={busy}
                placeholder={t('手动添加模型 ID（支持逗号分隔）')}
                onChange={event => setManualInput(event.currentTarget.value)}
                onKeyDown={event => {
                  if (event.key === 'Enter') {
                    event.preventDefault()
                    addManualModel()
                  }
                }}
              />
              <Button
                type='button'
                variant='outline'
                size='sm'
                disabled={busy || !manualInput.trim()}
                onClick={addManualModel}
              >
                {t('添加')}
              </Button>
            </div>
          </div>

          {errorText ? (
            <Alert variant='destructive'>{errorText}</Alert>
          ) : null}

          <p className='m-0 text-[12px] leading-relaxed text-muted-foreground'>
            {mode === 'create'
              ? t('默认不自动全选，按需勾选后再提交即可一并写入，提交后不再强制弹出获取模型窗口。')
              : t('已有模型保持不变，新勾选的模型会在添加账号时一并导入。')}
          </p>
        </div>
      </SettingGroup>

      <SettingGroup
        title={t('可选模型列表')}
        action={
          <span className='text-[11.5px] tabular-nums text-muted-foreground'>
            {t('已选 {selected} / 共 {total}', { selected: totalSelected, total: allDisplayIds.length })}
          </span>
        }
      >
        <div className='flex min-h-0 flex-1 flex-col gap-2.5 px-3.5 py-3'>
          <div className='flex shrink-0 flex-wrap items-center gap-2'>
            <SearchInput
              className='min-w-[180px] flex-1'
              placeholder={t('搜索模型 ID…')}
              value={keyword}
              onValueChange={setKeyword}
            />
            <SegmentedControl
              aria-label={t('按选中状态筛选')}
              value={filter}
              onValueChange={next => setFilter(next as FilterMode)}
              options={[
                { value: 'all', label: t('全部') },
                { value: 'enabled', label: t('已选') },
                { value: 'disabled', label: t('未选') },
              ]}
            />
            <Button
              type='button'
              variant='outline'
              size='xs'
              disabled={busy || !selectableFilteredIds.length}
              onClick={selectFiltered}
            >
              {t('全选当前')}
            </Button>
            <Button
              type='button'
              variant='ghost'
              size='xs'
              disabled={busy || !settings.customModelIds.length}
              onClick={clearSelected}
            >
              {t('清空')}
            </Button>
          </div>

          {allDisplayIds.length === 0 ? (
            <div className='rounded-md border border-dashed border-hairline px-4 py-8 text-center text-[12.5px] text-muted-foreground'>
              {t('点击上方「从上游获取模型」拉取列表，或直接手动输入模型 ID 添加。')}
            </div>
          ) : filteredIds.length === 0 ? (
            <div className='rounded-md border border-dashed border-hairline px-4 py-6 text-center text-[12.5px] text-muted-foreground'>
              {t('当前筛选条件下没有匹配的模型')}
            </div>
          ) : (
            <div className='min-h-0 flex-1 divide-y divide-hairline overflow-y-auto rounded-md border border-hairline bg-surface'>
              {filteredIds.map(id => {
                const key = normalizeModelKey(id)
                const isAdded = existingSet.has(key)
                const checked = isAdded || selectedSet.has(key)
                return (
                  <label
                    key={id}
                    className='flex cursor-pointer items-center gap-2.5 px-3 py-2 text-[12.5px] hover:bg-surface-2/60'
                  >
                    <Checkbox
                      checked={checked}
                      disabled={busy || isAdded}
                      onCheckedChange={next => toggleModel(id, next === true)}
                    />
                    <span className='min-w-0 flex-1 truncate font-mono text-[12px]' title={id}>
                      {id}
                    </span>
                    <Badge shape='tag' variant={isAdded ? 'secondary' : checked ? 'brand' : 'outline'}>
                      {isAdded ? t('已添加') : checked ? t('将启用') : t('未选')}
                    </Badge>
                  </label>
                )
              })}
            </div>
          )}
        </div>
      </SettingGroup>
    </div>
  )
}

function BuiltinModelsPane({
  provider,
  providerLabel,
  busy,
}: {
  provider: string
  providerLabel: string
  busy: boolean
}): React.ReactElement {
  const settings = useAddAccountSettings()
  const [loading, setLoading] = React.useState(true)
  const [refreshing, setRefreshing] = React.useState(false)
  const [saving, setSaving] = React.useState(false)
  const [savingAutoEnable, setSavingAutoEnable] = React.useState(false)
  const [errorText, setErrorText] = React.useState('')
  const [models, setModels] = React.useState<ManageModel[]>([])
  const [autoEnable, setAutoEnable] = React.useState(false)
  const [keyword, setKeyword] = React.useState('')
  const [filter, setFilter] = React.useState<FilterMode>('all')

  const hasExistingAccount = accountCountOf(provider) > 0

  const loadCatalog = React.useCallback(async () => {
    setLoading(true)
    setErrorText('')
    try {
      const getter = shared().workbuddyDesktop?.getModelManage
      const view = getter
        ? await getter()
        : await accountRequest('GET', '/api/models/manage') as import('./models-custom-source').ManageView | null
      const list = Array.isArray(view?.models)
        ? view.models.filter(item => item.provider === provider)
        : []
      setModels(list)
      setAutoEnable(view?.autoEnableNewModels === true)
    } catch (error) {
      setErrorText(describeError(error))
    } finally {
      setLoading(false)
    }
  }, [provider])

  React.useEffect(() => {
    void loadCatalog()
  }, [loadCatalog])

  async function handleToggleAutoEnable(next: boolean) {
    if (savingAutoEnable || busy) return
    const prev = autoEnable
    setAutoEnable(next)
    setSavingAutoEnable(true)
    try {
      const setter = shared().workbuddyDesktop?.setAutoEnableNewModels
      if (setter) {
        await setter(next)
      } else {
        await accountRequest('POST', '/api/models/auto-enable', { autoEnableNewModels: next })
      }
      toast(
        next
          ? t('已开启：刷新目录发现的新模型将自动启用')
          : t('已关闭：刷新目录发现的新模型将默认禁用，需手动勾选启用'),
        'ok',
      )
    } catch (error) {
      setAutoEnable(prev)
      toast(t('保存失败：{reason}', { reason: describeError(error) }), 'err')
    } finally {
      setSavingAutoEnable(false)
    }
  }

  async function handleRefreshCatalog() {
    if (refreshing || busy) return
    setRefreshing(true)
    setErrorText('')
    try {
      const refreshFn = shared().workbuddyDesktop?.refreshModels
      if (refreshFn) {
        await refreshFn({ accounts: {}, providers: [provider] })
      } else {
        await accountRequest('POST', '/api/models/refresh', { accounts: {}, providers: [provider] })
      }
      await loadCatalog()
      toast(t('已刷新「{name}」的模型目录', { name: providerLabel }), 'ok')
    } catch (error) {
      const message = describeError(error)
      setErrorText(message)
      toast(t('刷新失败：{reason}', { reason: message }), 'err')
    } finally {
      setRefreshing(false)
    }
  }

  function toggleModel(model: ManageModel, nextEnabled: boolean) {
    settings.setModelsConfigured(true)
    settings.setBuiltinModelChanges(prev => {
      const copy = { ...prev }
      if (nextEnabled === model.enabled) {
        delete copy[model.id]
      } else {
        copy[model.id] = nextEnabled
      }
      return copy
    })
  }

  function setFilteredEnabled(nextEnabled: boolean) {
    if (!filteredModels.length) return
    settings.setModelsConfigured(true)
    settings.setBuiltinModelChanges(prev => {
      const copy = { ...prev }
      for (const model of filteredModels) {
        if (nextEnabled === model.enabled) delete copy[model.id]
        else copy[model.id] = nextEnabled
      }
      return copy
    })
  }

  async function applyNow() {
    const entries = Object.entries(settings.builtinModelChanges)
    if (!entries.length || saving || busy) return
    setSaving(true)
    try {
      const items = entries.map(([id, enabled]) => ({ id, enabled }))
      const batchFn = shared().workbuddyDesktop?.setModelStatesBatch
      if (batchFn) {
        await batchFn({ provider, items })
      } else {
        await accountRequest('POST', '/api/models/state/batch', { provider, items })
      }
      settings.setBuiltinModelChanges({})
      settings.setModelsConfigured(true)
      markProviderModelsConfigured(provider)
      await loadCatalog()
      toast(t('✅ 已应用 {count} 项模型启停更改', { count: items.length }), 'ok')
    } catch (error) {
      toast(t('保存失败：{reason}', { reason: describeError(error) }), 'err')
    } finally {
      setSaving(false)
    }
  }

  const needle = keyword.trim().toLowerCase()
  const filteredModels = React.useMemo(() => {
    return models.filter(model => {
      const enabled = effectiveBuiltinEnabled(model, settings.builtinModelChanges)
      if (filter === 'enabled' && !enabled) return false
      if (filter === 'disabled' && enabled) return false
      if (!needle) return true
      return model.id.toLowerCase().includes(needle)
        || (model.name && model.name.toLowerCase().includes(needle))
    })
  }, [models, settings.builtinModelChanges, filter, needle])

  const enabledCount = React.useMemo(
    () => models.filter(model => effectiveBuiltinEnabled(model, settings.builtinModelChanges)).length,
    [models, settings.builtinModelChanges],
  )
  const pendingCount = Object.keys(settings.builtinModelChanges).length

  return (
    <div className='acct-models-pane flex min-h-0 flex-1 flex-col gap-3.5'>
      <SettingGroup
        title={t('新发现模型策略')}
        action={
          <Badge shape='tag' variant={autoEnable ? 'warning' : 'secondary'}>
            {autoEnable ? t('自动启用') : t('手动勾选')}
          </Badge>
        }
      >
        <div className='flex items-center justify-between gap-3 px-3.5 py-3'>
          <div className='min-w-0'>
            <div className='text-[13px] font-medium text-foreground'>{t('新发现模型自动启用')}</div>
            <p className='mt-0.5 mb-0 text-[12px] leading-relaxed text-muted-foreground'>
              {t('默认关闭：自动或手动刷新目录发现的新模型保持禁用状态，需要你手动勾选后才会对外提供。')}
            </p>
          </div>
          <Switch
            checked={autoEnable}
            disabled={busy || savingAutoEnable}
            aria-label={t('新发现模型自动启用')}
            onCheckedChange={next => { void handleToggleAutoEnable(next) }}
          />
        </div>
      </SettingGroup>

      <SettingGroup
        title={t('{name} 模型列表', { name: providerLabel })}
        action={
          <span className='text-[11.5px] tabular-nums text-muted-foreground'>
            {t('已启用 {enabled} / 共 {total}', { enabled: enabledCount, total: models.length })}
          </span>
        }
      >
        <div className='flex min-h-0 flex-1 flex-col gap-2.5 px-3.5 py-3'>
          <div className='flex shrink-0 flex-wrap items-center gap-2'>
            <Button
              type='button'
              variant='outline'
              size='sm'
              disabled={busy || refreshing || loading}
              onClick={() => { void handleRefreshCatalog() }}
            >
              {refreshing ? t('刷新中…') : t('刷新模型目录')}
            </Button>
            {pendingCount > 0 ? (
              <Button
                type='button'
                size='sm'
                disabled={busy || saving}
                onClick={() => { void applyNow() }}
              >
                {saving ? t('应用中…') : t('立即应用 ({count})', { count: pendingCount })}
              </Button>
            ) : null}
            <div className='mr-auto' />
            <Button
              type='button'
              variant='outline'
              size='xs'
              disabled={busy || !filteredModels.length}
              onClick={() => setFilteredEnabled(true)}
            >
              {t('启用当前')}
            </Button>
            <Button
              type='button'
              variant='ghost'
              size='xs'
              disabled={busy || !filteredModels.length}
              onClick={() => setFilteredEnabled(false)}
            >
              {t('禁用当前')}
            </Button>
          </div>

          <div className='flex flex-wrap items-center gap-2'>
            <SearchInput
              className='min-w-[180px] flex-1'
              placeholder={t('搜索模型 ID…')}
              value={keyword}
              onValueChange={setKeyword}
            />
            <SegmentedControl
              aria-label={t('按启用状态筛选')}
              value={filter}
              onValueChange={next => setFilter(next as FilterMode)}
              options={[
                { value: 'all', label: t('全部') },
                { value: 'enabled', label: t('已启用') },
                { value: 'disabled', label: t('已禁用') },
              ]}
            />
          </div>

          {errorText ? <Alert variant='destructive'>{errorText}</Alert> : null}

          {loading ? (
            <div className='rounded-md border border-hairline px-4 py-8 text-center text-[12.5px] text-muted-foreground'>
              {t('正在加载模型列表…')}
            </div>
          ) : models.length === 0 ? (
            <div className='rounded-md border border-dashed border-hairline px-4 py-8 text-center text-[12.5px] text-muted-foreground'>
              {hasExistingAccount
                ? t('当前还没有缓存模型，点击上方「刷新模型目录」即可从上游拉取。')
                : t('这是该提供商的首个账号，完成登录后可自动获取模型目录，并按需勾选要启用的模型。')}
            </div>
          ) : filteredModels.length === 0 ? (
            <div className='rounded-md border border-dashed border-hairline px-4 py-6 text-center text-[12.5px] text-muted-foreground'>
              {t('当前筛选条件下没有匹配的模型')}
            </div>
          ) : (
            <div className='min-h-0 flex-1 divide-y divide-hairline overflow-y-auto rounded-md border border-hairline bg-surface'>
              {filteredModels.map(model => {
                const enabled = effectiveBuiltinEnabled(model, settings.builtinModelChanges)
                const modified = Object.hasOwn(settings.builtinModelChanges, model.id)
                return (
                  <label
                    key={model.id}
                    className='flex cursor-pointer items-center gap-2.5 px-3 py-2 text-[12.5px] hover:bg-surface-2/60'
                  >
                    <Checkbox
                      checked={enabled}
                      disabled={busy || saving}
                      onCheckedChange={next => toggleModel(model, next === true)}
                    />
                    <span className='min-w-0 flex-1 truncate font-mono text-[12px]' title={model.id}>
                      {model.id}
                    </span>
                    <Badge shape='tag' variant={enabled ? (modified ? 'brand' : 'success') : 'outline'}>
                      {enabled ? t('已启用') : t('已禁用')}
                    </Badge>
                  </label>
                )
              })}
            </div>
          )}

          {pendingCount > 0 ? (
            <p className='m-0 text-[12px] text-muted-foreground'>
              {t('有 {count} 项未保存更改：可点击「立即应用」，或在完成添加账号时自动生效。', { count: pendingCount })}
            </p>
          ) : null}
        </div>
      </SettingGroup>
    </div>
  )
}
