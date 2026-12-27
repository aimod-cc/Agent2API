import * as React from 'react'
import {
  Alert,
  AlertDescription,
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
  type IpWhitelistScope,
  type IpWhitelistSettings,
  type IpWhitelistSnapshot,
} from './settings-model'
import { RefreshIcon } from './settings-account-ui'
import { t } from '../i18n'

function scopeLabelOf(scope: IpWhitelistScope): string {
  if (scope === 'panel') return t('仅限制管理面板')
  if (scope === 'gateway') return t('仅限制网关 API')
  return t('管理面板与网关 API 全部限制')
}

export function IpWhitelistSettingsPanel({ disabled = false }: { disabled?: boolean }) {
  const [data, setData] = React.useState<IpWhitelistSnapshot | null>(null)
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')
  const [cidrInput, setCidrInput] = React.useState('')
  const [noteInput, setNoteInput] = React.useState('')
  const pending = React.useRef(false)
  const prefix = React.useId()

  const applySnapshot = React.useCallback((snap: IpWhitelistSnapshot | null | undefined) => {
    if (!snap || !snap.settings) {
      throw new Error(t('未能读取 IP 白名单配置'))
    }
    setData(snap)
  }, [])

  const load = React.useCallback(async () => {
    if (pending.current) return
    const api = shared().workbuddyDesktop
    if (!api?.getIpWhitelist) {
      setError(t('当前版本服务端暂不支持 IP 白名单管理'))
      return
    }
    pending.current = true
    setBusy(true)
    setError('')
    try {
      applySnapshot(await api.getIpWhitelist())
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

  async function saveSettings(patch: Partial<IpWhitelistSettings>, message?: string): Promise<void> {
    if (pending.current || disabled) return
    const api = shared().workbuddyDesktop
    if (!api?.saveIpWhitelistSettings) return
    pending.current = true
    setBusy(true)
    setError('')
    try {
      applySnapshot(await api.saveIpWhitelistSettings(patch))
      toast(message || t('IP 白名单配置已保存'))
    } catch (failure) {
      setError(errorMessage(failure))
    } finally {
      pending.current = false
      setBusy(false)
    }
  }

  async function addEntry(cidr: string, note?: string): Promise<boolean> {
    if (pending.current || disabled) return false
    const api = shared().workbuddyDesktop
    if (!api?.addIpWhitelistEntry) return false
    const clean = cidr.trim()
    if (!clean) {
      setError(t('请输入需要放行的 IP 地址或 CIDR 网段'))
      return false
    }
    pending.current = true
    setBusy(true)
    setError('')
    try {
      applySnapshot(await api.addIpWhitelistEntry({ cidr: clean, note: note?.trim() || undefined }))
      toast(t('已加入白名单：{cidr}', { cidr: clean }))
      return true
    } catch (failure) {
      setError(errorMessage(failure))
      return false
    } finally {
      pending.current = false
      setBusy(false)
    }
  }

  async function handleAddSubmit(event: React.FormEvent): Promise<void> {
    event.preventDefault()
    const ok = await addEntry(cidrInput, noteInput)
    if (ok) {
      setCidrInput('')
      setNoteInput('')
    }
  }

  async function handleRemove(cidr: string): Promise<void> {
    if (pending.current || disabled) return
    const api = shared().workbuddyDesktop
    if (!api?.removeIpWhitelistEntry) return
    pending.current = true
    setBusy(true)
    setError('')
    try {
      applySnapshot(await api.removeIpWhitelistEntry(cidr))
      toast(t('已移除白名单：{cidr}', { cidr }))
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
    if (!api?.clearIpWhitelist) return
    pending.current = true
    setBusy(true)
    setError('')
    try {
      applySnapshot(await api.clearIpWhitelist())
      toast(t('已清空手动添加的 IP 白名单规则'))
    } catch (failure) {
      setError(errorMessage(failure))
    } finally {
      pending.current = false
      setBusy(false)
    }
  }

  const settings = data?.settings
  const entries = data?.entries ?? []
  const envEntries = data?.envEntries ?? []
  const clientIp = data?.clientIp?.trim() || ''
  const envDisabled = data?.envDisabled === true
  const locked = disabled || busy || !settings
  const scope: IpWhitelistScope =
    settings?.scope === 'panel' || settings?.scope === 'gateway' ? settings.scope : 'all'
  const scopeLabel = scopeLabelOf(scope)
  const clientAlreadyAdded = Boolean(clientIp) && (
    entries.some(item => item.cidr === clientIp) || envEntries.includes(clientIp)
  )

  return (
    <Card render={<section />} className='panel' id='ip-whitelist-section'>
      <CardHeader>
        <div className='flex flex-wrap items-center gap-2'>
          <CardTitle>{t('全局 IP 白名单')}</CardTitle>
          {settings ? (
            envDisabled ? (
              <Badge variant='warning' shape='tag'>{t('应急解锁中')}</Badge>
            ) : settings.enabled ? (
              <Badge variant='success'>
                <BadgeDot />
                {t('白名单已开启')}
              </Badge>
            ) : (
              <Badge variant='outline'>{t('白名单已关闭')}</Badge>
            )
          ) : null}
          {entries.length + envEntries.length > 0 ? (
            <Badge variant='outline' shape='tag'>
              {t('共 {n} 条规则', { n: entries.length + envEntries.length })}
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
        {envDisabled ? (
          <Alert variant='warning'>
            <AlertDescription>
              {t('检测到环境变量 AGENT2API_IP_WHITELIST_DISABLE 已开启，当前 IP 白名单检查已被临时跳过。排障完成后请移除该变量并重启服务。')}
            </AlertDescription>
          </Alert>
        ) : null}

        <ItemGroup className='divide-y divide-hairline overflow-hidden rounded-md border border-border bg-surface'>
          <Item className='rounded-none px-3.5 py-2.5'>
            <ItemContent>
              <label htmlFor={`${prefix}-enabled`} className='block cursor-pointer'>
                <ItemTitle>{t('启用全局 IP 白名单')}</ItemTitle>
                <ItemDescription>
                  {t('开启后仅允许白名单内的 IP 或网段访问对应接口；健康检查（/health）与桌面本机会话始终放行')}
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
              <label htmlFor={`${prefix}-loopback`} className='block cursor-pointer'>
                <ItemTitle>{t('豁免本机回环地址（127.0.0.1 / ::1）')}</ItemTitle>
                <ItemDescription>
                  {t('反向代理部署请先配置 AGENT2API_TRUSTED_PROXIES，以免按代理 IP 放行或误拦真实访客。')}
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

        <Field>
          <FieldLabel htmlFor={`${prefix}-scope`} className='text-[12.5px] font-medium text-foreground'>
            {t('生效范围')}
          </FieldLabel>
          <Select
            value={scope}
            disabled={locked}
            onValueChange={value => {
              if (value === 'all' || value === 'panel' || value === 'gateway') {
                void saveSettings({ scope: value })
              }
            }}
          >
            <SelectTrigger id={`${prefix}-scope`} className='w-full sm:w-[280px]'>
              <SelectValue>{scopeLabel}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value='all'>{t('管理面板与网关 API 全部限制')}</SelectItem>
              <SelectItem value='panel'>{t('仅限制管理面板')}</SelectItem>
              <SelectItem value='gateway'>{t('仅限制网关 API')}</SelectItem>
            </SelectContent>
          </Select>
          <FieldDescription>
            {t('启用或删除规则时会校验是否会锁死当前访问 IP；误锁时也可通过环境变量应急解除。')}
          </FieldDescription>
        </Field>

        {envEntries.length > 0 ? (
          <div className='flex flex-col gap-2 rounded-md border border-hairline bg-surface-2/40 px-3.5 py-2.5'>
            <div className='text-[12.5px] font-medium text-foreground'>
              {t('环境变量只读规则（AGENT2API_IP_WHITELIST）')}
            </div>
            <div className='flex flex-wrap gap-1.5'>
              {envEntries.map(cidr => (
                <Badge key={cidr} variant='outline' shape='tag' className='font-mono'>
                  {cidr}
                </Badge>
              ))}
            </div>
          </div>
        ) : null}

        <div className='flex flex-col gap-2.5 border-t border-hairline pt-3'>
          <div className='flex flex-wrap items-center justify-between gap-2'>
            <div className='text-[13px] font-medium text-foreground'>
              {t('添加白名单规则')}
            </div>
            {clientIp ? (
              <div className='flex flex-wrap items-center gap-2'>
                <span className='font-mono text-[11.5px] text-muted-foreground'>
                  {t('当前识别 IP：{ip}', { ip: clientIp })}
                </span>
                <Button
                  type='button'
                  variant='outline'
                  size='sm'
                  disabled={locked || clientAlreadyAdded}
                  onClick={() => void addEntry(clientIp, t('当前设备'))}
                >
                  {clientAlreadyAdded ? t('当前 IP 已在白名单') : t('添加当前 IP')}
                </Button>
              </div>
            ) : null}
          </div>

          <form
            className='grid grid-cols-1 gap-2 sm:grid-cols-[1.2fr_1.4fr_auto]'
            onSubmit={event => { void handleAddSubmit(event) }}
          >
            <Input
              id={`${prefix}-cidr`}
              value={cidrInput}
              disabled={locked}
              placeholder={t('IP 或 CIDR（如 192.168.1.0/24）')}
              onChange={event => setCidrInput(event.target.value)}
            />
            <Input
              id={`${prefix}-note`}
              value={noteInput}
              disabled={locked}
              maxLength={120}
              placeholder={t('备注（可选，如 办公室出口）')}
              onChange={event => setNoteInput(event.target.value)}
            />
            <Button type='submit' variant='outline' size='sm' disabled={locked || !cidrInput.trim()}>
              {t('添加')}
            </Button>
          </form>
        </div>

        <div className='flex flex-col gap-2 border-t border-hairline pt-3'>
          <div className='flex items-center justify-between gap-2'>
            <span className='text-[13px] font-medium text-foreground'>
              {t('手动规则列表（{n}）', { n: entries.length })}
            </span>
            {entries.length > 0 ? (
              <Button variant='outline' size='sm' disabled={locked} onClick={() => void handleClearAll()}>
                {t('清空规则')}
              </Button>
            ) : null}
          </div>

          {entries.length === 0 ? (
            <div className='rounded-md border border-dashed border-hairline px-3.5 py-3 text-[12.5px] text-muted-foreground'>
              {envEntries.length > 0
                ? t('暂无手动规则，当前仅使用环境变量注入的只读规则。')
                : t('暂未添加白名单规则，启用前请先添加至少一条 IP 或 CIDR 网段。')}
            </div>
          ) : (
            <ItemGroup className='divide-y divide-hairline overflow-hidden rounded-md border border-border bg-surface'>
              {entries.map(entry => (
                <Item key={entry.cidr} size='sm' className='flex-wrap rounded-none px-3.5 py-2.5 sm:flex-nowrap'>
                  <ItemContent>
                    <ItemTitle className='font-mono text-[13px]'>{entry.cidr}</ItemTitle>
                    {entry.note ? <ItemDescription>{entry.note}</ItemDescription> : null}
                  </ItemContent>
                  <ItemActions>
                    <Button variant='outline' size='sm' disabled={locked} onClick={() => void handleRemove(entry.cidr)}>
                      {t('移除')}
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
        {t('白名单规则持久化保存到数据库；若意外将自己锁在面板外，可设置环境变量 AGENT2API_IP_WHITELIST_DISABLE=1 并重启服务临时解除。')}
      </CardFooter>
    </Card>
  )
}
