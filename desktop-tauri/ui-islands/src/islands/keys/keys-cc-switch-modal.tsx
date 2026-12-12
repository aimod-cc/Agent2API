import * as React from 'react'
import {
  Alert,
  Badge,
  Button,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Input,
  Label,
  SegmentedControl,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@ui'
import { t } from '../../i18n'
import { gatewayBase } from '../assistant-api'
import { connectionBridge } from '../desktop-connection'
import { ChevronDownIcon, CopyIcon, ExternalLinkIcon } from './keys-icons'
import {
  errorMessage,
  toast,
  type AccountOption,
  type KeyEntry,
  type RoutingGroupOption,
} from './keys-types'

type CcSwitchAppId = 'claude' | 'codex' | 'gemini' | 'opencode' | 'openclaw'

interface CcSwitchAppMeta {
  id: CcSwitchAppId
  label: string
  endpointSuffix: string
  protocolHint: string
}

const CC_SWITCH_APPS: readonly CcSwitchAppMeta[] = [
  { id: 'claude', label: 'Claude Code', endpointSuffix: '', protocolHint: 'Anthropic' },
  { id: 'codex', label: 'Codex', endpointSuffix: '/v1', protocolHint: 'OpenAI Responses' },
  { id: 'gemini', label: 'Gemini CLI', endpointSuffix: '', protocolHint: 'Gemini Native' },
  { id: 'opencode', label: 'OpenCode', endpointSuffix: '/v1', protocolHint: 'OpenAI' },
  { id: 'openclaw', label: 'OpenClaw', endpointSuffix: '/v1', protocolHint: 'OpenAI' },
]

const EMPTY_MODEL = '__none__'

function maskSecret(secret: string): string {
  if (!secret) return ''
  if (secret.length <= 12) return '••••••••'
  return `${secret.slice(0, 8)}••••••••${secret.slice(-4)}`
}

function buildCcSwitchDeepLink(options: {
  app: CcSwitchAppId
  name: string
  endpoint: string
  apiKey: string
  model?: string
  haikuModel?: string
  sonnetModel?: string
  opusModel?: string
  maskKey?: boolean
}): string {
  const params = new URLSearchParams()
  params.set('resource', 'provider')
  params.set('app', options.app)
  params.set('name', options.name.trim() || 'Agent2API')
  if (options.endpoint.trim()) {
    params.set('endpoint', options.endpoint.trim().replace(/\/+$/, ''))
  }
  if (options.apiKey.trim()) {
    params.set('apiKey', options.maskKey ? maskSecret(options.apiKey.trim()) : options.apiKey.trim())
  }
  if (options.model?.trim()) {
    params.set('model', options.model.trim())
  }
  if (options.app === 'claude') {
    if (options.sonnetModel?.trim()) params.set('sonnetModel', options.sonnetModel.trim())
    if (options.opusModel?.trim()) params.set('opusModel', options.opusModel.trim())
    if (options.haikuModel?.trim()) params.set('haikuModel', options.haikuModel.trim())
  }
  return `ccswitch://v1/import?${params.toString()}`
}

function collectAllowedModels(
  entry: KeyEntry,
  routingGroups: RoutingGroupOption[],
  accounts: AccountOption[],
  modelsByProvider: Record<string, string[]>,
): Array<{ id: string; label: string }> {
  const result: Array<{ id: string; label: string }> = []
  const seen = new Set<string>()
  const push = (id: string, label?: string) => {
    const trimmed = id.trim()
    if (!trimmed || seen.has(trimmed)) return
    seen.add(trimmed)
    result.push({ id: trimmed, label: label || trimmed })
  }

  const allowedGroups = Array.isArray(entry.allowedRoutingGroups) ? entry.allowedRoutingGroups : []
  const allowedProviders = Array.isArray(entry.allowedProviders) ? entry.allowedProviders : []
  const allowedAccounts = Array.isArray(entry.allowedAccounts) ? entry.allowedAccounts : []
  const allowedModels = Array.isArray(entry.allowedModels) ? entry.allowedModels : []
  const groupDeny = entry.routingGroupListMode === 'deny'
  const providerDeny = entry.providerListMode === 'deny'
  const accountDeny = entry.accountListMode === 'deny'
  const modelDeny = entry.modelListMode === 'deny'
  const hasGroupAllow = allowedGroups.length > 0 && !groupDeny
  const hasModelAllow = allowedModels.length > 0 && !modelDeny
  const hasModelDeny = allowedModels.length > 0 && modelDeny
  const deniedModelSet = new Set(hasModelDeny ? allowedModels.map(m => m.toLowerCase()) : [])
  const isModelAllowed = (m: string) => {
    if (hasModelAllow) return allowedModels.some(item => item.toLowerCase() === m.toLowerCase())
    if (hasModelDeny) return !deniedModelSet.has(m.toLowerCase())
    return true
  }

  // 1. 路由分组（按白名单/黑名单过滤）
  const groupSource = allowedGroups.length > 0
    ? routingGroups.filter(g => (groupDeny ? !allowedGroups.includes(g.id) : allowedGroups.includes(g.id)))
    : routingGroups
  for (const group of groupSource) {
    if (group.model && (!groupDeny || isModelAllowed(group.model))) {
      push(group.model, `${group.model}（${group.name}）`)
    }
  }

  // 2. 仅绑定路由组白名单且未设普通模型名单时，不列普通模型
  if (hasGroupAllow && allowedModels.length === 0) {
    return result
  }

  // 3. 模型白名单直接展示
  if (hasModelAllow) {
    for (const model of allowedModels) push(model)
    return result
  }

  // 4. 按提供商/账号收集可用模型
  const providerAllowSet = new Set(!providerDeny ? allowedProviders : [])
  const providerDenySet = new Set(providerDeny ? allowedProviders : [])
  if (!accountDeny && allowedAccounts.length > 0) {
    for (const accId of allowedAccounts) {
      const acc = accounts.find(a => a.id === accId)
      if (acc?.provider && !providerDenySet.has(acc.provider)) providerAllowSet.add(acc.provider)
    }
  }

  if (providerAllowSet.size > 0) {
    for (const provider of providerAllowSet) {
      if (providerDenySet.has(provider)) continue
      for (const model of modelsByProvider[provider] || []) {
        if (isModelAllowed(model)) push(model)
      }
    }
  } else {
    for (const [provider, list] of Object.entries(modelsByProvider)) {
      if (providerDenySet.has(provider)) continue
      for (const model of list || []) {
        if (isModelAllowed(model)) push(model)
      }
    }
  }

  return result
}

async function launchCcSwitchUrl(url: string): Promise<void> {
  const api = connectionBridge()
  if (api?.platform !== 'web' && typeof api?.openReleasePage === 'function') {
    await api.openReleasePage(url)
    return
  }
  const anchor = document.createElement('a')
  anchor.href = url
  anchor.style.display = 'none'
  document.body.appendChild(anchor)
  anchor.click()
  anchor.remove()
}

export function CcSwitchModal({
  entry,
  scopeSummary,
  routingGroups,
  accounts,
  modelsByProvider,
  onClose,
}: {
  entry: KeyEntry
  scopeSummary: string
  routingGroups: RoutingGroupOption[]
  accounts: AccountOption[]
  modelsByProvider: Record<string, string[]>
  onClose: () => void
}) {
  const isWeb = connectionBridge()?.platform === 'web'
  const [appId, setAppId] = React.useState<CcSwitchAppId>('claude')
  const [baseOrigin, setBaseOrigin] = React.useState('http://127.0.0.1:3065')
  const [name, setName] = React.useState(() => {
    const keyName = (entry.name || '').trim()
    return keyName ? `Agent2API · ${keyName}` : 'Agent2API'
  })
  const [endpoint, setEndpoint] = React.useState('http://127.0.0.1:3065')
  const [endpointDirty, setEndpointDirty] = React.useState(false)
  const [model, setModel] = React.useState(EMPTY_MODEL)
  const [sonnetModel, setSonnetModel] = React.useState(EMPTY_MODEL)
  const [opusModel, setOpusModel] = React.useState(EMPTY_MODEL)
  const [haikuModel, setHaikuModel] = React.useState(EMPTY_MODEL)
  const [linkPreviewOpen, setLinkPreviewOpen] = React.useState(false)
  const [showRawKey, setShowRawKey] = React.useState(false)

  const allowedModels = React.useMemo(
    () => collectAllowedModels(entry, routingGroups, accounts, modelsByProvider),
    [entry, routingGroups, accounts, modelsByProvider],
  )

  React.useEffect(() => {
    let cancelled = false
    void gatewayBase().then(base => {
      if (cancelled) return
      const clean = base.replace(/\/+$/, '')
      setBaseOrigin(clean)
      setEndpoint(prev => {
        if (endpointDirty) return prev
        const meta = CC_SWITCH_APPS.find(item => item.id === appId) || CC_SWITCH_APPS[0]
        return `${clean}${meta.endpointSuffix}`
      })
    })
    return () => {
      cancelled = true
    }
  }, [appId, endpointDirty])

  const appMeta = CC_SWITCH_APPS.find(item => item.id === appId) || CC_SWITCH_APPS[0]
  const rawKey = (entry.key || '').trim()

  const handleAppChange = (nextApp: CcSwitchAppId) => {
    setAppId(nextApp)
    if (!endpointDirty) {
      const meta = CC_SWITCH_APPS.find(item => item.id === nextApp) || CC_SWITCH_APPS[0]
      setEndpoint(`${baseOrigin}${meta.endpointSuffix}`)
    }
  }

  const modelOptions = React.useMemo(
    () => [
      { value: EMPTY_MODEL, label: t('留空（由客户端默认决定）') },
      ...allowedModels.map(item => ({ value: item.id, label: item.label })),
    ],
    [allowedModels],
  )

  const resolveModel = (val: string) => (val === EMPTY_MODEL ? undefined : val)

  const deepLinkReal = buildCcSwitchDeepLink({
    app: appId,
    name,
    endpoint,
    apiKey: rawKey,
    model: resolveModel(model),
    sonnetModel: appId === 'claude' ? resolveModel(sonnetModel) : undefined,
    opusModel: appId === 'claude' ? resolveModel(opusModel) : undefined,
    haikuModel: appId === 'claude' ? resolveModel(haikuModel) : undefined,
    maskKey: false,
  })

  const deepLinkPreview = buildCcSwitchDeepLink({
    app: appId,
    name,
    endpoint,
    apiKey: rawKey,
    model: resolveModel(model),
    sonnetModel: appId === 'claude' ? resolveModel(sonnetModel) : undefined,
    opusModel: appId === 'claude' ? resolveModel(opusModel) : undefined,
    haikuModel: appId === 'claude' ? resolveModel(haikuModel) : undefined,
    maskKey: !showRawKey,
  })

  const canSubmit = Boolean(name.trim() && endpoint.trim() && rawKey)

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(deepLinkReal)
      toast(t('已复制 CC Switch 导入链接'))
    } catch (error) {
      toast(t('复制失败：{reason}', { reason: errorMessage(error) }), 'err')
    }
  }

  const handleLaunch = async () => {
    try {
      await launchCcSwitchUrl(deepLinkReal)
      toast(t('已唤起 CC Switch，请在弹窗中确认导入'))
    } catch (error) {
      toast(t('无法打开 CC Switch：{reason}', { reason: errorMessage(error) }), 'err')
    }
  }

  const renderModelSelect = (
    id: string,
    label: string,
    value: string,
    onChange: (next: string) => void,
  ) => {
    const selectedLabel = modelOptions.find(option => option.value === value)?.label || value
    return (
      <div className='flex flex-col gap-1.5'>
        <Label htmlFor={id} className='text-xs text-subtle'>{label}</Label>
        <Select value={value} onValueChange={next => { if (typeof next === 'string') onChange(next) }}>
          <SelectTrigger id={id} className='w-full'>
            <SelectValue>{selectedLabel}</SelectValue>
          </SelectTrigger>
          <SelectContent>
            {modelOptions.map(option => (
              <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
    )
  }

  return (
    <Dialog open onOpenChange={next => { if (!next) onClose() }}>
      <DialogContent className='max-w-[580px] flex flex-col max-h-[86vh] overflow-hidden'>
        <DialogHeader className='shrink-0'>
          <DialogTitle>{t('导入到 CC Switch')}</DialogTitle>
          <DialogDescription>
            {t('将当前网关和所选 API Key 作为供应商导入 CC Switch，不会覆盖你已有的其他供应商。')}
          </DialogDescription>
        </DialogHeader>

        <DialogBody className='flex-1 min-h-0 overflow-y-auto flex flex-col gap-4 py-3'>
          <div className='flex items-center justify-between gap-3 rounded-lg border border-border bg-muted/40 px-3 py-2.5'>
            <div className='min-w-0'>
              <div className='flex items-center gap-2'>
                <span className='text-sm font-medium truncate'>{entry.name || t('未命名')}</span>
                <code className='text-xs text-subtle'>{entry.masked || maskSecret(rawKey)}</code>
              </div>
              <div className='text-xs text-subtle mt-0.5 truncate'>
                {t('可用范围：{scope}', { scope: scopeSummary })}
              </div>
            </div>
            <Badge variant='secondary'>{appMeta.protocolHint}</Badge>
          </div>

          <div className='flex flex-col gap-1.5'>
            <Label className='text-xs text-subtle'>{t('导入到哪个工具')}</Label>
            <SegmentedControl<CcSwitchAppId>
              aria-label={t('选择目标工具')}
              value={appId}
              onValueChange={handleAppChange}
              options={CC_SWITCH_APPS.map(item => ({ value: item.id, label: item.label }))}
            />
          </div>

          {isWeb && (
            <Alert variant='default'>
              {t('已自动填入当前访问地址。点击「打开 CC Switch」将直接唤起本机 CC Switch；若需改用局域网 IP 或其他域名可直接修改。')}
            </Alert>
          )}

          <div className='grid grid-cols-1 gap-3 sm:grid-cols-2'>
            <div className='flex flex-col gap-1.5'>
              <Label htmlFor='ccsw-name' className='text-xs text-subtle'>{t('供应商名称')}</Label>
              <Input
                id='ccsw-name'
                value={name}
                onChange={e => setName(e.target.value)}
                placeholder='Agent2API'
              />
            </div>

            <div className='flex flex-col gap-1.5'>
              <Label htmlFor='ccsw-endpoint' className='text-xs text-subtle'>{t('网关地址（Endpoint）')}</Label>
              <Input
                id='ccsw-endpoint'
                value={endpoint}
                onChange={e => {
                  setEndpoint(e.target.value)
                  setEndpointDirty(true)
                }}
                placeholder='http://127.0.0.1:3065'
              />
            </div>
          </div>

          {appId === 'claude' ? (
            <div className='flex flex-col gap-2.5'>
              <div className='flex items-center justify-between gap-2'>
                <span className='text-xs font-medium'>{t('默认模型 / 路由分组（可选）')}</span>
                <span className='text-[11px] text-subtle'>{t('仅列出当前 Key 可用的模型与路由组')}</span>
              </div>
              <div className='grid grid-cols-1 gap-3 sm:grid-cols-2'>
                {renderModelSelect('ccsw-model-main', t('主模型'), model, setModel)}
                {renderModelSelect('ccsw-model-sonnet', t('Sonnet 档位'), sonnetModel, setSonnetModel)}
                {renderModelSelect('ccsw-model-opus', t('Opus 档位'), opusModel, setOpusModel)}
                {renderModelSelect('ccsw-model-haiku', t('Haiku 档位'), haikuModel, setHaikuModel)}
              </div>
            </div>
          ) : (
            renderModelSelect('ccsw-model-single', t('默认模型 / 路由分组（可选）'), model, setModel)
          )}

          <Collapsible open={linkPreviewOpen} onOpenChange={setLinkPreviewOpen}>
            <div className='flex items-center justify-between gap-2'>
              <CollapsibleTrigger render={<Button variant='ghost' size='sm' className='px-1.5 h-7 text-xs text-subtle' />}>
                <ChevronDownIcon className={linkPreviewOpen ? 'rotate-180 transition-transform' : 'transition-transform'} />
                {t('查看生成的导入链接')}
              </CollapsibleTrigger>
              {linkPreviewOpen && (
                <Button
                  variant='ghost'
                  size='sm'
                  className='h-7 px-2 text-xs text-subtle'
                  onClick={() => setShowRawKey(prev => !prev)}
                >
                  {showRawKey ? t('隐藏密钥') : t('显示完整密钥')}
                </Button>
              )}
            </div>
            <CollapsibleContent className='mt-1.5'>
              <div className='max-h-24 overflow-y-auto break-all rounded-md border border-border bg-muted/40 px-3 py-2 font-mono text-[11.5px] leading-relaxed text-subtle'>
                {deepLinkPreview}
              </div>
            </CollapsibleContent>
          </Collapsible>
        </DialogBody>

        <DialogFooter className='shrink-0 flex flex-wrap items-center justify-between gap-2 pt-3 border-t border-border'>
          <span className='text-xs text-subtle'>{t('需本机已安装 CC Switch，导入前会弹出确认')}</span>
          <div className='flex items-center gap-2'>
            <Button variant='ghost' size='sm' onClick={onClose}>{t('取消')}</Button>
            <Button variant='outline' size='sm' disabled={!canSubmit} onClick={() => void handleCopy()}>
              <CopyIcon />{t('复制链接')}
            </Button>
            <Button variant='default' size='sm' disabled={!canSubmit} onClick={() => void handleLaunch()}>
              <ExternalLinkIcon />{t('打开 CC Switch')}
            </Button>
          </div>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
