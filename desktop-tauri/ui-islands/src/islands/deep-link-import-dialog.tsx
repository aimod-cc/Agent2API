/**
 * 网页深链接导入确认弹窗（`agent2api://`）。
 *
 * 挂在桌面端主框架（`desktop-shell.tsx`）中：
 *   · 等待 `wb:app-ready` 后再向桌面壳订阅与拉取待确认队列，避免在登录页或
 *     初始化完成前弹窗丢失；
 *   · 所有外部网页传入的配置必须经用户人工核对后点击确认才落库，绝不静默写入；
 *   · 命中已有同协议同地址提供商时，默认推荐「追加为新账号」，也支持一键切回
 *     「新建独立提供商」。
 */

import * as React from 'react'
import {
  Badge,
  Button,
  Checkbox,
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Field,
  FieldDescription,
  FieldLabel,
  Input,
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
  Label,
  RadioGroup,
  RadioGroupItem,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@ui'

import {
  accountCountOf,
  shared,
  toast,
  type CustomProviderRecord,
} from './add-account-bridge'
import { AccountSettingsIcon, SettingGroup } from './accounts-settings-fields'
import { previewCustomEndpointUrl } from './models-custom-source'
import {
  buildInitialEndpointDrafts,
  detectTrailingEndpoint,
  executeDeepLinkImport,
  getCustomProviders,
  getProtocolLabel,
  getProtocolOptions,
  hostOfUrl,
  rematchDraftEndpoint,
  resolvePreset,
  type DeepLinkBridge,
  type DeepLinkImportItem,
  type DeepLinkProviderPayload,
  type EndpointDraft,
  type EndpointTargetMode,
} from './deep-link-import-types'
import { t } from '../i18n'

const MAX_NAME_CHARS = 64
const MAX_ACCOUNT_NAME_CHARS = 100

type HostWithDesktop = {
  workbuddyDesktop?: DeepLinkBridge
}

let appReadyFlag = false
const appReadyListeners = new Set<() => void>()

if (typeof window !== 'undefined') {
  window.addEventListener('wb:app-ready', () => {
    appReadyFlag = true
    for (const listener of appReadyListeners) listener()
    appReadyListeners.clear()
  }, { once: true })
}

function subscribeAppReady(callback: () => void): () => void {
  if (appReadyFlag) {
    callback()
    return () => {}
  }
  appReadyListeners.add(callback)
  return () => { appReadyListeners.delete(callback) }
}

function providerSummaryLabel(provider: CustomProviderRecord): string {
  const name = provider.name || provider.id
  const proto = getProtocolLabel(provider.protocol || '')
  return `${name} · ${proto}`
}

/** 凭证编辑区：API Key（默认掩码 + 显隐按钮）/ 无需鉴权 + 账号备注名 */
function ImportCredentialSection({
  apiKey,
  onApiKeyChange,
  noAuth,
  onToggleNoAuth,
  accountName,
  onAccountNameChange,
  keyMissingHint,
}: {
  apiKey: string
  onApiKeyChange: (next: string) => void
  noAuth: boolean
  onToggleNoAuth: (next: boolean) => void
  accountName: string
  onAccountNameChange: (next: string) => void
  keyMissingHint: boolean
}): React.ReactElement {
  const [revealed, setRevealed] = React.useState(false)
  return (
    <SettingGroup title={t('账号凭证')}>
      <Field className='acct-dlg-field'>
        <FieldLabel>{t('鉴权方式')}</FieldLabel>
        <RadioGroup
          value={noAuth ? 'none' : 'key'}
          aria-label={t('鉴权方式')}
          className='acct-dlg-choice-grid'
          onValueChange={next => onToggleNoAuth(next === 'none')}
        >
          <Label className='acct-dlg-choice' data-selected={!noAuth || undefined}>
            <RadioGroupItem value='key' />
            <span><strong>API Key</strong><small>{t('使用密钥访问上游')}</small></span>
          </Label>
          <Label className='acct-dlg-choice' data-selected={noAuth || undefined}>
            <RadioGroupItem value='none' />
            <span><strong>{t('无需鉴权')}</strong><small>{t('本地服务或无需凭证的上游')}</small></span>
          </Label>
        </RadioGroup>
      </Field>
      <div className='acct-dlg-field-grid'>
        <Field className='acct-dlg-field'>
          <FieldLabel htmlFor='dl-import-apikey'>API Key</FieldLabel>
          <InputGroup data-disabled={noAuth}>
            <InputGroupInput
              id='dl-import-apikey'
              type={revealed && !noAuth ? 'text' : 'password'}
              autoComplete='new-password'
              spellCheck={false}
              disabled={noAuth}
              placeholder='sk-…'
              value={apiKey}
              onChange={event => onApiKeyChange(event.currentTarget.value)}
            />
            <InputGroupAddon align='inline-end'>
              <InputGroupButton
                size='icon-xs'
                disabled={noAuth}
                aria-pressed={revealed}
                aria-label={revealed ? t('隐藏密钥') : t('显示密钥')}
                onClick={() => setRevealed(current => !current)}
              >
                <AccountSettingsIcon name={revealed ? 'eyeOff' : 'eye'} />
              </InputGroupButton>
            </InputGroupAddon>
          </InputGroup>
          {keyMissingHint && !noAuth && !apiKey.trim() ? (
            <FieldDescription>{t('此链接未包含密钥，请在此粘贴 API Key 后再导入。')}</FieldDescription>
          ) : null}
        </Field>
        <Field className='acct-dlg-field'>
          <FieldLabel htmlFor='dl-import-account-name'>{t('账号备注')}</FieldLabel>
          <Input
            id='dl-import-account-name'
            type='text'
            maxLength={MAX_ACCOUNT_NAME_CHARS}
            placeholder={t('可选，留空则沿用提供商名称')}
            value={accountName}
            onChange={event => onAccountNameChange(event.currentTarget.value)}
          />
        </Field>
      </div>
    </SettingGroup>
  )
}

/** 单个端点（或单提供商模式）的落点配置：智能推荐追加已有，支持切换新建独立 */
function EndpointConfigCard({
  draft,
  multi,
  providers,
  onChange,
}: {
  draft: EndpointDraft
  multi: boolean
  providers: CustomProviderRecord[]
  onChange: (next: EndpointDraft) => void
}): React.ReactElement {
  const options = getProtocolOptions()
  const hasMatched = draft.matchedProviders.length > 0
  const canPickExisting = providers.length > 0
  const candidateProviders = hasMatched ? draft.matchedProviders : providers
  const selectedExisting = providers.find(item => item.id === draft.targetProviderId)
    || candidateProviders[0]
    || null
  const previewUrl = previewCustomEndpointUrl(draft.baseUrl, draft.protocol)
  const strippedBase = detectTrailingEndpoint(draft.baseUrl, draft.protocol)

  const handleModeChange = (nextMode: EndpointTargetMode) => {
    const fallbackTarget = draft.matchedProviders[0]?.id || providers[0]?.id || ''
    onChange({
      ...draft,
      mode: nextMode,
      modeTouched: true,
      targetProviderId: nextMode === 'existing' ? (draft.targetProviderId || fallbackTarget) : draft.targetProviderId,
    })
  }

  return (
    <div className={multi ? 'rounded-lg border border-hairline bg-surface-2/40 p-3 space-y-3' : 'space-y-3'}>
      {multi ? (
        <div className='flex items-center justify-between gap-2'>
          <Label className='flex items-center gap-2 cursor-pointer text-sm font-medium'>
            <Checkbox
              checked={draft.selected}
              onCheckedChange={checked => onChange({ ...draft, selected: checked === true })}
            />
            <span>{draft.name || getProtocolLabel(draft.protocol)}</span>
          </Label>
          <div className='flex items-center gap-1.5'>
            <Badge variant='outline'>{getProtocolLabel(draft.protocol)}</Badge>
            {hasMatched ? (
              <Badge variant='brand'>{t('已匹配同地址提供商')}</Badge>
            ) : null}
          </div>
        </div>
      ) : null}

      {!multi || draft.selected ? (
        <>
          {canPickExisting ? (
            <Field className='acct-dlg-field'>
              <div className='flex items-center justify-between gap-2'>
                <FieldLabel>{t('导入方式')}</FieldLabel>
                {hasMatched ? (
                  <Badge variant='brand'>
                    {t('检测到 {count} 个同地址提供商', { count: draft.matchedProviders.length })}
                  </Badge>
                ) : null}
              </div>
              <RadioGroup
                value={draft.mode}
                aria-label={t('导入方式')}
                className='acct-dlg-choice-grid'
                onValueChange={next => handleModeChange(next === 'existing' ? 'existing' : 'create')}
              >
                <Label className='acct-dlg-choice' data-selected={draft.mode === 'existing' || undefined}>
                  <RadioGroupItem value='existing' />
                  <span>
                    <strong>{t('追加到已有提供商')}</strong>
                    <small>{hasMatched ? t('推荐：直接添加为该提供商的新账号') : t('作为新账号加入已有自定义提供商')}</small>
                  </span>
                </Label>
                <Label className='acct-dlg-choice' data-selected={draft.mode === 'create' || undefined}>
                  <RadioGroupItem value='create' />
                  <span>
                    <strong>{t('新建独立提供商')}</strong>
                    <small>{t('创建独立的自定义提供商与首个账号')}</small>
                  </span>
                </Label>
              </RadioGroup>
            </Field>
          ) : null}

          {draft.mode === 'existing' && canPickExisting ? (
            <Field className='acct-dlg-field'>
              <FieldLabel>{t('目标提供商')}</FieldLabel>
              <Select
                value={selectedExisting?.id || ''}
                onValueChange={next => onChange({ ...draft, targetProviderId: String(next) })}
              >
                <SelectTrigger>
                  <SelectValue>
                    {selectedExisting ? providerSummaryLabel(selectedExisting) : t('选择已有提供商')}
                  </SelectValue>
                </SelectTrigger>
                <SelectContent>
                  {candidateProviders.map(provider => (
                    <SelectItem key={provider.id} value={provider.id}>
                      {providerSummaryLabel(provider)}
                    </SelectItem>
                  ))}
                  {hasMatched && providers.length > draft.matchedProviders.length
                    ? providers
                        .filter(item => !draft.matchedProviders.some(m => m.id === item.id))
                        .map(provider => (
                          <SelectItem key={provider.id} value={provider.id}>
                            {providerSummaryLabel(provider)}
                          </SelectItem>
                        ))
                    : null}
                </SelectContent>
              </Select>
              {selectedExisting?.baseUrl ? (
                <FieldDescription className='mono break-all'>
                  {selectedExisting.baseUrl}
                </FieldDescription>
              ) : null}
            </Field>
          ) : (
            <div className='acct-dlg-field-grid'>
              <Field className='acct-dlg-field'>
                <FieldLabel>{t('提供商名称')}</FieldLabel>
                <Input
                  type='text'
                  maxLength={MAX_NAME_CHARS}
                  placeholder={t('如：公司中转站')}
                  value={draft.name}
                  onChange={event => onChange({ ...draft, name: event.currentTarget.value })}
                />
              </Field>
              <Field className='acct-dlg-field'>
                <FieldLabel>{t('默认协议')}</FieldLabel>
                <Select
                  value={draft.protocol}
                  onValueChange={next => onChange(rematchDraftEndpoint(draft, providers, { protocol: String(next) }))}
                >
                  <SelectTrigger>
                    <SelectValue>{getProtocolLabel(draft.protocol)}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {options.map(item => (
                      <SelectItem key={item.value} value={item.value}>{item.label}</SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
              <Field className='acct-dlg-field acct-dlg-field-full'>
                <FieldLabel>Base URL</FieldLabel>
                <Input
                  type='text'
                  className='mono'
                  spellCheck={false}
                  placeholder='https://api.example.com/v1'
                  value={draft.baseUrl}
                  onChange={event => onChange(rematchDraftEndpoint(draft, providers, { baseUrl: event.currentTarget.value }))}
                />
                {previewUrl ? (
                  <FieldDescription className='mono break-all'>
                    {t('请求地址预览：{url}', { url: previewUrl })}
                  </FieldDescription>
                ) : null}
                {strippedBase ? (
                  <div className='flex items-center justify-between gap-2 rounded-md border border-warning/40 bg-warning/10 px-2.5 py-1.5 text-xs'>
                    <span>{t('检测到地址末尾包含接口路径，建议清理为：{base}', { base: strippedBase })}</span>
                    <Button
                      size='sm'
                      variant='outline'
                      onClick={() => onChange(rematchDraftEndpoint(draft, providers, { baseUrl: strippedBase }))}
                    >
                      {t('一键清理')}
                    </Button>
                  </div>
                ) : null}
              </Field>
            </div>
          )}
        </>
      ) : null}
    </div>
  )
}

/** 有效提供商导入弹窗本体 */
function ProviderImportDialog({
  item,
  queueTotal,
  onDismissCurrent,
  onDismissAll,
}: {
  item: DeepLinkProviderPayload
  queueTotal: number
  onDismissCurrent: () => void
  onDismissAll: () => void
}): React.ReactElement {
  const [providers, setProviders] = React.useState<CustomProviderRecord[]>(() => getCustomProviders())
  const [drafts, setDrafts] = React.useState<EndpointDraft[]>(() => buildInitialEndpointDrafts(item, getCustomProviders()))
  const [apiKey, setApiKey] = React.useState(item.apiKey || '')
  const [noAuth, setNoAuth] = React.useState(item.noAuth)
  const [accountName, setAccountName] = React.useState(item.accountName || '')
  const [importModels, setImportModels] = React.useState(item.models.length > 0)
  const [autoFetchModels, setAutoFetchModels] = React.useState(() => {
    const initial = buildInitialEndpointDrafts(item, getCustomProviders())
    return item.models.length === 0 && initial.length === 1 && initial[0].mode === 'create'
  })
  const [busy, setBusy] = React.useState(false)
  const [errorText, setErrorText] = React.useState('')

  // 每次切换到新的导入请求时，拉取一次最新自定义提供商并重算匹配结果
  React.useEffect(() => {
    let alive = true
    const preset = resolvePreset(item.presetKey)
    setApiKey(item.apiKey || '')
    setNoAuth(item.noAuth || (!item.apiKey && preset?.account?.noAuth === true))
    setAccountName(item.accountName || '')
    setImportModels(item.models.length > 0)
    setErrorText('')

    const applyProviders = (list: CustomProviderRecord[]) => {
      if (!alive) return
      setProviders(list)
      const built = buildInitialEndpointDrafts(item, list)
      setDrafts(built)
      setAutoFetchModels(item.models.length === 0 && built.length === 1 && built[0].mode === 'create')
    }

    applyProviders(getCustomProviders())
    void (async () => {
      try {
        const desktop = (window as unknown as HostWithDesktop).workbuddyDesktop
        if (desktop?.waitForBackend) {
          await desktop.waitForBackend().catch(() => {})
        }
        await shared().wbProviders?.refreshCustom?.()
        applyProviders(getCustomProviders())
      } catch { /* 刷新失败时继续使用现有缓存 */ }
    })()

    return () => { alive = false }
  }, [item.id])

  const multi = drafts.length > 1
  const selectedCount = drafts.filter(d => d.selected).length
  const sourceHost = hostOfUrl(item.homepage) || hostOfUrl(item.endpoints[0]?.baseUrl)
  const keyMissingHint = !item.apiKey && !item.noAuth

  const handleConfirm = async () => {
    if (busy) return
    const chosen = drafts.filter(d => d.selected)
    if (!chosen.length) {
      setErrorText(t('请至少勾选一个要导入的端点'))
      return
    }
    for (const d of chosen) {
      if (d.mode === 'create') {
        if (!d.name.trim()) {
          setErrorText(t('请填写提供商名称'))
          return
        }
        if (!d.baseUrl.trim()) {
          setErrorText(t('请填写 Base URL'))
          return
        }
      } else if (!d.targetProviderId) {
        setErrorText(t('请选择目标提供商'))
        return
      }
    }

    setBusy(true)
    setErrorText('')
    try {
      const targetWasEmptyMap = new Map<string, boolean>()
      for (const d of chosen) {
        if (d.mode === 'existing' && d.targetProviderId) {
          const target = providers.find(p => p.id === d.targetProviderId)
          targetWasEmptyMap.set(
            d.targetProviderId,
            accountCountOf(d.targetProviderId) === 0 && !(target?.models?.length),
          )
        }
      }

      const outcomes = await executeDeepLinkImport({
        item,
        drafts,
        apiKey,
        noAuth,
        accountName,
        importModels,
      })
      const succeeded = outcomes.filter(entry => entry.ok)
      const failed = outcomes.filter(entry => !entry.ok)

      if (succeeded.length > 0) {
        await shared().wbProviders?.refreshCustom?.()
        await shared().wbApp?.refresh?.()
      }

      if (failed.length > 0 && succeeded.length === 0) {
        setErrorText(failed[0].error || t('导入失败'))
        toast(t('导入失败：{reason}', { reason: failed[0].error || t('未知错误') }), 'err')
        return
      }

      if (succeeded.length === 1 && failed.length === 0) {
        const entry = succeeded[0]
        const modelSuffix = entry.modelsAdded
          ? t('，已写入 {count} 个模型', { count: entry.modelsAdded })
          : ''
        const message = entry.mode === 'create'
          ? t('✅ 已导入提供商「{name}」{models}', { name: entry.providerName || entry.label, models: modelSuffix })
          : entry.createdAccount !== false
            ? t('✅ 已向「{name}」追加新账号{models}', { name: entry.providerName || entry.label, models: modelSuffix })
            : t('✅ 已更新「{name}」中的同密钥账号{models}', { name: entry.providerName || entry.label, models: modelSuffix })
        toast(message)
        if (entry.modelWarning) {
          toast(t('账号已导入，但部分预设模型未写入：{reason}', { reason: entry.modelWarning }), 'err')
        }
        const shouldOpenFetch = autoFetchModels
          && entry.providerId
          && (entry.mode === 'create' || targetWasEmptyMap.get(entry.providerId))
        onDismissCurrent()
        if (shouldOpenFetch && entry.providerId) {
          shared().wbModelsFetchModal?.open?.({
            providerId: entry.providerId,
            custom: true,
            name: entry.providerName || entry.providerId,
            autoFetch: true,
            onDone: () => { shared().wbModelsPanel?.render?.() },
          })
        }
        return
      }

      if (failed.length > 0) {
        toast(
          t('已导入 {ok} 项，失败 {fail} 项：{reason}', {
            ok: succeeded.length,
            fail: failed.length,
            reason: failed[0].error || '',
          }),
          'err',
        )
      } else {
        toast(t('✅ 已成功导入 {count} 项提供商配置', { count: succeeded.length }))
      }
      onDismissCurrent()
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open onOpenChange={open => { if (!open && !busy) onDismissCurrent() }}>
      <DialogContent overlayForceRender className='w-[min(640px,calc(100vw-32px))]'>
        <DialogHeader>
          <div className='flex items-center justify-between gap-2 pr-6'>
            <DialogTitle>{t('从网页导入提供商')}</DialogTitle>
            {queueTotal > 1 ? (
              <Badge variant='outline'>
                {t('还有 {count} 条待确认', { count: queueTotal })}
              </Badge>
            ) : null}
          </div>
          <DialogDescription>
            {sourceHost
              ? t('来自外部网页（{host}）的导入请求，请核对接口地址与协议后再保存。', { host: sourceHost })
              : t('来自外部网页的导入请求，请核对接口地址与协议后再保存。')}
          </DialogDescription>
        </DialogHeader>

        <DialogBody className='space-y-4 max-h-[min(64vh,560px)] overflow-y-auto'>
          {multi ? (
            <>
              <ImportCredentialSection
                apiKey={apiKey}
                onApiKeyChange={value => {
                  setApiKey(value)
                  if (value.trim() && noAuth) setNoAuth(false)
                }}
                noAuth={noAuth}
                onToggleNoAuth={setNoAuth}
                accountName={accountName}
                onAccountNameChange={setAccountName}
                keyMissingHint={keyMissingHint}
              />
              <SettingGroup title={t('待导入端点（{selected}/{total}）', { selected: selectedCount, total: drafts.length })}>
                <div className='space-y-2.5'>
                  {drafts.map((draft, index) => (
                    <EndpointConfigCard
                      key={draft.key}
                      draft={draft}
                      multi
                      providers={providers}
                      onChange={next => setDrafts(prev => prev.map((itemRow, idx) => (idx === index ? next : itemRow)))}
                    />
                  ))}
                </div>
              </SettingGroup>
            </>
          ) : (
            <>
              <SettingGroup title={t('提供商连接')}>
                {drafts[0] ? (
                  <EndpointConfigCard
                    draft={drafts[0]}
                    multi={false}
                    providers={providers}
                    onChange={next => setDrafts([next])}
                  />
                ) : null}
              </SettingGroup>
              <ImportCredentialSection
                apiKey={apiKey}
                onApiKeyChange={value => {
                  setApiKey(value)
                  if (value.trim() && noAuth) setNoAuth(false)
                }}
                noAuth={noAuth}
                onToggleNoAuth={setNoAuth}
                accountName={accountName}
                onAccountNameChange={setAccountName}
                keyMissingHint={keyMissingHint}
              />
            </>
          )}

          {item.models.length > 0 ? (
            <SettingGroup title={t('附带的模型清单（{count}）', { count: item.models.length })}>
              <Label className='flex items-center gap-2 cursor-pointer text-sm'>
                <Checkbox
                  checked={importModels}
                  onCheckedChange={checked => setImportModels(checked === true)}
                />
                <span>{t('同时写入链接附带的模型（已有模型自动保留去重）')}</span>
              </Label>
              <div className='flex flex-wrap gap-1.5 pt-1 max-h-24 overflow-y-auto'>
                {item.models.slice(0, 30).map(modelId => (
                  <Badge key={modelId} variant='outline' className='mono text-xs'>
                    {modelId}
                  </Badge>
                ))}
                {item.models.length > 30 ? (
                  <Badge variant='outline'>+{item.models.length - 30}</Badge>
                ) : null}
              </div>
            </SettingGroup>
          ) : null}

          {!multi ? (
            <Label className='flex items-center gap-2 cursor-pointer text-sm'>
              <Checkbox
                checked={autoFetchModels}
                onCheckedChange={checked => setAutoFetchModels(checked === true)}
              />
              <span>{t('导入后自动拉取上游可用模型')}</span>
            </Label>
          ) : null}

          {errorText ? (
            <p className='m-0 text-xs text-destructive'>{errorText}</p>
          ) : null}
        </DialogBody>

        <DialogFooter className='flex items-center justify-between gap-2'>
          <div>
            {queueTotal > 1 ? (
              <Button variant='ghost' size='sm' disabled={busy} onClick={onDismissAll}>
                {t('全部忽略')}
              </Button>
            ) : null}
          </div>
          <div className='flex items-center gap-2'>
            <Button variant='outline' disabled={busy} onClick={onDismissCurrent}>
              {t('取消')}
            </Button>
            <Button disabled={busy || selectedCount === 0} onClick={() => { void handleConfirm() }}>
              {busy
                ? t('正在导入…')
                : multi
                  ? t('确认导入（{count} 项）', { count: selectedCount })
                  : drafts[0]?.mode === 'existing'
                    ? t('确认追加账号')
                    : t('确认导入')}
            </Button>
          </div>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

/** 顶层挂载组件：订阅桌面壳事件，按队列逐条弹出导入确认窗。 */
export function DeepLinkImportDialog(): React.ReactElement | null {
  const [queue, setQueue] = React.useState<DeepLinkImportItem[]>([])

  React.useEffect(() => {
    let disposed = false
    let unlisten: (() => void) | undefined

    const drain = async () => {
      const desktop = (window as unknown as HostWithDesktop).workbuddyDesktop
      if (!desktop?.takeDeepLinkImports) return
      try {
        const items = await desktop.takeDeepLinkImports()
        if (disposed || !Array.isArray(items) || !items.length) return
        setQueue(prev => {
          const seen = new Set(prev.map(entry => entry.id))
          const merged = [...prev]
          for (const entry of items) {
            if (entry && typeof entry.id === 'number' && !seen.has(entry.id)) {
              seen.add(entry.id)
              merged.push(entry)
            }
          }
          return merged
        })
      } catch (error) {
        console.warn('读取深链接导入请求失败:', error)
      }
    }

    const cancelReady = subscribeAppReady(() => {
      if (disposed) return
      const desktop = (window as unknown as HostWithDesktop).workbuddyDesktop
      if (!desktop?.onDeepLinkImport || !desktop.takeDeepLinkImports) return
      const off = desktop.onDeepLinkImport(() => { void drain() })
      if (typeof off === 'function') unlisten = off
      void drain()
    })

    return () => {
      disposed = true
      cancelReady()
      unlisten?.()
    }
  }, [])

  const current = queue[0]
  if (!current) return null

  const dismissCurrent = () => setQueue(prev => prev.slice(1))
  const dismissAll = () => setQueue([])

  if (current.kind !== 'provider') {
    return (
      <Dialog open onOpenChange={open => { if (!open) dismissCurrent() }}>
        <DialogContent overlayForceRender className='w-[min(460px,calc(100vw-32px))]'>
          <DialogHeader>
            <DialogTitle>
              {current.kind === 'unsupported_resource' ? t('暂不支持此导入类型') : t('无法识别的导入链接')}
            </DialogTitle>
          </DialogHeader>
          <DialogBody>
            <p className='m-0 text-sm text-subtle'>{current.message}</p>
          </DialogBody>
          <DialogFooter>
            <Button onClick={dismissCurrent}>{t('我知道了')}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    )
  }

  return (
    <ProviderImportDialog
      item={current}
      queueTotal={queue.length}
      onDismissCurrent={dismissCurrent}
      onDismissAll={dismissAll}
    />
  )
}
