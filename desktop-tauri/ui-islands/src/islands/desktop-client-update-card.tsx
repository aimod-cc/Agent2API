import * as React from 'react'
import { Badge, Button, Card, CardContent, CardHeader, Empty, HtmlContent, Progress, Switch } from '@ui'
import { t } from '../i18n'
import { updatePageUrl } from '../../../ui-shared/updates'
import { setAboutTab } from './about-tab-state'
import { clientVersion, target } from './desktop-connection'
import {
  errorMessage,
  handleExternalClick,
  markdownHtml,
  missingAssetReasonFor,
  openExternal,
  shared,
  toast,
  type DownloadTask,
  type UpdateChannels,
  type UpdateInfo,
} from './update-shared'
import {
  confirmInstallIfActive,
  formatInstallProgress,
  openDownloadFolder,
  readInstallPreflight,
  subscribeInstallProgress,
} from './update-install-flow'

type BadgeTone = '' | 'ok' | 'warn' | 'bad'
type Phase = 'idle' | 'downloading' | 'failed' | 'ready'

const BADGE_VARIANT: Record<BadgeTone, 'outline' | 'success' | 'warning' | 'destructive'> = {
  '': 'outline',
  ok: 'success',
  warn: 'warning',
  bad: 'destructive',
}

type Snapshot = {
  info: UpdateInfo | null
  currentVersion: string
  checkedAt: number
  checkError: string
  channels: UpdateChannels
  savingChannel: boolean
  badgeText: string
  badgeTone: BadgeTone
  stateText: string
  stateError: boolean
  percent: number
  phase: Phase
  readyPath: string
  checking: boolean
  actionBusy: boolean
  installFailed: boolean
}

const INITIAL: Snapshot = {
  info: null,
  currentVersion: clientVersion(),
  checkedAt: 0,
  checkError: '',
  channels: { stable: true, beta: false },
  savingChannel: false,
  badgeText: t('未检查'),
  badgeTone: '',
  stateText: t('点击「检查更新」查询桌面客户端最新版本。'),
  stateError: false,
  percent: 0,
  phase: 'idle',
  readyPath: '',
  checking: false,
  actionBusy: false,
  installFailed: false,
}

let snap: Snapshot = INITIAL
const listeners = new Set<() => void>()
let busy = false
let autoInstalledPath: string | null = null
let pollTimer: number | null = null
let startupChecked = false

function publish(patch: Partial<Snapshot>): void {
  snap = { ...snap, ...patch }
  for (const listener of listeners) listener()
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

function getSnapshot(): Snapshot {
  return snap
}

function stopPolling(): void {
  if (pollTimer !== null) {
    window.clearInterval(pollTimer)
    pollTimer = null
  }
}

function pad2(value: number): string {
  return String(value).padStart(2, '0')
}

function formatDateTime(value: unknown): string {
  const date = new Date(String(value ?? ''))
  if (!value || Number.isNaN(date.getTime())) return ''
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}`
    + ` ${pad2(date.getHours())}:${pad2(date.getMinutes())}`
}

function formatClock(value: number): string {
  const date = new Date(value)
  if (!value || Number.isNaN(date.getTime())) return ''
  const today = new Date()
  const sameDay = date.getFullYear() === today.getFullYear()
    && date.getMonth() === today.getMonth()
    && date.getDate() === today.getDate()
  const clock = `${pad2(date.getHours())}:${pad2(date.getMinutes())}:${pad2(date.getSeconds())}`
  return sameDay ? clock : `${pad2(date.getMonth() + 1)}-${pad2(date.getDate())} ${clock}`
}

type InstallerKind = 'dmg' | 'deb' | 'appimage' | 'nsis'

function installerKindOf(info: UpdateInfo | null): InstallerKind {
  const raw = info?.installerKind
  if (raw === 'dmg' || raw === 'deb' || raw === 'appimage' || raw === 'nsis') return raw
  const ua = navigator.userAgent || ''
  if (/Mac|iPhone|iPad/.test(ua)) return 'dmg'
  if (/Linux/.test(ua)) return 'deb'
  return 'nsis'
}

function installButtonText(info: UpdateInfo | null): string {
  const kind = installerKindOf(info)
  return kind === 'dmg' || kind === 'deb' ? t('打开安装包') : t('安装并重启')
}

function downloadHint(info: UpdateInfo | null): string {
  switch (installerKindOf(info)) {
    case 'dmg':
      return t('正在下载安装包…（下载完成后会挂载磁盘映像，把应用拖进「应用程序」即可完成安装）')
    case 'deb':
      return t('正在下载安装包…（下载完成后会交给系统安装器，按提示输入密码即可完成安装）')
    case 'appimage':
      return t('正在下载安装包…（下载完成后会启动新的 AppImage；把它替换掉旧文件即完成升级）')
    default:
      return t('正在下载安装包…（下载完成后启动安装程序需要管理员权限，会弹出 UAC 确认框）')
  }
}

function readyHint(info: UpdateInfo | null, name: string): string {
  switch (installerKindOf(info)) {
    case 'dmg':
      return t('安装包已就绪：{name}。点击「打开安装包」后会挂载磁盘映像，把应用拖进「应用程序」即可完成安装。', { name })
    case 'deb':
      return t('安装包已就绪：{name}。点击「打开安装包」后会交给系统安装器，按提示输入密码即可完成安装（本程序无需退出）。', { name })
    case 'appimage':
      return t('安装包已就绪：{name}。点击「安装并重启」后会启动新的 AppImage；把它移动到你的应用目录并替换旧文件即完成升级（本程序会先退出以释放文件占用）。', { name })
    default:
      return t('安装包已就绪：{name}。点击「安装并重启」后需要管理员权限，会弹出 UAC 确认框。', { name })
  }
}

function renderCheckState(): void {
  if (snap.checking || snap.phase === 'downloading' || snap.phase === 'ready') return
  const { info, checkedAt, checkError } = snap
  if (!info || info.checked === false) {
    if (checkError) {
      publish({
        badgeText: t('检查失败'),
        badgeTone: 'bad',
        stateText: t('检查更新失败：{error}', { error: checkError }),
        stateError: true,
      })
      return
    }
    if (info?.channelChanged) {
      publish({
        badgeText: t('未检查'),
        badgeTone: '',
        stateText: t('更新通道已改变，请重新检查更新。'),
        stateError: false,
      })
      return
    }
    publish({
      badgeText: t('未检查'),
      badgeTone: '',
      stateText: t('点击「检查更新」查询桌面客户端最新版本。'),
      stateError: false,
    })
    return
  }

  const at = checkedAt ? t('（检查于 {time}）', { time: formatClock(checkedAt) }) : ''
  if (checkError) {
    publish({
      badgeText: t('检查失败'),
      badgeTone: 'bad',
      stateText: t('检查更新失败：{error}（以下版本来自上次成功检查，检查于 {time}）', {
        error: checkError,
        time: formatClock(checkedAt) || t('未知'),
      }),
      stateError: true,
    })
    return
  }
  if (info.hasUpdate === true) {
    if (!info.asset?.url) {
      publish({
        badgeText: t('有新版本'),
        badgeTone: 'warn',
        stateText: t('发现新版本 {latest}（当前 {current}），但这一版没有提供本机安装包（{reason}）；可到官网手动下载。{at}', {
          latest: String(info.latestVersion || ''),
          current: String(info.currentVersion || snap.currentVersion || ''),
          reason: missingAssetReasonFor(info),
          at,
        }),
        stateError: false,
      })
      return
    }
    publish({
      badgeText: t('有新版本'),
      badgeTone: 'warn',
      stateText: t('发现新版本 {latest}（当前 {current}）。{at}', {
        latest: String(info.latestVersion || ''),
        current: String(info.currentVersion || snap.currentVersion || ''),
        at,
      }),
      stateError: false,
    })
    return
  }
  if (info.hasUpdate === false) {
    publish({
      badgeText: t('已是最新'),
      badgeTone: 'ok',
      stateText: t('当前已是最新版本（{current}）。{at}', {
        current: String(info.currentVersion || snap.currentVersion || ''),
        at,
      }),
      stateError: false,
    })
    return
  }
  publish({
    badgeText: t('无法比较'),
    badgeTone: 'warn',
    stateText: t('仓库暂无发布版本。{at}', { at }),
    stateError: false,
  })
}

async function install(path: string, force = false, skipConfirm = false): Promise<void> {
  const api = shared().workbuddyDesktop
  if (!api?.runClientInstaller) return
  const kind = installerKindOf(snap.info)
  const closesBackend = kind === 'nsis' || kind === 'appimage'
  if (!force && !skipConfirm && closesBackend) {
    const preflight = await readInstallPreflight()
    const ok = await confirmInstallIfActive(preflight, true)
    if (!ok) return
  }
  publish({ installFailed: false })
  const stopWatch = closesBackend
    ? subscribeInstallProgress((ev) => {
      const view = formatInstallProgress(ev)
      publish({
        badgeText: view.badge,
        badgeTone: view.isError ? 'bad' : 'warn',
        stateText: view.text,
        stateError: view.isError,
      })
    })
    : () => {}
  try {
    if (closesBackend) {
      publish({
        badgeText: force ? t('保存中') : t('停止中'),
        badgeTone: 'warn',
        stateText: force
          ? t('正在保存数据库并准备退出旧程序…')
          : t('正在安全停止本地网关与插件…'),
        stateError: false,
      })
    }
    const result = await api.runClientInstaller(path, true, force)
    const willRestart = result?.restart !== false
    const noRestartHint = installerKindOf(snap.info) === 'deb'
      ? t('已打开系统安装器，请在它弹出的窗口里完成安装。安装完成后重新打开本程序即可。')
      : t('安装包已挂载，请在弹出的窗口里把应用拖进「应用程序」完成安装。安装完成后重新打开本程序即可。')
    publish({
      stateText: willRestart
        ? t('安装程序已启动，本程序将退出以便完成覆盖安装。安装程序需要管理员权限，会弹出 UAC 确认框，请选择「是」。')
        : noRestartHint,
      stateError: false,
    })
  } catch (error) {
    publish({
      installFailed: true,
      badgeText: t('启动失败'),
      badgeTone: 'bad',
      stateText: t('启动安装程序失败：{error}', { error: errorMessage(error) }),
      stateError: true,
    })
  } finally {
    stopWatch()
  }
}

async function forceInstallReady(): Promise<void> {
  if (busy) return
  const path = getSnapshot().readyPath
  if (!path) return
  busy = true
  publish({ actionBusy: true })
  try {
    await install(path, true, true)
  } finally {
    busy = false
    publish({ actionBusy: false })
  }
}

function renderTask(task: DownloadTask | null | undefined): boolean {
  if (!task) return false
  if (task.active) {
    const percent = Math.max(0, Math.min(100, Number(task.percent) || 0))
    const mb = (Number(task.received) || 0) / 1024 / 1024
    const totalMb = (Number(task.total) || 0) / 1024 / 1024
    publish({
      phase: 'downloading',
      percent,
      installFailed: false,
      badgeText: t('下载中'),
      badgeTone: 'warn',
      stateText: task.preparing
        ? t('正在校验更新信息…')
        : t('正在下载 {name}：{percent}%（{received} / {total} MB）', {
          name: task.filename || t('安装包'),
          percent,
          received: mb.toFixed(1),
          total: totalMb.toFixed(1),
        }),
      stateError: false,
    })
    return true
  }
  stopPolling()
  publish({ percent: 0 })
  if (task.error) {
    publish({
      phase: 'failed',
      badgeText: t('下载失败'),
      badgeTone: 'bad',
      stateText: t('下载失败：{error}', { error: errorMessage(task.error) }),
      stateError: true,
    })
    return true
  }
  if (task.canceled) {
    publish({
      phase: 'idle',
      badgeText: t('已取消'),
      badgeTone: 'warn',
      stateText: t('下载已取消，可重新点击「下载并安装」。'),
      stateError: false,
    })
    return true
  }
  if (task.done && task.path) {
    const path = task.path
    const name = task.filename || path
    if (path === autoInstalledPath && snap.installFailed) {
      publish({ phase: 'ready', readyPath: path })
      return true
    }
    publish({
      phase: 'ready',
      readyPath: path,
      installFailed: false,
      badgeText: t('可安装'),
      badgeTone: 'ok',
      stateError: false,
    })
    if (path !== autoInstalledPath) {
      autoInstalledPath = path
      const kind = installerKindOf(snap.info)
      const closesBackend = kind === 'nsis' || kind === 'appimage'
      void (async () => {
        if (busy) return
        busy = true
        publish({ actionBusy: true })
        try {
          if (closesBackend) {
            const preflight = await readInstallPreflight()
            if (preflight && preflight.totalActive > 0 && !preflight.closing) {
              publish({
                stateText: t('安装包已就绪，检测到当前有 {count} 个进行中的任务，请等待完成后再点击「安装并重启」。', {
                  count: preflight.totalActive,
                }),
              })
              return
            }
          }
          publish({
            stateText: kind === 'dmg'
              ? t('安装包已下载完成，正在挂载磁盘映像…')
              : kind === 'deb'
                ? t('安装包已下载完成，正在打开系统安装器…')
                : kind === 'appimage'
                  ? t('安装包已下载完成，正在启动新的 AppImage…')
                  : t('安装包已下载完成，正在启动安装程序（需要管理员权限，会弹出 UAC 确认框）…'),
          })
          await install(path, false, true)
        } finally {
          busy = false
          publish({ actionBusy: false })
        }
      })()
    } else {
      publish({ stateText: readyHint(snap.info, name) })
    }
    return true
  }
  return false
}

async function pollProgress(): Promise<void> {
  try {
    const task = await shared().workbuddyDesktop?.clientUpdateProgress?.()
    if (!task) {
      stopPolling()
      return
    }
    renderTask(task)
  } catch (error) {
    stopPolling()
    publish({
      stateText: t('读取下载进度失败：{error}', { error: errorMessage(error) }),
      stateError: true,
    })
  }
}

function startPolling(): void {
  stopPolling()
  pollTimer = window.setInterval(() => { void pollProgress() }, 1000)
}

function applySnapshot(info: UpdateInfo | null | undefined): void {
  if (!info) return
  publish({
    info,
    currentVersion: String(info.currentVersion || snap.currentVersion || clientVersion()),
    checkedAt: Number(info.checkedAt) || snap.checkedAt,
    channels: info.channels || snap.channels,
    checkError: info.checked ? '' : String(info.lastError || ''),
  })
  shared().wbApp?.updateClientUpdateBadge?.(info)
  renderCheckState()
}

async function load(): Promise<void> {
  if (!target()) return
  const api = shared().workbuddyDesktop
  if (!api?.getClientUpdateStatus) return
  try {
    const info = await api.getClientUpdateStatus()
    applySnapshot(info)
  } catch {
    /* 保留已有状态 */
  }
  try {
    const task = await api.clientUpdateProgress?.()
    if (task?.active) {
      renderTask(task)
      startPolling()
    } else if (task?.done && task.path) {
      renderTask(task)
    }
  } catch {
    /* 忽略 */
  }
}

async function check(): Promise<UpdateInfo | null> {
  if (!target() || busy) return null
  const api = shared().workbuddyDesktop
  if (!api?.checkClientUpdate) return null
  busy = true
  publish({
    checking: true,
    badgeText: t('检查中'),
    badgeTone: 'warn',
    stateText: t('正在查询桌面客户端最新版本…'),
    stateError: false,
  })
  let result: UpdateInfo | null = null
  try {
    result = (await api.checkClientUpdate()) ?? null
    if (result) {
      publish({
        info: result,
        currentVersion: String(result.currentVersion || snap.currentVersion || clientVersion()),
        checkedAt: Number(result.checkedAt) || Date.now(),
        channels: result.channels || snap.channels,
        checkError: '',
      })
      shared().wbApp?.updateClientUpdateBadge?.(result)
    }
  } catch (error) {
    publish({ checkError: errorMessage(error) })
  } finally {
    busy = false
    publish({ checking: false })
    renderCheckState()
  }
  return result
}

async function syncOnStartup(): Promise<void> {
  if (!target() || startupChecked) return
  startupChecked = true
  await load()
  if (!snap.info?.checked) {
    await check()
  }
}

async function toggleBeta(enabled: boolean): Promise<void> {
  const api = shared().workbuddyDesktop
  if (!api?.setClientUpdateChannels || snap.savingChannel) return
  publish({ savingChannel: true })
  try {
    const next = await api.setClientUpdateChannels({ stable: true, beta: enabled })
    if (next) publish({ channels: next })
    publish({ savingChannel: false })
    await check()
  } catch (error) {
    publish({ savingChannel: false })
    toast(t('切换更新通道失败：{error}', { error: errorMessage(error) }), 'err')
  }
}

async function downloadOrCancel(): Promise<void> {
  if (busy) return
  const api = shared().workbuddyDesktop
  if (!api) return
  const current = getSnapshot()

  if (current.phase !== 'downloading' && current.readyPath) {
    busy = true
    publish({ actionBusy: true })
    try {
      await install(current.readyPath)
    } finally {
      busy = false
      publish({ actionBusy: false })
    }
    return
  }

  if (current.phase === 'downloading') {
    try {
      await api.cancelClientUpdate?.()
      publish({ stateText: t('正在取消下载…'), stateError: false })
    } catch (error) {
      toast(t('取消失败：{error}', { error: errorMessage(error) }), 'err')
    }
    return
  }

  const asset = current.info?.asset
  if (!asset?.url) {
    const pageUrl = updatePageUrl(current.info?.pageUrl)
    if (pageUrl) await openExternal(pageUrl)
    return
  }

  busy = true
  publish({ actionBusy: true })
  try {
    await api.downloadClientUpdate?.({ url: asset.url, name: asset.name })
    autoInstalledPath = null
    publish({
      phase: 'downloading',
      readyPath: '',
      percent: 0,
      badgeText: t('下载中'),
      badgeTone: 'warn',
      stateText: downloadHint(current.info),
      stateError: false,
    })
    startPolling()
  } catch (error) {
    publish({
      badgeText: t('下载失败'),
      badgeTone: 'bad',
      stateText: t('下载失败：{error}', { error: errorMessage(error) }),
      stateError: true,
    })
  } finally {
    busy = false
    publish({ actionBusy: false })
  }
}

async function focusAndDownload(): Promise<void> {
  setAboutTab('client')
  window.setTimeout(() => {
    document.getElementById('desktop-client-update-card')?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  }, 60)
  await load()
  let current = getSnapshot()
  if (current.phase === 'downloading') return
  if (current.readyPath) {
    await downloadOrCancel()
    return
  }
  if (!current.info?.checked || current.info.hasUpdate !== true) {
    await check()
    current = getSnapshot()
  }
  if (current.info?.hasUpdate === true && current.info.asset?.url) {
    await downloadOrCancel()
  }
}

function actionButton(state: Snapshot): { label: string; disabled: boolean } | null {
  if (state.phase === 'downloading') return { label: t('取消下载'), disabled: state.actionBusy }
  if (state.phase === 'ready') return { label: installButtonText(state.info), disabled: state.actionBusy }
  if (state.phase === 'failed') return { label: t('重试下载'), disabled: state.actionBusy }
  if (state.info?.hasUpdate === true) {
    return {
      label: state.info.asset?.url ? t('下载并安装') : t('前往官网下载'),
      disabled: state.actionBusy,
    }
  }
  return null
}

export function useClientUpdateSnapshot(): Snapshot {
  return React.useSyncExternalStore(subscribe, getSnapshot)
}

export function DesktopClientUpdateCard() {
  const remote = target()
  const state = useClientUpdateSnapshot()

  React.useEffect(() => {
    if (!remote) return
    void load()
  }, [remote])

  if (!remote) return null

  const button = actionButton(state)
  const latestLabel = state.info?.latestVersion
    ? (state.info.prerelease
      ? t('{version}（预发布）', { version: state.info.latestVersion })
      : state.info.latestVersion)
    : '—'
  const notes = String(state.info?.notes || '').trim()
  const html = notes ? markdownHtml(notes) : ''
  const pageUrl = updatePageUrl(state.info?.pageUrl)
  const published = formatDateTime(state.info?.publishedAt)
  const tag = String(state.info?.latestVersion || '').trim()
  const logMeta = tag
    ? `${tag}${state.checkedAt ? t(' · 检查于 {time}', { time: formatClock(state.checkedAt) }) : ''}`
    : ''

  return (
    <Card render={<section />} id='desktop-client-update-card' className='panel' onClick={handleExternalClick}>
      <CardHeader className='panel-head'>
        <h2>{t('桌面客户端')}</h2>
        <Badge variant={BADGE_VARIANT[state.badgeTone]}>{state.badgeText}</Badge>
        <div className='head-actions'>
          <label className='inline-flex cursor-pointer items-center gap-1.5 text-xs text-muted-foreground select-none'>
            <Switch
              checked={state.channels.beta}
              disabled={state.savingChannel || state.checking}
              onCheckedChange={(checked) => void toggleBeta(checked)}
              aria-label={t('包含 beta 版')}
            />
            <span>{t('包含 beta 版')}</span>
          </label>
          <Button variant='outline' disabled={state.checking} onClick={() => void check()}>
            {state.checking ? t('检查中…') : t('检查更新')}
          </Button>
          {button ? (
            <Button variant='default' disabled={button.disabled} onClick={() => void downloadOrCancel()}>
              {button.label}
            </Button>
          ) : null}
        </div>
      </CardHeader>
      <CardContent className='panel-body'>
        <div className='update-version'>
          <span className='version-pill'>
            <span className='k'>{t('当前客户端')}</span>
            <span className='v'>{state.currentVersion || '—'}</span>
          </span>
          <span className='version-arrow'>→</span>
          <span className='version-pill new'>
            <span className='k'>{t('最新版本')}</span>
            <span className='v'>{latestLabel}</span>
          </span>
        </div>

        <div className='detail' style={state.stateError ? { color: 'var(--danger)' } : undefined}>
          {state.stateText}
        </div>

        {state.installFailed && state.readyPath ? (
          <div className='mt-2 flex flex-wrap items-center gap-2'>
            <Button
              type='button'
              size='sm'
              variant='destructive'
              disabled={state.actionBusy}
              onClick={() => void forceInstallReady()}
            >
              {t('强制退出并安装')}
            </Button>
            <Button
              type='button'
              size='sm'
              variant='outline'
              disabled={state.actionBusy}
              onClick={() => void openDownloadFolder(state.readyPath)}
            >
              {t('打开安装包目录')}
            </Button>
          </div>
        ) : null}

        {state.phase === 'downloading' && state.percent > 0 && state.percent < 100
          ? <Progress value={state.percent} />
          : null}

        <div className='update-log'>
          <div className='update-log-head'>
            <span className='update-log-title'>{t('更新日志')}</span>
            <span className='update-log-meta'>{logMeta}</span>
          </div>
          <div className='update-log-body'>
            {notes ? (
              <div className='rel-note'>
                <div className='rel-note-head'>
                  <span className='rel-tag'>{String(state.info?.latestVersion || t('最新版本'))}</span>
                  {state.info?.prerelease === true ? <Badge shape='tag' variant='warning'>{t('预发布')}</Badge> : null}
                  {pageUrl ? (
                    <a
                      className='rel-head-link'
                      href={pageUrl}
                      data-external={pageUrl}
                      target='_blank'
                      rel='noopener'
                      title={t('在浏览器中打开官网发布页')}
                    >
                      {t('在官网查看完整说明')}
                    </a>
                  ) : null}
                  {published ? <span className='rel-date'>{published}</span> : null}
                </div>
                <div className='rel-note-body'>
                  {html ? <HtmlContent className='md-body' html={html} /> : (
                    <div className='md-body'>
                      <Empty className='md-body-empty'>{t('这个版本没有填写发布说明。')}</Empty>
                    </div>
                  )}
                </div>
              </div>
            ) : (
              <div className='update-log-hint'>
                {state.info?.checked
                  ? t('这个版本没有填写发布说明。')
                  : t('点击「检查更新」后，这里会显示最新版本的更新说明。')}
              </div>
            )}
          </div>
        </div>
      </CardContent>
    </Card>
  )
}

declare global {
  interface Window {
    wbClientUpdatePanel?: {
      load(): Promise<void>
      check(): Promise<UpdateInfo | null>
      syncOnStartup(): Promise<void>
      focusAndDownload(): Promise<void>
    }
  }
}

window.wbClientUpdatePanel = { load, check, syncOnStartup, focusAndDownload }
