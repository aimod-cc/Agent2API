import * as React from 'react'
import { Alert, Button, Card, CardContent, Input, Label } from '@ui'
import { t } from '../i18n'
import { errorMessage, shared, toast } from './settings-model'
import { PanelHead, RefreshButton, StatusBadge, SwitchRow } from './settings/settings-primitives'

const DEFAULT_TIMEOUT_SECS = 20
const MIN_TIMEOUT_SECS = 5
const MAX_TIMEOUT_SECS = 120
const MAX_MODEL_LEN = 256

export type SafeguardsConfig = {
  enabled: boolean
  classifierModel: string
  timeoutSecs: number
}

type LoadStatus = 'loading' | 'ready' | 'unsupported' | 'unavailable'

function looksUnsupported(error: unknown): boolean {
  const text = errorMessage(error).toLowerCase()
  return text.includes('404') || text.includes('not found')
}

function parseSafeguards(value: unknown): SafeguardsConfig | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const record = value as Record<string, unknown>
  if (typeof record.enabled !== 'boolean') return null
  const classifierModel = typeof record.classifierModel === 'string' ? record.classifierModel : ''
  const rawTimeout = Number(record.timeoutSecs)
  const timeoutSecs = Number.isInteger(rawTimeout) && rawTimeout >= MIN_TIMEOUT_SECS && rawTimeout <= MAX_TIMEOUT_SECS
    ? rawTimeout
    : DEFAULT_TIMEOUT_SECS
  return {
    enabled: record.enabled,
    classifierModel,
    timeoutSecs,
  }
}

function collectModelOptions(manage: unknown, routingGroups: unknown): string[] {
  const seen = new Set<string>()
  const add = (value: unknown) => {
    if (typeof value !== 'string') return
    const trimmed = value.trim()
    if (trimmed) seen.add(trimmed)
  }
  if (manage && typeof manage === 'object') {
    const record = manage as Record<string, unknown>
    if (Array.isArray(record.models)) {
      for (const item of record.models) {
        if (!item || typeof item !== 'object') continue
        const row = item as Record<string, unknown>
        if (row.enabled === false) continue
        add(row.id)
        if (Array.isArray(row.aliases)) {
          for (const alias of row.aliases) add(alias)
        }
      }
    }
    if (Array.isArray(record.mappings)) {
      for (const item of record.mappings) {
        if (!item || typeof item !== 'object') continue
        const row = item as Record<string, unknown>
        if (row.enabled === false) continue
        add(row.alias)
      }
    }
  }
  if (routingGroups && typeof routingGroups === 'object') {
    const record = routingGroups as Record<string, unknown>
    if (Array.isArray(record.groups)) {
      for (const item of record.groups) {
        if (!item || typeof item !== 'object') continue
        const entry = item as Record<string, unknown>
        const group = (entry.group && typeof entry.group === 'object' ? entry.group : entry) as Record<string, unknown>
        add(group.model)
      }
    }
  }
  return Array.from(seen).sort((a, b) => a.localeCompare(b))
}

function validateModel(raw: string): string {
  const trimmed = raw.trim()
  if (Array.from(trimmed).length > MAX_MODEL_LEN || /[\x00-\x1f\x7f]/.test(trimmed)) {
    return t('审核模型名称不能超过 {max} 个字符或包含控制字符', { max: MAX_MODEL_LEN })
  }
  return ''
}

export function SafeguardsPanel({ active = true }: { active?: boolean }) {
  const [status, setStatus] = React.useState<LoadStatus>('loading')
  const [saved, setSaved] = React.useState<SafeguardsConfig>({
    enabled: false,
    classifierModel: '',
    timeoutSecs: DEFAULT_TIMEOUT_SECS,
  })
  const [modelDraft, setModelDraft] = React.useState('')
  const [timeoutDraft, setTimeoutDraft] = React.useState(String(DEFAULT_TIMEOUT_SECS))
  const [modelOptions, setModelOptions] = React.useState<string[]>([])
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')
  const mounted = React.useRef(true)
  const pending = React.useRef(false)
  const datalistId = React.useId()

  React.useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])

  const applySaved = React.useCallback((next: SafeguardsConfig) => {
    setSaved(next)
    setModelDraft(next.classifierModel)
    setTimeoutDraft(String(next.timeoutSecs))
    setStatus('ready')
  }, [])

  const loadModels = React.useCallback(async () => {
    const desktop = shared().workbuddyDesktop as {
      getModelManage?: () => Promise<unknown>
      getRoutingGroups?: () => Promise<unknown>
    } | undefined
    if (!desktop?.getModelManage && !desktop?.getRoutingGroups) return
    const [manageRes, groupsRes] = await Promise.allSettled([
      desktop.getModelManage ? desktop.getModelManage() : Promise.resolve(null),
      desktop.getRoutingGroups ? desktop.getRoutingGroups() : Promise.resolve(null),
    ])
    const manage = manageRes.status === 'fulfilled' ? manageRes.value : null
    const groups = groupsRes.status === 'fulfilled' ? groupsRes.value : null
    if (mounted.current) setModelOptions(collectModelOptions(manage, groups))
  }, [])

  const load = React.useCallback(async (showToast = false) => {
    if (pending.current) return
    const getter = shared().workbuddyDesktop?.getSafeguards
    if (!getter) {
      setStatus('unsupported')
      setError('')
      return
    }
    pending.current = true
    setBusy(true)
    setError('')
    try {
      const raw = await getter()
      if (!mounted.current) return
      const parsed = parseSafeguards(raw)
      if (!parsed) {
        setStatus('unavailable')
        setError(t('未能读取 Claude Code 自动模式安全检查设置'))
      } else {
        applySaved(parsed)
        if (showToast) toast(t('安全检查设置已刷新'))
      }
    } catch (failure) {
      if (!mounted.current) return
      if (looksUnsupported(failure)) {
        setStatus('unsupported')
        setError('')
      } else {
        setStatus('unavailable')
        setError(errorMessage(failure))
      }
    } finally {
      pending.current = false
      if (mounted.current) setBusy(false)
    }
  }, [applySaved])

  React.useEffect(() => {
    if (!active) return
    void load(false)
    void loadModels()
  }, [active, load, loadModels])

  async function saveEnabled(next: boolean) {
    if (pending.current || status !== 'ready') return
    const saver = shared().workbuddyDesktop?.saveSafeguards
    if (!saver) return
    pending.current = true
    setBusy(true)
    setError('')
    const previous = saved
    setSaved({ ...previous, enabled: next })
    try {
      const raw = await saver({ enabled: next })
      if (!mounted.current) return
      const parsed = parseSafeguards(raw)
      if (!parsed) throw new Error(t('未能读取保存后的安全检查设置'))
      setSaved(parsed)
      setModelDraft(curr => (curr === previous.classifierModel ? parsed.classifierModel : curr))
      setTimeoutDraft(curr => (curr === String(previous.timeoutSecs) ? String(parsed.timeoutSecs) : curr))
      setStatus('ready')
      toast(next ? t('✅ Claude Code 自动模式安全检查已开启') : t('已关闭 Claude Code 自动模式安全检查'))
    } catch (failure) {
      if (!mounted.current) return
      setSaved(previous)
      const detail = errorMessage(failure)
      setError(detail)
      toast(t('保存失败：{message}', { message: detail }), 'err')
    } finally {
      pending.current = false
      if (mounted.current) setBusy(false)
    }
  }

  const trimmedModel = modelDraft.trim()
  const modelError = validateModel(modelDraft)
  const parsedTimeout = Number(timeoutDraft)
  const timeoutValid = Number.isInteger(parsedTimeout)
    && parsedTimeout >= MIN_TIMEOUT_SECS
    && parsedTimeout <= MAX_TIMEOUT_SECS
  const dirty = trimmedModel !== saved.classifierModel || parsedTimeout !== saved.timeoutSecs

  async function saveParams() {
    if (pending.current || status !== 'ready' || !dirty || modelError || !timeoutValid) return
    const saver = shared().workbuddyDesktop?.saveSafeguards
    if (!saver) return
    pending.current = true
    setBusy(true)
    setError('')
    try {
      const raw = await saver({
        classifierModel: trimmedModel,
        timeoutSecs: parsedTimeout,
      })
      if (!mounted.current) return
      const parsed = parseSafeguards(raw)
      if (!parsed) throw new Error(t('未能读取保存后的安全检查设置'))
      applySaved(parsed)
      toast(t('✅ 安全检查设置已保存'))
    } catch (failure) {
      if (!mounted.current) return
      const detail = errorMessage(failure)
      setError(detail)
      toast(t('保存失败：{message}', { message: detail }), 'err')
    } finally {
      pending.current = false
      if (mounted.current) setBusy(false)
    }
  }

  const badge = status === 'ready'
    ? <StatusBadge tone={saved.enabled ? 'ok' : 'idle'}>{saved.enabled ? t('已开启') : t('已关闭')}</StatusBadge>
    : status === 'unsupported'
      ? <StatusBadge tone='idle'>{t('需更新服务端')}</StatusBadge>
      : status === 'unavailable'
        ? <StatusBadge tone='bad'>{t('读取失败')}</StatusBadge>
        : <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>

  return (
    <Card render={<section />} className='panel'>
      <PanelHead
        title={t('Claude Code 自动模式安全检查')}
        tip={t('新版 Claude Code 在 Auto mode 下会要求服务端返回工具调用安全审核结果（safeguards）。开启并指定审核模型后，使用第三方模型时也可正常保持自动模式。')}
        badge={badge}
        actions={<RefreshButton id='btn-safeguards-refresh' onClick={() => void load(true)} />}
      />
      <CardContent className='panel-body flex flex-col gap-3'>
        {status === 'unsupported' ? (
          <div className='hint retention-note'>
            {t('当前连接的服务端版本暂不支持服务器端安全检查配置，请升级到 v3.7.4 及以上版本。')}
          </div>
        ) : (
          <>
            <div className='settings-switches'>
              <SwitchRow
                id='settings-safeguards-enabled'
                label={t('启用 Claude Code Auto mode 服务器端安全检查')}
                checked={saved.enabled}
                disabled={busy || status !== 'ready'}
                onCheckedChange={next => void saveEnabled(next)}
              />
            </div>

            {status === 'ready' && saved.enabled && !saved.classifierModel.trim() ? (
              <Alert variant='warning'>
                {t('尚未指定审核模型：请先填写并保存一个可用的轻量模型，否则安全检查将返回 unsupported，Claude Code 仍会退回手动确认。')}
              </Alert>
            ) : null}

            <div className='retention-list'>
              <div className='retention-row'>
                <Label htmlFor='settings-safeguards-model'>{t('安全审核模型')}</Label>
                <div className='flex flex-wrap items-center gap-2'>
                  <Input
                    id='settings-safeguards-model'
                    className='w-[280px] max-w-full font-mono text-[13px]'
                    list={datalistId}
                    spellCheck={false}
                    autoComplete='off'
                    maxLength={MAX_MODEL_LEN}
                    placeholder={t('例如：claude-haiku-4-5 或轻量路由组名')}
                    value={modelDraft}
                    disabled={busy || status !== 'ready'}
                    onChange={event => { setError(''); setModelDraft(event.target.value) }}
                    onKeyDown={event => { if (event.key === 'Enter') void saveParams() }}
                  />
                  {modelOptions.length > 0 ? (
                    <datalist id={datalistId}>
                      {modelOptions.map(model => <option key={model} value={model} />)}
                    </datalist>
                  ) : null}
                </div>
                <div className='hint'>
                  {t('支持当前网关里任意已启用模型、别名或路由组，建议选择响应快、成本低的轻量模型。')}
                </div>
              </div>

              <div className='retention-row'>
                <Label htmlFor='settings-safeguards-timeout'>{t('单次审核超时')}</Label>
                <div className='flex flex-wrap items-center gap-2'>
                  <Input
                    id='settings-safeguards-timeout'
                    className='w-[110px] font-mono text-[13px]'
                    type='number'
                    min={MIN_TIMEOUT_SECS}
                    max={MAX_TIMEOUT_SECS}
                    step={1}
                    inputMode='numeric'
                    aria-label={t('单次审核超时')}
                    value={timeoutDraft}
                    disabled={busy || status !== 'ready'}
                    onChange={event => { setError(''); setTimeoutDraft(event.target.value) }}
                    onKeyDown={event => { if (event.key === 'Enter') void saveParams() }}
                  />
                  <span className='text-muted-foreground'>{t('秒')}</span>
                  <Button
                    id='btn-safeguards-save'
                    disabled={busy || status !== 'ready' || !dirty || Boolean(modelError) || !timeoutValid}
                    onClick={() => void saveParams()}
                  >
                    {t('保存')}
                  </Button>
                </div>
                <div className='hint'>
                  {t('范围 {min}~{max} 秒（默认 20 秒）。超时、审核模型异常或结果无法解析时按安全优先策略拒绝自动放行。', {
                    min: MIN_TIMEOUT_SECS,
                    max: MAX_TIMEOUT_SECS,
                  })}
                </div>
              </div>
            </div>

            {modelError ? <div className='hint text-destructive' role='alert'>{modelError}</div> : null}
            {!timeoutValid && timeoutDraft !== '' ? (
              <div className='hint text-destructive' role='alert'>
                {t('超时时间必须是 {min}~{max} 的整数', { min: MIN_TIMEOUT_SECS, max: MAX_TIMEOUT_SECS })}
              </div>
            ) : null}
            {error ? <Alert variant='destructive'>{error}</Alert> : null}

            <div className='hint retention-note'>
              {t('默认关闭，开启后仅对携带 safeguards 字段的 Anthropic /v1/messages 请求生效：转发给第三方上游前自动剥离不兼容扩展头，再由所选审核模型评估工具调用安全性。此处保存的配置优先于环境变量 AGENT2API_SAFEGUARDS_*。')}
            </div>
          </>
        )}
      </CardContent>
    </Card>
  )
}
