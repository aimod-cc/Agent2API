import * as React from 'react'
import {
  Alert, Button, Card, CardContent, CardHeader, CardTitle, Dialog, DialogBody, DialogContent,
  DialogFooter, DialogHeader, DialogTitle, Empty, Field, FieldDescription, FieldLabel, Input,
  MultiSelect, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Spinner, Switch,
  confirmDialog,
} from '@ui'
import { t } from '../i18n'
import { SearchableSelect } from '../../../ui-shared/searchable-select'
import { usePageRefreshTimer } from '../../../ui-shared/page-auto-refresh-timer'
import { providerKeyDrafts, providerKeysPayload, providerReady } from '../../../ui-shared/tools-provider-keys'
import { ProviderKeyList, ProviderKeysEditor } from '../../../ui-shared/tools-provider-keys-view'
import { callJson } from './assistant-state'
import { openExternal } from './update-shared'
import {
  PROVIDER_KEY_PAGES, clearProviderKey, clearVision, fetchProviders, fetchSelection, fetchVision,
  formatTime, saveProvider, saveSelection, saveVision, testProvider, testVision,
  type LongQueryPolicy, type ProviderRow, type ProviderSelection, type ProviderTestResult,
  type VisionConfig as VisionConfigRow, type VisionKeyOption,
} from './tools-data'

const LONG_QUERY_POLICY_LABEL: Record<LongQueryPolicy, string> = {
  truncate: t('自动截断后搜索（推荐）'),
  skip: t('跳过超限提供商'),
  error: t('保留报错提示'),
}

/* ─── 网络搜索：上游提供商 ─────────────────────────────────── */

/** 稳定错误码 → 界面文案（代码是后端口径，文案是中文键，便于扫描进词典） */
const TEST_FAILURE_TEXT: Record<string, string> = {
  invalid_provider_key: t('密钥或账号登录态无效'),
  quota_exhausted: t('额度已用完'),
  rate_limited: t('触发上游限流'),
  timed_out: t('上游请求超时'),
  no_results: t('上游没有返回结果'),
  provider_unavailable: t('提供商暂不可用或配置有误'),
  configuration: t('搜索来源配置不完整'),
  permission_denied: t('当前网关 Key 无权使用所选账号搜索来源'),
  invalid_input: t('请求参数无效'),
}

function testFailureText(result: ProviderTestResult): string {
  const text = result.code ? TEST_FAILURE_TEXT[result.code] : ''
  if (result.code === 'quota_exhausted' || result.code === 'rate_limited') {
    return [text, result.reset_at ? t('恢复时间：{time}', { time: formatTime(result.reset_at) })
      : result.code === 'quota_exhausted' ? t('上游未提供恢复时间') : ''].filter(Boolean).join(' · ')
  }
  return result.error ? t(result.error) : text || t('连接测试失败')
}

export function WebSearchConfig() {
  const [providers, setProviders] = React.useState<ProviderRow[]>([])
  const [selection, setSelection] = React.useState<ProviderSelection>({
    search_providers: [],
    fetch_provider: 'tavily',
    max_global_sources: 200,
    long_query_policy: 'truncate',
  })
  const [maxGlobalDraft, setMaxGlobalDraft] = React.useState('200')
  const [loading, setLoading] = React.useState(true)
  const [saving, setSaving] = React.useState(false)
  const [error, setError] = React.useState('')
  const [notice, setNotice] = React.useState('')
  const [testing, setTesting] = React.useState('')
  const [editing, setEditing] = React.useState<ProviderRow | null>(null)

  /**
   * `silent` = 只刷新数据、不切换到「正在加载」骨架。
   *
   * 开关提供商、清密钥这类「就地更新」必须走 silent：切骨架会把整块配置
   * 卸载重挂，页面高度瞬间归零，浏览器就把滚动位置拉回顶部 —— 用户点一下
   * 开关，页面自己跳回最上面。
   */
  const load = React.useCallback(async (silent = false) => {
    if (!silent) setLoading(true)
    setError('')
    try {
      const [providersResult, selectionResult] = await Promise.all([fetchProviders(), fetchSelection()])
      setProviders(providersResult || [])
      setSelection({
        ...selectionResult,
        max_global_sources: selectionResult.max_global_sources ?? 200,
        long_query_policy: selectionResult.long_query_policy || 'truncate',
      })
      setMaxGlobalDraft(String(selectionResult.max_global_sources ?? 200))
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      if (!silent) setLoading(false)
    }
  }, [])

  React.useEffect(() => { void load() }, [load])
  usePageRefreshTimer(async () => {
    try { setProviders(await fetchProviders()) } catch {}
  }, !loading && !testing, 15_000)

  const options = providers.filter(provider => provider.supports_search !== false)
    .map(provider => ({ value: provider.provider, label: provider.display_name }))
  const fetchOptions = providers.filter(provider => provider.supports_fetch !== false)
    .map(provider => ({ value: provider.provider, label: provider.display_name }))
  const selected = new Set(selection.search_providers)
  // 选择范围和可用状态分开：密钥或账号配置失效时，明确显示会跳过哪些来源。
  const readySelected = providers.filter(provider => selected.has(provider.provider) && providerReady(provider))
  const missing = providers.filter(provider => selected.has(provider.provider) && !providerReady(provider))
  const aggregateReady = readySelected.length > 0
  const readyNames = readySelected.map(provider => provider.display_name).join(', ')
  const missingNames = missing.map(provider => provider.display_name).join(', ')

  const saveProviders = async () => {
    if (!selection.search_providers.length) { setError(t('批量网页搜索至少选择一个提供商')); return }
    const maxGlobal = Number(maxGlobalDraft.trim())
    if (!Number.isInteger(maxGlobal) || maxGlobal < 20 || maxGlobal > 1000) {
      setError(t('单次汇总总条数上限需在 20～1000 之间'))
      return
    }
    setSaving(true); setError(''); setNotice('')
    try {
      const next = await saveSelection({ ...selection, max_global_sources: maxGlobal })
      setSelection(next)
      setMaxGlobalDraft(String(next.max_global_sources ?? maxGlobal))
      setNotice(t('能力提供商配置已保存'))
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      setSaving(false)
    }
  }

  const toggle = async (provider: ProviderRow, enabled: boolean) => {
    setError('')
    try {
      await saveProvider(provider.provider, { enabled })
      await load(true)
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    }
  }

  const test = async (provider: ProviderRow, operation: 'search' | 'fetch' = 'search') => {
    setTesting(`${provider.provider}:${operation}`); setError(''); setNotice('')
    try {
      const result = await testProvider(provider.provider, undefined, operation)
      if (result.success) {
        setNotice(operation === 'fetch'
          ? t('抓取测试成功：{count} 个页面，耗时 {duration}ms', { count: result.result_count ?? 0, duration: result.duration_ms ?? 0 })
          : t('连接成功：{count} 条结果，耗时 {duration}ms', { count: result.result_count ?? 0, duration: result.duration_ms ?? 0 }))
      } else {
        setError(testFailureText(result))
      }
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      try { setProviders(await fetchProviders()) } catch {}
      setTesting('')
    }
  }

  const clearKey = async (provider: ProviderRow) => {
    setError(''); setNotice('')
    try {
      await clearProviderKey(provider.provider)
      setNotice(t('密钥已清除'))
      await load(true)
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    }
  }

  if (loading) return <div className='flex items-center gap-2 p-4 text-sm text-subtle'><Spinner />{t('正在加载工具服务配置…')}</div>

  return <Card>
    <CardHeader><CardTitle>{t('上游提供商配置')}</CardTitle></CardHeader>
    <CardContent className='flex flex-col gap-4'>
      <p className='text-xs text-subtle'>{t('配置搜索与抓取所使用的上游提供商。调用方不再传递 provider，运行时始终使用这里保存的设置。')}</p>
      <Alert>{t('上游提供商配置由各接入协议共享，改动后所有协议同时生效。')}</Alert>
      {error && <Alert variant='destructive' className='whitespace-pre-wrap'>{error}</Alert>}
      {notice && <Alert variant='success'>{notice}</Alert>}

      <div className='grid grid-cols-1 gap-4 md:grid-cols-2'>
        <Field>
          <FieldLabel>{t('批量网页搜索提供商')}</FieldLabel>
          <MultiSelect value={selection.search_providers} onValueChange={value => setSelection(current => ({ ...current, search_providers: value }))}
            options={options} placeholder={t('请选择提供商')} aria-label={t('批量网页搜索提供商')} />
          <FieldDescription>{t('支持多选。每次搜索会并发调用所选提供商并合并重复来源。')}</FieldDescription>
        </Field>
        <Field>
          <FieldLabel>{t('批量网页抓取提供商')}</FieldLabel>
          <SearchableSelect value={selection.fetch_provider} options={fetchOptions} className='w-full'
            displayValue={fetchOptions.find(option => option.value === selection.fetch_provider)?.label || selection.fetch_provider}
            aria-label={t('批量网页抓取提供商')} searchPlaceholder={t('搜索提供商')}
            onValueChange={fetch_provider => setSelection(current => ({ ...current, fetch_provider }))} />
          <FieldDescription>{t('仅支持单选，默认为 Tavily。')}</FieldDescription>
        </Field>
        <Field>
          <FieldLabel>{t('单次汇总总条数上限')}</FieldLabel>
          <Input type='number' min={20} max={1000} value={maxGlobalDraft}
            onChange={event => setMaxGlobalDraft(event.currentTarget.value)} />
          <FieldDescription>{t('单次调用去重合并后最多保留的来源数（20～1000，默认 200）。')}</FieldDescription>
        </Field>
        <Field>
          <FieldLabel>{t('搜索词超长处理')}</FieldLabel>
          <Select value={selection.long_query_policy || 'truncate'}
            onValueChange={value => {
              if (value === 'truncate' || value === 'skip' || value === 'error') {
                setSelection(current => ({ ...current, long_query_policy: value }))
              }
            }}>
            <SelectTrigger className='w-full'>
              <SelectValue>{LONG_QUERY_POLICY_LABEL[selection.long_query_policy || 'truncate']}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value='truncate'>{LONG_QUERY_POLICY_LABEL.truncate}</SelectItem>
              <SelectItem value='skip'>{LONG_QUERY_POLICY_LABEL.skip}</SelectItem>
              <SelectItem value='error'>{LONG_QUERY_POLICY_LABEL.error}</SelectItem>
            </SelectContent>
          </Select>
          <FieldDescription>{t('超出提供商字数限制（如 Kiro 200 字、Tavily 400 字、Firecrawl 500 字）时的策略。')}</FieldDescription>
        </Field>
      </div>
      <div><Button disabled={saving} onClick={() => void saveProviders()}>{saving ? <Spinner /> : null}{t('保存能力配置')}</Button></div>

      {aggregateReady
        ? <Alert variant='success'>{missing.length
          ? t('批量网页搜索可用：将使用 {ready}，暂不可用的 {missing} 会自动跳过。', { ready: readyNames, missing: missingNames })
          : t('批量网页搜索可用：所选来源均已启用并配置完成。')}</Alert>
        : <Alert variant='warning'>{t('批量网页搜索不可用：请启用来源并配置密钥或绑定可用账号。')}</Alert>}
      <p className='text-xs text-subtle'>{t('已有账号来源会使用绑定账号的额度与出网设置；是否支持网页抓取取决于对应插件的能力声明。')}</p>

      <div className='grid grid-cols-1 gap-3 md:grid-cols-2 xl:grid-cols-4'>
        {providers.map(provider => {
          const canSearch = provider.supports_search !== false
          const canFetch = provider.supports_fetch === true
          const accountCapLabel = canSearch && canFetch
            ? t('搜索 / 抓取')
            : canFetch
              ? t('仅抓取')
              : t('仅搜索')
          return <div key={provider.provider} className='flex flex-col gap-2 rounded-md border border-border p-3'>
          <div className='flex items-center gap-2'>
            <span className='font-semibold'>{provider.display_name}</span>
            <Switch className='ml-auto' checked={provider.enabled} disabled={provider.available === false && !provider.enabled} onCheckedChange={checked => void toggle(provider, checked === true)} aria-label={t('启用')} />
          </div>
          <div className='flex flex-wrap gap-1.5 text-[11px]'>
            <span className={provider.configured ? 'text-success' : 'text-subtle'}>{provider.configured ? t('已配置') : t('未配置')}</span>
            <span className='text-subtle'>·</span>
            <span className={provider.enabled ? 'text-primary' : 'text-subtle'}>{provider.enabled ? t('已启用') : t('已停用')}</span>
          </div>
          <div className='text-[11.5px] text-subtle'>
            {provider.auth_type === 'account' ? <>
              <div>{t('已有账号')} · {accountCapLabel}</div>
              <div>{t('绑定账号')}: <span className='text-foreground'>{provider.account_name || t('未选择账号')}</span></div>
              {provider.unavailable_reason ? <div className='mt-1 text-warning'>{t(provider.unavailable_reason)}</div> : null}
            </> : <ProviderKeyList provider={provider} />}
            {canSearch ? (
              provider.supports_max_results && provider.max_results
                ? <div>{t('单次最多 {count} 条', { count: provider.max_results })}</div>
                : provider.supports_max_results === false ? <div>{t('固定返回条数')}</div> : null
            ) : null}
            {canSearch && provider.max_query_chars ? <div>{t('每条搜索词最多 {count} 字', { count: provider.max_query_chars })}</div> : null}
            {provider.auth_type === 'account' && canFetch && provider.max_fetch_urls
              ? <div>{t('单批最多抓取 {count} 个网址', { count: provider.max_fetch_urls })}</div> : null}
            <div>{t('更新时间')}: {formatTime(provider.updated_at)}</div>
          </div>
          <div className='mt-auto flex flex-wrap gap-1.5'>
            <Button size='sm' variant='outline' onClick={() => setEditing(provider)}>{t('编辑')}</Button>
            {canSearch ? <Button size='sm' variant='outline' disabled={!provider.configured || Boolean(testing)} onClick={() => void test(provider, 'search')}>
              {testing === `${provider.provider}:search` ? <Spinner /> : null}{t('测试连接')}
            </Button> : null}
            {provider.auth_type === 'account' && canFetch ? <Button size='sm' variant='outline' disabled={!provider.configured || Boolean(testing)} onClick={() => void test(provider, 'fetch')}>
              {testing === `${provider.provider}:fetch` ? <Spinner /> : null}{t('测试抓取')}
            </Button> : null}
            {provider.auth_type !== 'account' ? <Button size='sm' variant='ghost' disabled={!provider.configured} onClick={() => {
              void confirmDialog(t('确定清除提供商 {name} 的全部 API Key？清除后该提供商将不可用，直到重新保存新密钥。', { name: provider.display_name }), { destructive: true })
                .then(ok => { if (ok) void clearKey(provider) })
            }}>{t('清除密钥')}</Button> : null}
          </div>
        </div>})}
        {!providers.length && <Empty>{t('没有可配置的提供商')}</Empty>}
      </div>
    </CardContent>
    {editing && <ProviderDialog provider={providers.find(provider => provider.provider === editing.provider) || editing}
      onClose={() => setEditing(null)} onSaved={() => { setEditing(null); void load(true) }}
      onRefresh={async () => { setProviders(await fetchProviders()) }} />}
  </Card>
}

function ProviderDialog({ provider, onClose, onSaved, onRefresh }: {
  provider: ProviderRow; onClose: () => void; onSaved: () => void; onRefresh: () => Promise<void>
}) {
  const [keyDrafts, setKeyDrafts] = React.useState(() => providerKeyDrafts(provider))
  const [checking, setChecking] = React.useState('')
  const [notice, setNotice] = React.useState('')
  const [accountId, setAccountId] = React.useState(provider.account_id || '')
  const isAccount = provider.auth_type === 'account'
  const accounts = (provider.accounts || []).filter(account => account.enabled)
  const accountLabel = accounts.find(account => account.id === accountId)?.name
    || (accountId ? t('已绑定账号不可用，请重新选择') : t('未选择账号'))
  const [enabled, setEnabled] = React.useState(provider.enabled)
  const [maxResultsDraft, setMaxResultsDraft] = React.useState(provider.max_results != null ? String(provider.max_results) : '')
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')

  React.useEffect(() => {
    setKeyDrafts(current => current.map(draft => ({ ...draft, row: provider.keys?.find(row => row.id === draft.id) || draft.row })))
  }, [provider.keys])

  const check = async (id: string, operation: 'search' | 'fetch') => {
    setChecking(`${id}:${operation}`); setError(''); setNotice('')
    try {
      const result = await testProvider(provider.provider, id, operation)
      if (result.success) setNotice(t('密钥检查成功，额度标记已清除'))
      else setError(testFailureText(result))
      await onRefresh()
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally { setChecking('') }
  }

  const supportsLimit = provider.supports_max_results !== false && Boolean(provider.max_results_limit)
  const maxLimit = provider.max_results_limit ?? 100
  const maxResultsHint = provider.provider === 'firecrawl'
    ? t('范围 1～{max}（默认 {def}），Firecrawl 按每 10 条结果计费；留空恢复默认。', { max: maxLimit, def: provider.default_max_results ?? 20 })
    : provider.provider === 'querit'
      ? t('范围 1～{max}（默认 {def}），免费套餐最高 10 条，付费套餐可调高；留空恢复默认。', { max: maxLimit, def: provider.default_max_results ?? 10 })
      : t('范围 1～{max}（默认 {def}），外部传 limit 时也会受此上限约束；留空恢复默认。', { max: maxLimit, def: provider.default_max_results ?? 10 })

  const save = async () => {
    if (!isAccount && keyDrafts.some(draft => !draft.id && !draft.apiKey.trim())) { setError(t('新密钥不能为空')); return }
    let nextMaxResults: number | null | undefined = undefined
    if (supportsLimit) {
      const raw = maxResultsDraft.trim()
      if (!raw) {
        nextMaxResults = null
      } else {
        const parsed = Number(raw)
        if (!Number.isInteger(parsed) || parsed < 1 || parsed > maxLimit) {
          setError(t('单次最多返回条数需在 1～{max} 之间', { max: maxLimit }))
          return
        }
        nextMaxResults = parsed
      }
    }
    setBusy(true); setError('')
    try {
      await saveProvider(provider.provider, isAccount
        ? { account_id: accountId || null, enabled, ...(supportsLimit ? { max_results: nextMaxResults } : {}) }
        : { keys: providerKeysPayload(keyDrafts), enabled, ...(supportsLimit ? { max_results: nextMaxResults } : {}) })
      onSaved()
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      setBusy(false)
    }
  }

  return <Dialog open onOpenChange={(open, details) => { if (!open) { if (busy || checking) details.cancel(); else onClose() } }}>
    <DialogContent className={isAccount ? 'max-w-lg' : 'max-w-xl'}>
      <DialogHeader><DialogTitle>{t('编辑提供商 {name}', { name: provider.display_name })}</DialogTitle></DialogHeader>
      <DialogBody className='flex flex-col gap-3'>
        {isAccount ? <Field>
          <FieldLabel>{t('绑定账号')}</FieldLabel>
          <SearchableSelect value={accountId || '__none__'} className='w-full' displayValue={accountLabel}
            aria-label={t('绑定账号')} searchPlaceholder={t('搜索账号…')}
            onValueChange={value => setAccountId(value === '__none__' ? '' : value)} options={[
              { value: '__none__', label: t('未选择账号') },
              ...(accountId && !accounts.some(account => account.id === accountId)
                ? [{ value: accountId, label: accountLabel, disabled: true }] : []),
              ...accounts.map(account => ({ value: account.id, label: account.name })),
            ]} />
          <FieldDescription>{t('复用「账号」页的登录态，不需要额外填写搜索密钥。账号停用或删除后不会自动换号。')}</FieldDescription>
          {!accounts.length ? <Alert variant='warning'>{t('没有可绑定的启用账号，请先到「账号」页添加或启用。')}</Alert> : null}
          {provider.available === false && provider.unavailable_reason ? <Alert variant='warning'>{t(provider.unavailable_reason)}</Alert> : null}
        </Field> : <ProviderKeysEditor value={keyDrafts} onChange={setKeyDrafts} maxKeys={provider.max_keys}
          disabled={busy || Boolean(checking)} testing={checking} onTest={(id, operation) => void check(id, operation)} />}
        {PROVIDER_KEY_PAGES[provider.provider] ? <div>
          <Button variant='link' size='sm' className='h-auto px-0' onClick={() => void openExternal(PROVIDER_KEY_PAGES[provider.provider])}>
            {t('获取 API Key')}
          </Button>
        </div> : null}
        {supportsLimit ? <Field>
          <FieldLabel>{t('单次最多返回条数')}</FieldLabel>
          <Input type='number' min={1} max={maxLimit} disabled={busy || Boolean(checking)}
            value={maxResultsDraft}
            placeholder={provider.default_max_results ? t('默认 {count}', { count: provider.default_max_results }) : ''}
            onChange={event => setMaxResultsDraft(event.currentTarget.value)} />
          <FieldDescription>{maxResultsHint}</FieldDescription>
        </Field> : null}
        <div className='flex items-center gap-2'>
          <span className='text-sm'>{t('启用')}</span>
          <Switch checked={enabled} disabled={isAccount && provider.available === false && !enabled} onCheckedChange={checked => setEnabled(checked === true)} aria-label={t('启用')} />
        </div>
        {error && <Alert variant='destructive'>{error}</Alert>}
        {notice && <Alert variant='success'>{notice}</Alert>}
      </DialogBody>
      <DialogFooter><Button variant='outline' disabled={busy || Boolean(checking)} onClick={onClose}>{t('取消')}</Button><Button disabled={busy || Boolean(checking)} onClick={() => void save()}>{busy ? <Spinner /> : null}{t('保存')}</Button></DialogFooter>
    </DialogContent>
  </Dialog>
}

/* ─── 视觉分析 ─────────────────────────────────────────────── */

type ManageModel = { id: string; provider: string; enabled: boolean; kind?: string }
type ManageProvider = { provider: string; providerLabel?: string; count?: number }

const REASONING_LABELS: Record<string, string> = {
  off: 'off', none: 'none', minimal: 'minimal', low: 'low', medium: 'medium', high: 'high', xhigh: 'xhigh', max: 'max',
}

export function VisionConfigPanel() {
  const [config, setConfig] = React.useState<VisionConfigRow | null>(null)
  const [keys, setKeys] = React.useState<VisionKeyOption[]>([])
  const [providers, setProviders] = React.useState<ManageProvider[]>([])
  const [models, setModels] = React.useState<ManageModel[]>([])
  const [reasoningLevels, setReasoningLevels] = React.useState<string[]>(Object.keys(REASONING_LABELS))
  const [provider, setProvider] = React.useState('')
  const [model, setModel] = React.useState('')
  const [reasoning, setReasoning] = React.useState('')
  const [keyId, setKeyId] = React.useState('')
  const [loading, setLoading] = React.useState(true)
  const [saving, setSaving] = React.useState(false)
  const [testing, setTesting] = React.useState(false)
  const [error, setError] = React.useState('')
  const [notice, setNotice] = React.useState('')

  // 与 WebSearchConfig 的 load 同一理由：保存后只刷新数据，不切骨架
  const load = React.useCallback(async (silent = false) => {
    if (!silent) setLoading(true)
    setError('')
    try {
      const [visionResult, manage] = await Promise.all([
        fetchVision(),
        callJson<{ providers?: ManageProvider[]; models?: ManageModel[]; reasoningLevels?: string[] }>('GET', '/api/models/manage'),
      ])
      setConfig(visionResult.config)
      setKeys(visionResult.keys || [])
      setProviders((manage.providers || []).filter(item => (item.count ?? 0) > 0))
      setModels((manage.models || []).filter(item => item.enabled && item.kind !== 'image'))
      if (manage.reasoningLevels?.length) setReasoningLevels(manage.reasoningLevels)
      const stored = visionResult.config
      setProvider(stored?.provider || '')
      setModel(stored?.upstream_model || '')
      setReasoning(stored?.reasoning || '')
      setKeyId(stored?.api_key_id && visionResult.keys.some(key => key.id === stored.api_key_id) ? stored.api_key_id : (visionResult.keys[0]?.id || ''))
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      if (!silent) setLoading(false)
    }
  }, [])

  React.useEffect(() => { void load() }, [load])

  const providerOptions = providers.map(item => ({ value: item.provider, label: item.providerLabel || item.provider }))
  const modelOptions = models.filter(item => item.provider === provider).map(item => ({ value: item.id, label: item.id }))
  const keyOptions = keys.map(key => ({ value: key.id, label: `${key.name}（${key.key_prefix}）` }))
  const savedKeyMissing = config?.api_key_id && !keys.some(key => key.id === config.api_key_id)

  const save = async () => {
    if (!provider || !model) { setError(t('请选择提供商与上游模型')); return }
    if (!keyId) { setError(t('请选择内部调用 API Key')); return }
    setSaving(true); setError(''); setNotice('')
    try {
      const saved = await saveVision({ provider, upstream_model: model, reasoning_effort: reasoning, api_key_id: keyId })
      setConfig(saved)
      setNotice(t('视觉服务配置已保存'))
      await load(true)
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      setSaving(false)
    }
  }

  const test = async () => {
    setTesting(true); setError(''); setNotice('')
    try {
      const result = await testVision()
      if (result.success) setNotice(t('视觉链路连通：耗时 {duration}ms', { duration: result.duration_ms ?? 0 }))
      else setError(result.error || t('视觉链路测试失败'))
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      setTesting(false)
    }
  }

  const clear = async () => {
    setError(''); setNotice('')
    try {
      await clearVision()
      setConfig(null); setProvider(''); setModel(''); setReasoning('')
      setNotice(t('视觉服务配置已清除'))
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    }
  }

  if (loading) return <div className='flex items-center gap-2 p-4 text-sm text-subtle'><Spinner />{t('正在加载工具服务配置…')}</div>

  return <Card>
    <CardHeader>
      <CardTitle>{t('视觉模型配置')}</CardTitle>
      <div className='ml-auto flex gap-2'>
        <Button variant='outline' disabled={!config?.configured || testing} onClick={() => void test()}>{testing ? <Spinner /> : null}{t('测试连接')}</Button>
        {config?.configured ? <Button variant='ghost' disabled={saving} onClick={() => void clear()}>{t('清除配置')}</Button> : null}
      </div>
    </CardHeader>
    <CardContent className='flex flex-col gap-4'>
      <p className='text-xs text-subtle'>{t('选择处理图片的上游提供商与模型。调用时会用内部 Key 经本站网关请求该模型，协议转换、重试与故障转移全部复用网关。')}</p>
      {!config?.configured
        ? <Alert variant='warning'>{t('尚未配置视觉模型，配置前调用方会收到“未配置”错误。')}</Alert>
        : config.key_available === false
          ? <Alert variant='destructive'>{t('已配置的 API Key 已失效（被删除或禁用），请重新选择并保存。')}</Alert>
          : <Alert variant='success'>{t('当前模型：{provider} / {model}', { provider: config.provider_label || config.provider, model: config.upstream_model })}</Alert>}
      {error && <Alert variant='destructive' className='whitespace-pre-wrap'>{error}</Alert>}
      {notice && <Alert variant='success'>{notice}</Alert>}
      {!providers.length && <Alert variant='warning'>{t('还没有可用的提供商，请先在「账号」页添加账号并在「模型管理」页确认有已启用的模型。')}</Alert>}

      <div className='grid grid-cols-1 gap-4 md:grid-cols-2'>
        <Field>
          <FieldLabel>{t('上游提供商')}</FieldLabel>
          <SearchableSelect value={provider} options={providerOptions} className='w-full'
            aria-label={t('上游提供商')} searchPlaceholder={t('搜索提供商')}
            displayValue={providerOptions.find(option => option.value === provider)?.label || t('请选择提供商')}
            onValueChange={value => { setProvider(value); setModel('') }} />
          <FieldDescription>{t('仅显示已启用且至少有一个可用模型的提供商。')}</FieldDescription>
        </Field>
        <Field>
          <FieldLabel>{t('上游模型')}</FieldLabel>
          <SearchableSelect value={model} options={modelOptions} onValueChange={setModel} disabled={!provider}
            className='w-full' aria-label={t('上游模型')} searchPlaceholder={t('搜索模型')}
            displayValue={model || (provider ? t('请选择模型') : t('请先选择提供商'))} />
          <FieldDescription>{t('仅显示该提供商下已启用的模型。')}</FieldDescription>
        </Field>
        <Field>
          <FieldLabel>{t('思考等级')}</FieldLabel>
          <Select value={reasoning} onValueChange={value => { if (typeof value === 'string') setReasoning(value) }}>
            <SelectTrigger className='w-full'><SelectValue>{reasoning || t('不指定')}</SelectValue></SelectTrigger>
            <SelectContent>
              <SelectItem value=''>{t('不指定')}</SelectItem>
              {reasoningLevels.map(level => <SelectItem key={level} value={level}>{REASONING_LABELS[level] || level}</SelectItem>)}
            </SelectContent>
          </Select>
          <FieldDescription>{t('可选。留空时不传，由模型映射的「思考覆盖」决定。')}</FieldDescription>
        </Field>
        <Field>
          <FieldLabel>{t('内部调用 API Key')}</FieldLabel>
          <SearchableSelect value={keyId} onValueChange={setKeyId} className='w-full'
            aria-label={t('内部调用 API Key')} placeholder={t('请选择 API Key')}
            displayValue={keyOptions.find(option => option.value === keyId)?.label || t('请选择 API Key')}
            options={[
              ...(savedKeyMissing ? [{ value: config?.api_key_id || '',
                label: `${config?.api_key_name || config?.api_key_id}（${t('已失效')}）`, disabled: true }] : []),
              ...keyOptions,
            ]} />
          <FieldDescription>{t('内部请求本站网关时使用的网关 Key；额度、限流与请求日志记在该 Key 上。')}</FieldDescription>
        </Field>
      </div>
      <div><Button disabled={saving} onClick={() => void save()}>{saving ? <Spinner /> : null}{t('保存')}</Button></div>
    </CardContent>
  </Card>
}
