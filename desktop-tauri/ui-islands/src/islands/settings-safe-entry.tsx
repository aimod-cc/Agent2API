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
  Switch,
} from '@ui'
import {
  errorMessage,
  shared,
  toast,
  type SafeEntrySettings,
  type SafeEntrySnapshot,
} from './settings-model'
import { action, target } from './desktop-connection'
import { RefreshIcon } from './settings-account-ui'
import { t } from '../i18n'

const RANDOM_ALPHABET = 'abcdefghjkmnpqrstuvwxyz23456789'

function generateRandomEntry(length = 12): string {
  const bytes = new Uint8Array(length)
  if (typeof crypto !== 'undefined' && typeof crypto.getRandomValues === 'function') {
    crypto.getRandomValues(bytes)
  } else {
    for (let i = 0; i < length; i++) bytes[i] = Math.floor(Math.random() * 256)
  }
  let out = ''
  for (let i = 0; i < length; i++) {
    out += RANDOM_ALPHABET[bytes[i] % RANDOM_ALPHABET.length]
  }
  return out
}

function normalizeDraft(raw: string): string {
  return raw.trim().replace(/^\/+|\/+$/g, '').trim()
}

function resolveOriginBase(): string {
  const remote = target()
  if (remote?.base) return remote.base.replace(/\/+$/, '')
  const platform = shared().workbuddyDesktop?.platform
  if (platform === 'web' && typeof window !== 'undefined' && /^https?:$/i.test(window.location.protocol)) {
    return window.location.origin.replace(/\/+$/, '')
  }
  return ''
}

async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text)
      return true
    }
  } catch {
    /* fallback below */
  }
  try {
    const area = document.createElement('textarea')
    area.value = text
    area.style.position = 'fixed'
    area.style.opacity = '0'
    document.body.appendChild(area)
    area.select()
    const ok = document.execCommand('copy')
    area.remove()
    return ok
  } catch {
    return false
  }
}

export function SafeEntrySettingsPanel({ disabled = false }: { disabled?: boolean }) {
  const [data, setData] = React.useState<SafeEntrySnapshot | null>(null)
  const [draftPath, setDraftPath] = React.useState('')
  const [pendingEnable, setPendingEnable] = React.useState(false)
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')
  const pending = React.useRef(false)
  const prefix = React.useId()

  const applySnapshot = React.useCallback((snap: SafeEntrySnapshot | null | undefined) => {
    if (!snap || !snap.settings) {
      throw new Error(t('未能读取安全入口配置'))
    }
    setData(snap)
    setDraftPath(snap.envOverride || snap.settings.path || '')
    setPendingEnable(false)
  }, [])

  const load = React.useCallback(async () => {
    if (pending.current) return
    const api = shared().workbuddyDesktop
    if (!api?.getSafeEntry) {
      setError(t('当前版本服务端暂不支持管理面板安全入口'))
      return
    }
    pending.current = true
    setBusy(true)
    setError('')
    try {
      applySnapshot(await api.getSafeEntry())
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

  async function save(patch: Partial<SafeEntrySettings>, message?: string): Promise<void> {
    if (pending.current || disabled) return
    const api = shared().workbuddyDesktop
    if (!api?.saveSafeEntry) return
    pending.current = true
    setBusy(true)
    setError('')
    try {
      const next = await api.saveSafeEntry(patch)
      applySnapshot(next)
      if (target() && next) {
        const synced = next.effectiveEnabled ? next.effectivePath : ''
        await action('syncEntry', { entryPath: synced }).catch(() => {})
      }
      toast(message || t('安全入口配置已保存'))
    } catch (failure) {
      setError(errorMessage(failure))
    } finally {
      pending.current = false
      setBusy(false)
    }
  }

  const settings = data?.settings
  const envOverride = data?.envOverride || null
  const envDisabled = data?.envDisabled === true
  const effectiveEnabled = data?.effectiveEnabled === true
  const effectivePath = data?.effectivePath || ''
  const readOnlyByEnv = Boolean(envOverride)
  const locked = disabled || busy || !settings || readOnlyByEnv
  const cleanedDraft = normalizeDraft(draftPath)
  const switchChecked = readOnlyByEnv ? true : (pendingEnable || settings?.enabled === true)
  const pathChanged = cleanedDraft !== (settings?.path || '')
  const originBase = resolveOriginBase()
  const previewPath = effectivePath || cleanedDraft
  const previewUrl = previewPath ? (originBase ? `${originBase}/${previewPath}` : `/${previewPath}`) : ''

  function handleToggle(next: boolean): void {
    if (locked) return
    setError('')
    if (next) {
      if (cleanedDraft) {
        void save({ enabled: true, path: cleanedDraft }, t('已开启管理面板安全入口，请妥善保存入口地址'))
      } else {
        const generated = generateRandomEntry()
        setDraftPath(generated)
        setPendingEnable(true)
      }
      return
    }
    if (pendingEnable && !settings?.enabled) {
      setPendingEnable(false)
      return
    }
    void save({ enabled: false }, t('已关闭管理面板安全入口'))
  }

  function handleGenerate(): void {
    if (locked) return
    setError('')
    setDraftPath(generateRandomEntry())
  }

  function handleSubmit(event: React.FormEvent): void {
    event.preventDefault()
    if (locked) return
    const nextEnabled = pendingEnable ? true : settings?.enabled === true
    if (nextEnabled && !cleanedDraft) {
      setError(t('启用安全入口前请先填写或随机生成安全入口路径'))
      return
    }
    void save(
      { enabled: nextEnabled, path: cleanedDraft },
      nextEnabled
        ? t('安全入口已保存并生效，旧入口凭证已失效')
        : t('安全入口路径已保存'),
    )
  }

  async function handleCopy(value: string): Promise<void> {
    if (!value) return
    const ok = await copyText(value)
    toast(ok ? t('已复制到剪贴板') : t('复制失败，请手动选中复制'))
  }

  return (
    <Card render={<section />} className='panel' id='safe-entry-section'>
      <CardHeader>
        <div className='flex flex-wrap items-center gap-2'>
          <CardTitle>{t('管理面板安全入口')}</CardTitle>
          {settings ? (
            envDisabled ? (
              <Badge variant='warning' shape='tag'>{t('应急解锁中')}</Badge>
            ) : readOnlyByEnv ? (
              <Badge variant='outline' shape='tag'>{t('环境变量控制')}</Badge>
            ) : effectiveEnabled ? (
              <Badge variant='success'>
                <BadgeDot />
                {t('已开启')}
              </Badge>
            ) : (
              <Badge variant='outline'>{t('已关闭')}</Badge>
            )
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
              {t('检测到环境变量 AGENT2API_PANEL_ENTRY_DISABLE 已开启，当前安全入口检查已被临时跳过。排障完成后请移除该变量并重启服务。')}
            </AlertDescription>
          </Alert>
        ) : null}

        {readOnlyByEnv ? (
          <Alert variant='warning'>
            <AlertDescription>
              {t('当前安全入口由环境变量 AGENT2API_PANEL_ENTRY 指定，界面开关与路径已锁定为只读。')}
            </AlertDescription>
          </Alert>
        ) : null}

        <ItemGroup className='divide-y divide-hairline overflow-hidden rounded-md border border-border bg-surface'>
          <Item className='rounded-none px-3.5 py-2.5'>
            <ItemContent>
              <label htmlFor={`${prefix}-enabled`} className='block cursor-pointer'>
                <ItemTitle>{t('启用登录安全入口')}</ItemTitle>
                <ItemDescription>
                  {t('开启后未通过专属入口访问面板或登录接口将直接返回 404，不影响大模型 API（/v1/*）、健康检查与桌面本机会话。')}
                </ItemDescription>
              </label>
            </ItemContent>
            <ItemActions>
              <Switch
                id={`${prefix}-enabled`}
                checked={switchChecked}
                disabled={locked}
                onCheckedChange={handleToggle}
              />
            </ItemActions>
          </Item>
        </ItemGroup>

        <form className='flex flex-col gap-3' onSubmit={handleSubmit}>
          <Field>
            <FieldLabel htmlFor={`${prefix}-path`} className='text-[12.5px] font-medium text-foreground'>
              {t('安全入口路径')}
            </FieldLabel>
            <div className='flex flex-wrap items-center gap-2'>
              <div className='relative flex-1 min-w-[200px]'>
                <span className='pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 font-mono text-[13px] text-muted-foreground'>
                  /
                </span>
                <Input
                  id={`${prefix}-path`}
                  className='pl-6 font-mono'
                  value={draftPath}
                  maxLength={64}
                  disabled={locked}
                  autoComplete='off'
                  spellCheck={false}
                  placeholder={t('6~64 位字母、数字、- 或 _')}
                  onChange={event => {
                    setDraftPath(event.target.value)
                    setError('')
                  }}
                />
              </div>
              <Button
                type='button'
                variant='outline'
                size='sm'
                disabled={locked}
                onClick={handleGenerate}
              >
                {t('随机生成')}
              </Button>
              <Button
                type='submit'
                size='sm'
                disabled={locked || (!pendingEnable && !pathChanged)}
              >
                {pendingEnable ? t('保存并开启') : t('保存')}
              </Button>
            </div>
            <FieldDescription>
              {pendingEnable
                ? t('已生成随机安全入口，请先确认或记下该路径，点击「保存并开启」后生效。')
                : t('区分大小写，修改安全入口后其他浏览器已有的入口通行凭证会立即失效。')}
            </FieldDescription>
          </Field>
        </form>

        {previewUrl && (effectiveEnabled || pendingEnable) ? (
          <div className='flex flex-col gap-2 rounded-md border border-hairline bg-surface-2/50 px-3.5 py-2.5'>
            <div className='flex flex-wrap items-center justify-between gap-2'>
              <span className='text-[12.5px] font-medium text-foreground'>
                {effectiveEnabled ? t('当前安全入口地址') : t('开启后的入口地址预览')}
              </span>
              <Button
                type='button'
                variant='outline'
                size='sm'
                onClick={() => void handleCopy(previewUrl)}
              >
                {t('复制地址')}
              </Button>
            </div>
            <div className='break-all font-mono text-[12.5px] text-foreground'>
              {previewUrl}
            </div>
            <div className='text-[11.5px] text-muted-foreground'>
              {t('手机浏览器可直接访问 {mobilePath}；桌面端或手机 App 连接远端服务器时，请同步填写此安全入口。', {
                mobilePath: originBase ? `${originBase}/${previewPath}/m` : `/${previewPath}/m`,
              })}
            </div>
          </div>
        ) : null}

        {error ? (
          <Alert variant='destructive' className='whitespace-pre-wrap break-words'>
            {error}
          </Alert>
        ) : null}
      </CardContent>

      <CardFooter className='bg-surface-2/60'>
        {t('安全入口持久化保存在数据库中；忘记入口时可设置环境变量 AGENT2API_PANEL_ENTRY_DISABLE=1 并重启服务临时解除，或清理数据库 kv 表的 panelSafeEntry 记录。')}
      </CardFooter>
    </Card>
  )
}
