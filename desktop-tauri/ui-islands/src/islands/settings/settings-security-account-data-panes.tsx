import * as React from 'react'
import {
  Alert,
  AlertDescription,
  Avatar,
  AvatarFallback,
  Badge,
  BadgeDot,
  Button,
  Card,
  CardAction,
  CardContent,
  CardHeader,
  CardTitle,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  Item,
  ItemActions,
  ItemContent,
  ItemDescription,
  ItemMedia,
  ItemTitle,
  Label,
  cn,
} from '@ui'
import { t } from '../../i18n'
import { ChevronDownIcon, KeyIcon } from '../settings-account-ui'
import {
  NOTES,
  RETENTION_FIELDS,
  STATES,
  TIPS,
  errorMessage,
  formatBytes,
  formatCount,
  shared,
  toast,
  type ApiKeyManagementState,
} from '../settings-model'
import {
  exportAccounts,
  importAccounts,
  openPasswordDialog,
  openUsernameDialog,
  panelLogout,
  refreshCors,
  refreshQuotaApi,
  refreshRetention,
  refreshStorage,
  saveCors,
  saveQuotaApi,
  saveRequestLogEnabled,
  saveRetentionField,
  type SettingsSnapshot,
  type StorageState,
} from '../settings-state'
import { CaptchaSettingsPanel } from '../settings-captcha'
import { IpBlacklistSettingsPanel } from '../settings-ip-blacklist'
import { IpWhitelistSettingsPanel } from '../settings-ip-whitelist'
import { SafeEntrySettingsPanel } from '../settings-safe-entry'
import { CloudSyncPanel } from '../settings-cloud-sync'
import { DatabaseBackupPanel } from '../settings-database-backup'
import { OauthSettingsPanel } from '../settings-oauth'
import { PrivacyPanel } from '../settings-privacy'
import { SanitizePanel } from '../settings-sanitize'
import {
  NumberRow,
  PanelHead,
  RefreshButton,
  StatusBadge,
  SwitchRow,
  numericBadge,
} from './settings-primitives'

/* ─── 安全分类 ─────────────────────────────── */
function ApiKeyManagementCard() {
  const [state, setState] = React.useState<ApiKeyManagementState | null>(null)
  const [status, setStatus] = React.useState<'loading' | 'ready' | 'unavailable'>('loading')
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')

  const load = React.useCallback(async () => {
    const api = shared().workbuddyDesktop
    if (!api?.getApiKeyManagement) {
      setStatus('unavailable')
      return
    }
    setBusy(true)
    setError('')
    try {
      const next = await api.getApiKeyManagement()
      if (!next || typeof next.allowApiKeyManagement !== 'boolean') {
        setStatus('unavailable')
        return
      }
      setState(next)
      setStatus('ready')
    } catch (failure) {
      setStatus('unavailable')
      setError(errorMessage(failure))
    } finally {
      setBusy(false)
    }
  }, [])

  React.useEffect(() => {
    void load()
  }, [load])

  async function save(allow: boolean): Promise<void> {
    const api = shared().workbuddyDesktop
    if (!api?.saveApiKeyManagement || busy) return
    setBusy(true)
    setError('')
    try {
      const next = await api.saveApiKeyManagement(allow)
      if (next && typeof next.allowApiKeyManagement === 'boolean') {
        setState(next)
      }
      toast(allow ? t('已允许 API Key 访问普通管理接口') : t('已关闭 API Key 访问管理接口'))
    } catch (failure) {
      setError(errorMessage(failure))
    } finally {
      setBusy(false)
    }
  }

  const overridden = state?.envOverride !== null && state?.envOverride !== undefined
  const on = state?.allowApiKeyManagement === true

  return (
    <Card render={<section />} className='panel' id='api-key-management-section'>
      <PanelHead
        title={t('管理接口访问控制')}
        badge={status === 'ready'
          ? (on ? <StatusBadge tone='bad'>{t('允许 Key 管理')}</StatusBadge> : <StatusBadge tone='ok'>{t('仅限管理员会话')}</StatusBadge>)
          : status === 'unavailable'
            ? <StatusBadge tone='bad'>{t('不可用')}</StatusBadge>
            : <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>}
        actions={<RefreshButton id='btn-api-key-management-refresh' onClick={() => void load()} />}
      />
      <CardContent className='panel-body flex flex-col gap-3'>
        <div className='settings-switches'>
          <SwitchRow
            id='settings-api-key-management'
            label={t('管理员登录开启后，允许不受限 API Key 访问普通管理接口')}
            checked={on}
            disabled={status !== 'ready' || busy || overridden}
            onCheckedChange={next => void save(next)}
          />
        </div>
        {overridden ? (
          <Alert variant='warning'>
            <AlertDescription>
              {t('当前由环境变量 AGENT2API_ALLOW_API_KEY_MANAGEMENT 覆写为「{state}」，界面开关已锁定。', {
                state: state?.envOverride ? t('允许') : t('禁止'),
              })}
            </AlertDescription>
          </Alert>
        ) : null}
        <div className='hint retention-note'>
          {t('默认关闭：启用管理员登录后仅管理员会话可操作管理面板。即使开启，修改密码/用户名、IP 黑白名单、第三方登录设置及本开关仍强制要求管理员会话。')}
        </div>
        {error ? (
          <Alert variant='destructive' className='whitespace-pre-wrap break-words'>
            {error}
          </Alert>
        ) : null}
      </CardContent>
    </Card>
  )
}

export function SecurityPane({ snap }: { snap: SettingsSnapshot }) {
  return (
    <>
      <IpWhitelistSettingsPanel />
      <SafeEntrySettingsPanel />
      <ApiKeyManagementCard />
      <PrivacyPanel snap={snap} />
      <SanitizePanel snap={snap} />

      <Card render={<section />} className='panel'>
        <PanelHead
          title={t('网关跨域访问（CORS）')}
          tip={TIPS.cors}
          badge={snap.cors.status === 'ready'
            // 极性与指纹脱敏相反：这个开关「关闭」才是不扩大暴露面的常态，
            // 所以开着时给提醒色（bad），关着才是 ok
            ? (snap.cors.on ? <StatusBadge tone='bad'>{t('已开启')}</StatusBadge> : <StatusBadge tone='ok'>{t('已关闭')}</StatusBadge>)
            : snap.cors.status === 'unavailable'
              ? <StatusBadge tone='bad'>{t('不可用')}</StatusBadge>
              : <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>}
          actions={<RefreshButton id='btn-cors-refresh' onClick={() => void refreshCors()} />}
        />
        <CardContent className='panel-body'>
          <div className='settings-switches'>
            <SwitchRow
              id='settings-cors'
              label={t('允许浏览器里的页面跨来源调用网关（/v1/*）')}
              checked={snap.cors.on}
              // 读到后端值之前不许切（同指纹脱敏：切了也不知道后端原本是什么）
              disabled={snap.cors.status !== 'ready' || snap.busy === 'cors'}
              onCheckedChange={next => void saveCors(next)}
            />
          </div>
          <div className='settings-state'>
            {snap.cors.status === 'loading'
              ? STATES.appLoading
              : snap.cors.status === 'unavailable'
                ? STATES.corsUnavailable
                : snap.cors.on ? STATES.corsOn : STATES.corsOff}
          </div>
          <div className='hint retention-note'>{NOTES.cors}</div>
        </CardContent>
      </Card>

      <Card render={<section />} className='panel'>
        <PanelHead
          title={t('额度快照只读接口')}
          tip={TIPS.quotaApi}
          badge={snap.quotaApi.status === 'ready'
            ? (snap.quotaApi.on ? <StatusBadge tone='ok'>{t('已开启')}</StatusBadge> : <StatusBadge tone='idle'>{t('已关闭')}</StatusBadge>)
            : snap.quotaApi.status === 'unavailable'
              ? <StatusBadge tone='bad'>{t('不可用')}</StatusBadge>
              : <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>}
          actions={<RefreshButton id='btn-quota-api-refresh' onClick={() => void refreshQuotaApi()} />}
        />
        <CardContent className='panel-body'>
          <div className='settings-switches'>
            <SwitchRow
              id='settings-quota-api'
              label={t('允许通过网关 API Key 读取本地缓存的提供商额度快照（GET /v1/quota）')}
              checked={snap.quotaApi.on}
              disabled={snap.quotaApi.status !== 'ready' || snap.busy === 'quotaApi'}
              onCheckedChange={next => void saveQuotaApi(next)}
            />
          </div>
          <div className='settings-state'>
            {snap.quotaApi.status === 'loading'
              ? STATES.appLoading
              : snap.quotaApi.status === 'unavailable'
                ? STATES.quotaApiUnavailable
                : snap.quotaApi.on ? STATES.quotaApiOn : STATES.quotaApiOff}
          </div>
          <div className='hint retention-note'>{NOTES.quotaApi}</div>
        </CardContent>
      </Card>
    </>
  )
}

/* ─── 数据分类 ─────────────────────────────── */

/** 数据存储面板的一格计数（键在上、值在下） */
function StorageCount({ label, value }: { label: string; value: string }) {
  return (
    <div className='storage-count'>
      <span className='k'>{label}</span>
      <span className='v'>{value}</span>
    </div>
  )
}

function storageBadge(state: StorageState): React.ReactNode {
  if (state.status === 'loading') return <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>
  if (state.status === 'unavailable') return <StatusBadge tone='bad'>{t('不可用')}</StatusBadge>
  // 「数据库不可用」是读到了概况但库打不开，与「读不到」不是一回事（旧实现同）
  return <StatusBadge tone={state.available ? 'ok' : 'bad'}>
    {state.available ? t('已生效') : t('数据库不可用')}
  </StatusBadge>
}

/**
 * 「账户」分类：管理员账号（改密码与重置说明）、面板登录（网页端退出登录）、
 * 机器人校验（两端各一张开关）、第三方登录（OAuth）。
 *
 * ── 为什么登录开关做成只读 ────────────────────────────────────
 * 「是否要求登录」由「库里有没有管理员」决定（见 `access::panel_auth_enabled`），
 * 不是一个独立开关。做成可拨的话，用户关掉它就是在删除管理员记录 —— 那与
 * 「重置管理员」是同一个动作，只是换了名字，却会让人以为「只是暂时关掉」。
 * 所以这里只显示状态，要关就按下面的重置说明走，语义清楚、后果可见。
 */
export function AccountPane({ snap }: { snap: SettingsSnapshot }) {
  const account = snap.account
  const [resetOpen, setResetOpen] = React.useState(false)
  // 「退出登录」成功后整页跳回登录页，那时组件已不在；只有失败才需要把按钮解禁
  const [loggingOut, setLoggingOut] = React.useState(false)
  const initial = (account.username?.trim().slice(0, 1) || 'A').toUpperCase()

  async function onLogout(): Promise<void> {
    setLoggingOut(true)
    const ok = await panelLogout()
    if (!ok) setLoggingOut(false)
  }

  return (
    <>
      <Card render={<section />} className='panel'>
        <CardHeader>
          <div className='flex flex-wrap items-center gap-2'>
            <CardTitle>{t('管理员账号')}</CardTitle>
            {account.status === 'loading' ? (
              <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>
            ) : account.status === 'unavailable' ? (
              <StatusBadge tone='bad'>{t('不可用')}</StatusBadge>
            ) : account.registered ? (
              <Badge variant='success'>
                <BadgeDot />
                {t('已启用登录')}
              </Badge>
            ) : (
              <StatusBadge tone='idle'>{t('未注册')}</StatusBadge>
            )}
          </div>
        </CardHeader>

        <CardContent className='flex flex-col gap-3'>
          {account.status === 'loading' ? (
            <div className='settings-state' id='account-username'>—</div>
          ) : account.status === 'unavailable' ? (
            <Alert variant='destructive' id='account-username'>
              {t('未能读取账户信息，请稍后重试')}
            </Alert>
          ) : account.registered ? (
            <Item variant='outline' size='sm' className='flex-wrap bg-surface-2/60 px-3.5 py-2.5 sm:flex-nowrap'>
              <ItemMedia>
                <Avatar className='size-8'>
                  <AvatarFallback className='border border-primary-bd bg-primary-soft text-[12.5px] font-semibold text-primary-fg'>
                    {initial}
                  </AvatarFallback>
                </Avatar>
              </ItemMedia>
              <ItemContent>
                <ItemTitle className='text-[13.5px] font-semibold' id='account-username'>
                  {account.username || '—'}
                </ItemTitle>
                <ItemDescription>
                  {t('修改账号或密码后其他设备会话将失效，当前会话保留')}
                </ItemDescription>
              </ItemContent>
              <ItemActions className='flex flex-wrap gap-2'>
                <Button
                  id='btn-account-change-username'
                  variant='outline'
                  size='sm'
                  onClick={() => openUsernameDialog()}
                >
                  {t('修改账号')}
                </Button>
                <Button
                  id='btn-account-change-password'
                  variant='outline'
                  size='sm'
                  onClick={() => openPasswordDialog()}
                >
                  <KeyIcon />
                  {t('修改密码')}
                </Button>
              </ItemActions>
            </Item>
          ) : (
            <Alert id='account-username'>
              {t('尚未注册管理员。开启「网关 → 网络访问 → 允许其他设备访问网关」时会引导注册，也可以从登录页注册。')}
            </Alert>
          )}

          <Collapsible open={resetOpen} onOpenChange={setResetOpen} className='border-t border-hairline pt-2'>
            <CollapsibleTrigger
              render={<button type='button' />}
              className='flex w-full cursor-pointer items-center justify-between gap-3 rounded-md border-0 bg-transparent px-2 py-1 text-left transition-colors hover:bg-surface-2 focus-visible:shadow-focus focus-visible:outline-none'
            >
              <span className='text-[12.5px] font-medium text-subtle'>
                {t('忘记密码？查看重置管理员说明')}
              </span>
              <ChevronDownIcon
                size={14}
                className={cn('shrink-0 text-muted-foreground transition-transform duration-150', resetOpen && 'rotate-180')}
              />
            </CollapsibleTrigger>

            <CollapsibleContent keepMounted className='mt-2 flex flex-col gap-2.5 px-2'>
              <div className='hint'>
                {t('忘记密码时无法在界面里找回：需要停掉程序后，从数据库删除管理员记录（kv 表的 panelAdmin 键），重启后按首次使用重新注册。具体命令与各形态的库文件路径见 docs 目录下的「重置管理员」文档。')}
              </div>
              <Alert variant='destructive' className='danger-zone'>
                <strong>{t('重置会清空管理员账号与密码，面板将回到「未注册」状态。')}</strong>
              </Alert>
            </CollapsibleContent>
          </Collapsible>
        </CardContent>
      </Card>

      {/* 面板登录：仅网页端（桌面壳的面板跟着应用走，没有「登录面板」的概念） */}
      {snap.panelLogin ? (
        <Card render={<section />} className='panel' id='panel-login-section'>
          <CardHeader>
            <CardTitle>{t('面板登录')}</CardTitle>
            <CardAction>
              <Button
                id='btn-panel-logout'
                variant='outline'
                size='sm'
                disabled={loggingOut}
                onClick={() => void onLogout()}
              >
                {t('退出登录')}
              </Button>
            </CardAction>
          </CardHeader>
          <CardContent className='flex flex-col gap-3'>
            <div className='hint'>{NOTES.panelLogin}</div>
          </CardContent>
        </Card>
      ) : null}

      <CaptchaSettingsPanel disabled={snap.busy !== null} />
      <IpBlacklistSettingsPanel disabled={snap.busy !== null} />
      <OauthSettingsPanel />
    </>
  )
}

export function DataPane({ snap }: { snap: SettingsSnapshot }) {
  const io = snap.busy
  const storage = snap.storage
  // 库打不开时各计数都是后端回落出来的 0，与「真的没有数据」在数字上无法区分 ——
  // 整排显示「—」，不误导用户以为数据丢了；路径仍然照显（文件位置是已知的）
  const ready = storage.status === 'ready'
  const counts = ready && storage.available
  const path = ready && storage.file ? storage.file : '—'
  const count = (value: number | null): string => (counts && value !== null ? formatCount(value) : '—')

  return (
    <>
      {/* 云同步（对标 cc-switch 的 WebDAV / S3 同步区块）：独立成文件、自带
          数据流（它只读写 /api/cloud-sync，与设置页其它面板没有状态交集）。
          排在「整库备份 / 恢复」之前 —— 两者都是「整份数据搬来搬去」的语义，
          云同步更常用，放上面。 */}
      <CloudSyncPanel />

      <DatabaseBackupPanel />

      <Card render={<section />} className='panel'>
        <PanelHead
          title={t('账号导入 / 导出')}
          tip={TIPS.io}
          actions={
            <>
              {/* 忙碌守卫与旧实现的 guard() 同形：点下去的那个按钮禁用并换文案，
                  另一个保持可点但会被守卫挡下 */}
              <Button
                id='btn-settings-export'
                variant='outline'
                disabled={io === 'export'}
                onClick={() => void exportAccounts()}
              >
                {io === 'export' ? t('导出中…') : t('导出账号')}
              </Button>
              <Button
                id='btn-settings-import'
                variant='default'
                disabled={io === 'import'}
                onClick={() => void importAccounts()}
              >
                {io === 'import' ? t('导入中…') : t('导入账号')}
              </Button>
            </>
          }
        />
        <CardContent className='panel-body'>
          <Alert variant='destructive' className='danger-zone'>
            <strong>{t('导出文件内含 accessToken / refreshToken / apiKey 等凭证与自定义提供商定义')}</strong>
            {t('，可直接用于登录。请妥善保管，不要外传或上传到公共位置。')}
          </Alert>
          {/* 失败明细（旧实现写 innerHTML 并 display:none 收起空结果，这里条件渲染） */}
          {snap.ioFailure ? (
            <div className='io-result'>
              <span className='text-destructive'>
                {t('失败 {n} 个：{detail}', { n: snap.ioFailure.failed, detail: snap.ioFailure.detail })}
                {snap.ioFailure.more ? t(' 等') : ''}
              </span>
            </div>
          ) : null}
        </CardContent>
      </Card>

      <Card render={<section />} className='panel'>
        <PanelHead
          title={t('数据保留')}
          tip={TIPS.retention}
          badge={numericBadge(snap.retention)}
          actions={<RefreshButton id='btn-retention-refresh' onClick={() => void refreshRetention()} />}
        />
        <CardContent className='panel-body'>
          <div className='settings-switches'>
            <SwitchRow
              id='settings-retention-request-log-enabled'
              label={t('记录请求日志明细（关闭后不写入逐条请求与正文，显著减少磁盘写入；按天报表、限流和 Key 用量仍正常统计）')}
              checked={snap.retention.requestLogEnabled}
              disabled={snap.retention.status !== 'ready' || snap.busy === 'retention'}
              onCheckedChange={next => void saveRequestLogEnabled(next)}
            />
          </div>
          <div className='retention-list'>
            {RETENTION_FIELDS.map(field => (
              <NumberRow
                key={field.key}
                field={field}
                value={snap.retention.values?.[field.key] ?? null}
                disabled={snap.busy === 'retention'}
                onCommit={raw => saveRetentionField(field, raw)}
              />
            ))}
          </div>
          <div className='hint retention-note'>{NOTES.retention}</div>
        </CardContent>
      </Card>

      <Card render={<section />} className='panel'>
        <PanelHead
          title={t('数据存储')}
          tip={TIPS.storage}
          badge={storageBadge(storage)}
          actions={<RefreshButton id='btn-storage-refresh' onClick={() => void refreshStorage()} />}
        />
        <CardContent className='panel-body'>
          <div className='retention-list'>
            <div className='retention-row'>
              <Label htmlFor='storage-db-path'>{t('数据库文件')}</Label>
              <span className='storage-line'>
                {/* 悬停看完整路径（元素上是折行显示的，长路径会被截成好几行） */}
                <span className='storage-path' id='storage-db-path' title={path}>{path}</span>
              </span>
              <div className='hint'>{NOTES.storageFile}</div>
            </div>
            <div className='retention-row'>
              <Label htmlFor='storage-db-size'>{t('占用大小')}</Label>
              <span className='storage-line'>
                <span className='storage-path' id='storage-db-size'>
                  {counts ? formatBytes(storage.bytes) : '—'}
                </span>
              </span>
              <div className='hint'>{NOTES.storageSize}</div>
            </div>
          </div>
          <div className='retention-list storage-counts'>
            <StorageCount label={t('账号')} value={count(storage.accounts)} />
            <StorageCount label={t('事件日志')} value={count(storage.logs)} />
            <StorageCount label={t('请求记录')} value={count(storage.requests)} />
            <StorageCount label={t('报表天数')} value={count(storage.dailyDays)} />
            <StorageCount label={t('上游调试报文')} value={count(storage.upstreamRaw)} />
            <StorageCount label={t('下游正文')} value={count(storage.downstreamRaw)} />
          </div>
          <div className='hint retention-note'>{NOTES.storage}</div>
        </CardContent>
      </Card>
    </>
  )
}

