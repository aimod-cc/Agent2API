import * as React from 'react'
import {
  Alert,
  Badge,
  BadgeDot,
  Button,
  Card,
  CardAction,
  CardContent,
  CardFooter,
  CardHeader,
  CardTitle,
  Field,
  FieldDescription,
  FieldLabel,
  Input,
  Item,
  ItemActions,
  ItemContent,
  ItemDescription,
  ItemGroup,
  ItemTitle,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Switch,
} from '@ui'
import {
  errorMessage,
  shared,
  toast,
  type IpBanScope,
  type IpBlacklistSettings,
  type IpBlacklistSnapshot,
} from './settings-model'
import { RefreshIcon } from './settings-account-ui'
import { t } from '../i18n'

const MANUAL_DURATION_OPTIONS: Array<{ value: string; label: () => string; minutes: number | null }> = [
  { value: '5', label: () => t('5 分钟'), minutes: 5 },
  { value: '15', label: () => t('15 分钟'), minutes: 15 },
  { value: '60', label: () => t('1 小时'), minutes: 60 },
  { value: '1440', label: () => t('24 小时'), minutes: 1440 },
  { value: '0', label: () => t('永久封禁'), minutes: null },
]

function formatRemaining(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined) return t('永久')
  if (seconds <= 0) return t('即将解除')
  const hrs = Math.floor(seconds / 3600)
  const mins = Math.floor((seconds % 3600) / 60)
  const secs = seconds % 60
  if (hrs > 0) {
    return mins > 0
      ? t('剩余 {h} 小时 {m} 分钟', { h: hrs, m: mins })
      : t('剩余 {h} 小时', { h: hrs })
  }
  if (mins > 0) {
    return secs > 0
      ? t('剩余 {m} 分 {s} 秒', { m: mins, s: secs })
      : t('剩余 {m} 分钟', { m: mins })
  }
  return t('剩余 {s} 秒', { s: secs })
}

export function IpBlacklistSettingsPanel({ disabled = false }: { disabled?: boolean }) {
  const [data, setData] = React.useState<IpBlacklistSnapshot | null>(null)
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')
  const [maxFailuresInput, setMaxFailuresInput] = React.useState('5')
  const [banMinutesInput, setBanMinutesInput] = React.useState('5')
  const [gwMaxFailuresInput, setGwMaxFailuresInput] = React.useState('20')
  const [gwWindowSecondsInput, setGwWindowSecondsInput] = React.useState('300')
  const [gwBanMinutesInput, setGwBanMinutesInput] = React.useState('15')
  const [manualIp, setManualIp] = React.useState('')
  const [manualDuration, setManualDuration] = React.useState('60')
  const [manualReason, setManualReason] = React.useState('')
  const pending = React.useRef(false)
  const prefix = React.useId()

  const applySnapshot = React.useCallback((snap: IpBlacklistSnapshot | null | undefined) => {
    if (!snap || !snap.settings) {
      throw new Error(t('未能读取 IP 黑名单配置'))
    }
    setData(snap)
    setMaxFailuresInput(String(snap.settings.maxFailures))
    setBanMinutesInput(String(snap.settings.banMinutes))
    setGwMaxFailuresInput(String(snap.settings.gatewayMaxFailures ?? 20))
    setGwWindowSecondsInput(String(snap.settings.gatewayWindowSeconds ?? 300))
    setGwBanMinutesInput(String(snap.settings.gatewayBanMinutes ?? 15))
  }, [])

  const load = React.useCallback(async () => {
    if (pending.current) return
    const api = shared().workbuddyDesktop
    if (!api?.getIpBlacklist) {
      setError(t('当前版本服务端暂不支持 IP 黑名单管理'))
      return
    }
    pending.current = true
    setBusy(true)
    setError('')
    try {
      applySnapshot(await api.getIpBlacklist())
    } catch (failure) {
      setError(errorMessage(failure))
    } finally {
      pending.current = false
      setBusy(false)
    }
  }, [applySnapshot])

  React.useEffect(() => {
    void load()
  }, [load])

  async function saveSettings(patch: Partial<IpBlacklistSettings>, successMsg?: string): Promise<void> {
    if (pending.current || disabled) return
    const api = shared().workbuddyDesktop
    if (!api?.saveIpBlacklistSettings) return
    pending.current = true
    setBusy(true)
    setError('')
    try {
      const updated = await api.saveIpBlacklistSettings(patch)
      applySnapshot(updated)
      toast(successMsg || t('IP 黑名单配置已保存'))
    } catch (failure) {
      setError(errorMessage(failure))
    } finally {
      pending.current = false
      setBusy(false)
    }
  }

  async function handleSaveThresholds(event: React.FormEvent): Promise<void> {
    event.preventDefault()
    const parsedMax = Number.parseInt(maxFailuresInput.trim(), 10)
    const parsedMinutes = Number.parseInt(banMinutesInput.trim(), 10)
    if (!Number.isFinite(parsedMax) || parsedMax < 1 || parsedMax > 100) {
      setError(t('连续失败阈值需在 1 到 100 次之间'))
      return
    }
    if (!Number.isFinite(parsedMinutes) || parsedMinutes < 1 || parsedMinutes > 43200) {
      setError(t('基础封禁时长需在 1 到 43200 分钟之间'))
      return
    }
    await saveSettings({ maxFailures: parsedMax, banMinutes: parsedMinutes })
  }

  async function handleSaveGatewayThresholds(event: React.FormEvent): Promise<void> {
    event.preventDefault()
    const parsedMax = Number.parseInt(gwMaxFailuresInput.trim(), 10)
    const parsedWindow = Number.parseInt(gwWindowSecondsInput.trim(), 10)
    const parsedMinutes = Number.parseInt(gwBanMinutesInput.trim(), 10)
    if (!Number.isFinite(parsedMax) || parsedMax < 3 || parsedMax > 500) {
      setError(t('网关认证失败阈值需在 3 到 500 次之间'))
      return
    }
    if (!Number.isFinite(parsedWindow) || parsedWindow < 60 || parsedWindow > 3600) {
      setError(t('网关统计窗口需在 60 到 3600 秒之间'))
      return
    }
    if (!Number.isFinite(parsedMinutes) || parsedMinutes < 1 || parsedMinutes > 10080) {
      setError(t('网关封禁时长需在 1 到 10080 分钟之间'))
      return
    }
    await saveSettings({
      gatewayMaxFailures: parsedMax,
      gatewayWindowSeconds: parsedWindow,
      gatewayBanMinutes: parsedMinutes,
    })
  }

  async function handleManualBan(event: React.FormEvent): Promise<void> {
    event.preventDefault()
    if (pending.current || disabled) return
    const api = shared().workbuddyDesktop
    if (!api?.banIpAddress) return
    const ip = manualIp.trim()
    if (!ip) {
      setError(t('请输入需要封禁的 IP 地址'))
      return
    }
    const option = MANUAL_DURATION_OPTIONS.find(item => item.value === manualDuration)
    pending.current = true
    setBusy(true)
    setError('')
    try {
      const updated = await api.banIpAddress({
        ip,
        durationMinutes: option ? option.minutes : 60,
        reason: manualReason.trim() || undefined,
      })
      applySnapshot(updated)
      setManualIp('')
      setManualReason('')
      toast(t('已封禁 IP：{ip}', { ip }))
    } catch (failure) {
      setError(errorMessage(failure))
    } finally {
      pending.current = false
      setBusy(false)
    }
  }

  async function handleUnban(ip: string): Promise<void> {
    if (pending.current || disabled) return
    const api = shared().workbuddyDesktop
    if (!api?.unbanIpAddress) return
    pending.current = true
    setBusy(true)
    setError('')
    try {
      const updated = await api.unbanIpAddress(ip)
      applySnapshot(updated)
      toast(t('已解封 IP：{ip}', { ip }))
    } catch (failure) {
      setError(errorMessage(failure))
    } finally {
      pending.current = false
      setBusy(false)
    }
  }

  async function handleClearAll(): Promise<void> {
    if (pending.current || disabled) return
    const api = shared().workbuddyDesktop
    if (!api?.clearIpBlacklist) return
    pending.current = true
    setBusy(true)
    setError('')
    try {
      const updated = await api.clearIpBlacklist()
      applySnapshot(updated)
      toast(t('已清空 IP 黑名单'))
    } catch (failure) {
      setError(errorMessage(failure))
    } finally {
      pending.current = false
      setBusy(false)
    }
  }

  const settings = data?.settings
  const entries = data?.entries ?? []
  const locked = disabled || busy || !settings
  const baseMin = settings?.banMinutes ?? 5
  const capMin = data?.progressiveCapMinutes ?? 1440
  const step2 = Math.min(baseMin * 3, capMin)
  const step3 = Math.min(baseMin * 9, capMin)
  const thresholdsDirty = settings
    ? (maxFailuresInput.trim() !== String(settings.maxFailures) || banMinutesInput.trim() !== String(settings.banMinutes))
    : false
  const gwEnabled = settings?.gatewayAuthEnabled !== false
  const gwDirty = settings
    ? (
      gwMaxFailuresInput.trim() !== String(settings.gatewayMaxFailures ?? 20)
      || gwWindowSecondsInput.trim() !== String(settings.gatewayWindowSeconds ?? 300)
      || gwBanMinutesInput.trim() !== String(settings.gatewayBanMinutes ?? 15)
    )
    : false
  const scope: IpBanScope = settings?.scope === 'all' ? 'all' : 'panel'
  const scopeLabel = scope === 'all'
    ? t('管理面板与 /v1 API 全部拦截')
    : t('仅拦截管理面板（推荐）')
  const manualDurationLabel = MANUAL_DURATION_OPTIONS.find(o => o.value === manualDuration)?.label() || t('1 小时')

  return (
    <Card render={<section />} className='panel' id='ip-blacklist-section'>
      <CardHeader>
        <div className='flex flex-wrap items-center gap-2'>
          <CardTitle>{t('IP 黑名单与防爆破')}</CardTitle>
          {settings ? (
            settings.enabled ? (
              <Badge variant='success'>
                <BadgeDot />
                {t('防爆破已开启')}
              </Badge>
            ) : (
              <Badge variant='outline'>{t('防爆破已关闭')}</Badge>
            )
          ) : null}
          {entries.length > 0 ? (
            <Badge variant='warning' shape='tag'>
              {t('已封禁 {n} 个 IP', { n: entries.length })}
            </Badge>
          ) : null}
        </div>
        <CardAction>
          <Button variant='outline' size='sm' disabled={busy || disabled} onClick={() => void load()}>
            <RefreshIcon />
            {t('刷新')}
          </Button>
        </CardAction>
      </CardHeader>

      <CardContent className='flex flex-col gap-4'>
        <ItemGroup className='divide-y divide-hairline overflow-hidden rounded-md border border-border bg-surface'>
          <Item className='rounded-none px-3.5 py-2.5'>
            <ItemContent>
              <label htmlFor={`${prefix}-enabled`} className='block cursor-pointer'>
                <ItemTitle>{t('连续登录失败自动封禁 IP')}</ItemTitle>
                <ItemDescription>
                  {t('类似 Fail2ban，账号或密码连续输错达到阈值后自动封禁未登录来源 IP（已登录管理员会话不会被自动反锁）')}
                </ItemDescription>
              </label>
            </ItemContent>
            <ItemActions>
              <Switch
                id={`${prefix}-enabled`}
                checked={settings?.enabled === true}
                disabled={locked}
                onCheckedChange={value => void saveSettings({ enabled: value })}
              />
            </ItemActions>
          </Item>

          <Item className='rounded-none px-3.5 py-2.5'>
            <ItemContent>
              <label htmlFor={`${prefix}-progressive`} className='block cursor-pointer'>
                <ItemTitle>{t('递增封禁时长')}</ItemTitle>
                <ItemDescription>
                  {t('24 小时内反复触发自动封禁时按 3 倍递增（例如 {b1} 分钟 → {b2} 分钟 → {b3} 分钟，上限 24 小时），登录成功或手动解封后重置', {
                    b1: baseMin,
                    b2: step2,
                    b3: step3,
                  })}
                </ItemDescription>
              </label>
            </ItemContent>
            <ItemActions>
              <Switch
                id={`${prefix}-progressive`}
                checked={settings?.progressive === true}
                disabled={locked || !settings?.enabled}
                onCheckedChange={value => void saveSettings({ progressive: value })}
              />
            </ItemActions>
          </Item>

          <Item className='rounded-none px-3.5 py-2.5'>
            <ItemContent>
              <label htmlFor={`${prefix}-loopback`} className='block cursor-pointer'>
                <ItemTitle>{t('豁免本机回环地址（127.0.0.1 / ::1）')}</ItemTitle>
                <ItemDescription>
                  {t('防止本机调试或反向代理未配置透传时误封本机。若前置了 Nginx / Cloudflare，请设置环境变量 AGENT2API_TRUSTED_PROXIES 以识别真实访客 IP。')}
                </ItemDescription>
              </label>
            </ItemContent>
            <ItemActions>
              <Switch
                id={`${prefix}-loopback`}
                checked={settings?.exemptLoopback !== false}
                disabled={locked}
                onCheckedChange={value => void saveSettings({ exemptLoopback: value })}
              />
            </ItemActions>
          </Item>
        </ItemGroup>

        <form className='grid grid-cols-1 gap-3 sm:grid-cols-3 sm:items-end' onSubmit={event => { void handleSaveThresholds(event) }}>
          <Field>
            <FieldLabel htmlFor={`${prefix}-max-failures`} className='text-[12.5px] font-medium text-foreground'>
              {t('连续失败阈值（次）')}
            </FieldLabel>
            <Input
              id={`${prefix}-max-failures`}
              type='number'
              min={1}
              max={100}
              value={maxFailuresInput}
              disabled={locked || !settings?.enabled}
              onChange={event => setMaxFailuresInput(event.target.value)}
            />
          </Field>

          <Field>
            <FieldLabel htmlFor={`${prefix}-ban-minutes`} className='text-[12.5px] font-medium text-foreground'>
              {t('基础封禁时长（分钟）')}
            </FieldLabel>
            <Input
              id={`${prefix}-ban-minutes`}
              type='number'
              min={1}
              max={43200}
              value={banMinutesInput}
              disabled={locked || !settings?.enabled}
              onChange={event => setBanMinutesInput(event.target.value)}
            />
          </Field>

          <div className='flex items-center'>
            <Button type='submit' variant='outline' size='sm' disabled={locked || !settings?.enabled || !thresholdsDirty}>
              {t('保存阈值')}
            </Button>
          </div>
        </form>

        <Field>
          <FieldLabel htmlFor={`${prefix}-scope`} className='text-[12.5px] font-medium text-foreground'>
            {t('拦截范围')}
          </FieldLabel>
          <Select
            value={scope}
            disabled={locked}
            onValueChange={value => {
              if (value === 'panel' || value === 'all') {
                void saveSettings({ scope: value })
              }
            }}
          >
            <SelectTrigger id={`${prefix}-scope`} className='w-full sm:w-[280px]'>
              <SelectValue>{scopeLabel}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value='panel'>{t('仅拦截管理面板（推荐）')}</SelectItem>
              <SelectItem value='all'>{t('管理面板与 /v1 API 全部拦截')}</SelectItem>
            </SelectContent>
          </Select>
          <FieldDescription>
            {scope === 'panel'
              ? t('仅拦截被封禁 IP 对管理面板登录与管理接口的访问，不影响正常的 /v1 API 转发。')
              : t('被封禁 IP 访问管理面板以及 /v1、/v1beta、/mcp 转发接口时都会被直接拒绝。')}
          </FieldDescription>
        </Field>

        <div className='flex flex-col gap-3 border-t border-hairline pt-3'>
          <ItemGroup className='overflow-hidden rounded-md border border-border bg-surface'>
            <Item className='rounded-none px-3.5 py-2.5'>
              <ItemContent>
                <label htmlFor={`${prefix}-gw-enabled`} className='block cursor-pointer'>
                  <ItemTitle>{t('网关 API 防爆破（401 自动封禁）')}</ItemTitle>
                  <ItemDescription>
                    {t('仅统计缺少或无效 API Key 导致的 401 响应（不计入 403/429）；触发后仅拦截该 IP 的网关转发接口，不会连带封禁管理面板')}
                  </ItemDescription>
                </label>
              </ItemContent>
              <ItemActions>
                <Switch
                  id={`${prefix}-gw-enabled`}
                  checked={gwEnabled}
                  disabled={locked}
                  onCheckedChange={value => void saveSettings({ gatewayAuthEnabled: value })}
                />
              </ItemActions>
            </Item>
          </ItemGroup>

          <form
            className='grid grid-cols-1 gap-3 sm:grid-cols-4 sm:items-end'
            onSubmit={event => { void handleSaveGatewayThresholds(event) }}
          >
            <Field>
              <FieldLabel htmlFor={`${prefix}-gw-max`} className='text-[12.5px] font-medium text-foreground'>
                {t('401 失败阈值（次）')}
              </FieldLabel>
              <Input
                id={`${prefix}-gw-max`}
                type='number'
                min={3}
                max={500}
                value={gwMaxFailuresInput}
                disabled={locked || !gwEnabled}
                onChange={event => setGwMaxFailuresInput(event.target.value)}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor={`${prefix}-gw-window`} className='text-[12.5px] font-medium text-foreground'>
                {t('统计窗口（秒）')}
              </FieldLabel>
              <Input
                id={`${prefix}-gw-window`}
                type='number'
                min={60}
                max={3600}
                value={gwWindowSecondsInput}
                disabled={locked || !gwEnabled}
                onChange={event => setGwWindowSecondsInput(event.target.value)}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor={`${prefix}-gw-ban`} className='text-[12.5px] font-medium text-foreground'>
                {t('封禁时长（分钟）')}
              </FieldLabel>
              <Input
                id={`${prefix}-gw-ban`}
                type='number'
                min={1}
                max={10080}
                value={gwBanMinutesInput}
                disabled={locked || !gwEnabled}
                onChange={event => setGwBanMinutesInput(event.target.value)}
              />
            </Field>
            <div className='flex items-center'>
              <Button type='submit' variant='outline' size='sm' disabled={locked || !gwEnabled || !gwDirty}>
                {t('保存网关阈值')}
              </Button>
            </div>
          </form>
        </div>

        <div className='flex flex-col gap-2.5 border-t border-hairline pt-3'>
          <div className='flex flex-wrap items-center justify-between gap-2'>
            <div className='text-[13px] font-medium text-foreground'>
              {t('手动封禁 IP')}
            </div>
            {data?.clientIp ? (
              <span className='text-[11.5px] text-muted-foreground'>
                {t('当前访问 IP：{ip}', { ip: data.clientIp })}
              </span>
            ) : null}
          </div>

          <form className='grid grid-cols-1 gap-2 sm:grid-cols-[1.2fr_0.9fr_1.2fr_auto]' onSubmit={event => { void handleManualBan(event) }}>
            <Input
              id={`${prefix}-manual-ip`}
              value={manualIp}
              disabled={locked}
              placeholder={t('IP 地址（如 203.0.113.10）')}
              onChange={event => setManualIp(event.target.value)}
            />
            <Select
              value={manualDuration}
              disabled={locked}
              onValueChange={value => { if (value) setManualDuration(value) }}
            >
              <SelectTrigger id={`${prefix}-manual-duration`}>
                <SelectValue>{manualDurationLabel}</SelectValue>
              </SelectTrigger>
              <SelectContent>
                {MANUAL_DURATION_OPTIONS.map(option => (
                  <SelectItem key={option.value} value={option.value}>{option.label()}</SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Input
              id={`${prefix}-manual-reason`}
              value={manualReason}
              disabled={locked}
              maxLength={200}
              placeholder={t('备注原因（可选）')}
              onChange={event => setManualReason(event.target.value)}
            />
            <Button type='submit' variant='outline' size='sm' disabled={locked || !manualIp.trim()}>
              {t('封禁')}
            </Button>
          </form>
        </div>

        <div className='flex flex-col gap-2 border-t border-hairline pt-3'>
          <div className='flex items-center justify-between gap-2'>
            <span className='text-[13px] font-medium text-foreground'>
              {t('当前封禁列表（{n}）', { n: entries.length })}
            </span>
            {entries.length > 0 ? (
              <Button variant='outline' size='sm' disabled={locked} onClick={() => void handleClearAll()}>
                {t('全部解封')}
              </Button>
            ) : null}
          </div>

          {entries.length === 0 ? (
            <div className='rounded-md border border-dashed border-hairline px-3.5 py-3 text-[12.5px] text-muted-foreground'>
              {t('当前没有被封禁的 IP')}
            </div>
          ) : (
            <ItemGroup className='divide-y divide-hairline overflow-hidden rounded-md border border-border bg-surface'>
              {entries.map(entry => (
                <Item key={entry.ip} size='sm' className='flex-wrap rounded-none px-3.5 py-2.5 sm:flex-nowrap'>
                  <ItemContent>
                    <ItemTitle className='flex flex-wrap items-center gap-2 font-mono text-[13px]'>
                      <span>{entry.ip}</span>
                      <Badge variant={entry.source === 'manual' ? 'brand' : 'warning'} shape='tag'>
                        {entry.source === 'manual' ? t('手动封禁') : t('自动封禁')}
                      </Badge>
                      {entry.blockGateway ? (
                        <Badge variant='outline' shape='tag'>
                          {entry.blockPanel === false ? t('仅拦截网关') : t('网关认证封禁')}
                        </Badge>
                      ) : null}
                      {entry.strikes > 1 ? (
                        <Badge variant='outline' shape='tag'>
                          {t('第 {n} 次', { n: entry.strikes })}
                        </Badge>
                      ) : null}
                      <span className='font-sans text-[11.5px] font-normal text-muted-foreground'>
                        {formatRemaining(entry.remainingSeconds)}
                      </span>
                    </ItemTitle>
                    {entry.reason ? (
                      <ItemDescription>{entry.reason}</ItemDescription>
                    ) : null}
                  </ItemContent>
                  <ItemActions>
                    <Button variant='outline' size='sm' disabled={locked} onClick={() => void handleUnban(entry.ip)}>
                      {t('解封')}
                    </Button>
                  </ItemActions>
                </Item>
              ))}
            </ItemGroup>
          )}
        </div>

        {error ? (
          <Alert variant='destructive' className='whitespace-pre-wrap break-words'>
            {error}
          </Alert>
        ) : null}
      </CardContent>

      <CardFooter className='bg-surface-2/60'>
        {t('黑名单规则与封禁记录会持久化保存到数据库，服务重启后依然生效。')}
      </CardFooter>
    </Card>
  )
}
