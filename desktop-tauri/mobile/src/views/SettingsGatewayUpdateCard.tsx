import { useCallback, useEffect, useRef, useState } from 'react'
import {
  cancelGatewayDownload,
  checkGatewayUpdate,
  describeGatewayBackendError,
  describeServiceTaskPhase,
  gatewayDeploymentLabel,
  gatewayDownloadAsset,
  gatewayManualReason,
  gatewayMissingAssetReason,
  gatewayServiceTask,
  getCachedGatewayUpdate,
  getGatewayDownloadProgress,
  installGatewaySelfUpdate,
  isGatewayManualUpdate,
  isGatewaySelfUpdate,
  isGatewayServiceUpdate,
  isMatchedCompletedServiceTask,
  isObsoleteFailedServiceTask,
  isRecentCompletedServiceTask,
  isServiceTaskActive,
  normalizeVersionTag,
  restartGatewayService,
  startGatewayDownload,
  startGatewaySystemdUpdate,
  startGatewayWindowsServiceUpdate,
  summarizeNetworkError,
  updatePageUrl,
  type GatewayDownloadTask,
  type GatewayUpdateInfo,
} from '../core/gateway-updater'
import { t } from '../core/i18n'
import { openExternalUrl, serverIdentity } from '../core/servers'
import { store, useStore } from '../core/store'
import { CommonCard, TonalChip } from '../ui/components'
import { GlyphIcon } from '../ui/icons'

const RESTART_COUNTDOWN_SECONDS = 8
const DOCKER_HEALTH_RETRIES = 60
const SERVICE_DISCONNECT_TIMEOUT_MS = 240_000
const POLL_MS = 1000

const sleep = (ms: number) => new Promise<void>(resolve => { setTimeout(resolve, ms) })

function ProgressBar({ percent }: { percent: number }) {
  return (
    <div style={{ height: 6, borderRadius: 999, background: 'var(--fc-inset)', overflow: 'hidden' }}>
      <div
        style={{
          height: '100%',
          width: `${Math.max(5, Math.min(100, percent))}%`,
          background: 'var(--fc-primary)',
          transition: 'width 180ms ease',
        }}
      />
    </div>
  )
}

export function SettingsGatewayUpdateCard({
  active,
  gatewayVer,
  onGatewayVersionChange,
}: {
  active: boolean
  gatewayVer: string
  onGatewayVersionChange: (version: string) => void
}) {
  const { server, session, gatewayUpdate, refreshSeq } = useStore()
  const mountedRef = useRef(true)
  const serverKeyRef = useRef(serverIdentity())

  const [gwInfo, setGwInfo] = useState<GatewayUpdateInfo | null>(gatewayUpdate)
  const [gwPhase, setGwPhase] = useState<
    'idle' | 'checking' | 'downloading' | 'ready' | 'installing' | 'restarting' | 'service'
  >('idle')
  const [gwPercent, setGwPercent] = useState(0)
  const [gwStatusText, setGwStatusText] = useState('')
  const [gwBadge, setGwBadge] = useState<{ text: string; tone: 'neutral' | 'primary' | 'success' | 'warning' | 'danger' } | null>(null)
  const [gwErr, setGwErr] = useState('')
  const [gwConfirmOpen, setGwConfirmOpen] = useState<'service' | 'docker' | null>(null)
  const [gwNotesOpen, setGwNotesOpen] = useState(false)
  const [gwRestartSeconds, setGwRestartSeconds] = useState(0)

  const dismissedTaskIdRef = useRef('')
  const pollGenRef = useRef(0)
  const pollingActiveRef = useRef(false)
  const syncedRef = useRef<{ seq: number; at: number; serverKey: string }>({ seq: -1, at: 0, serverKey: '' })

  const stopPolling = useCallback(() => {
    pollGenRef.current += 1
    pollingActiveRef.current = false
  }, [])

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      stopPolling()
    }
  }, [stopPolling])

  useEffect(() => {
    const nextKey = serverIdentity()
    if (serverKeyRef.current !== nextKey) {
      serverKeyRef.current = nextKey
      stopPolling()
      setGwInfo(null)
      setGwPhase('idle')
      setGwPercent(0)
      setGwStatusText('')
      setGwBadge(null)
      setGwErr('')
      setGwConfirmOpen(null)
      setGwNotesOpen(false)
      dismissedTaskIdRef.current = ''
    }
  }, [server?.base, server?.id, server?.entryPath, stopPolling])

  useEffect(() => {
    if (!gatewayUpdate) return
    setGwInfo(prev => {
      if (!prev) return gatewayUpdate
      if (gwPhase === 'checking' || gwPhase === 'service' || gwPhase === 'restarting') return prev
      return gatewayUpdate
    })
    if (gatewayUpdate.currentVersion) {
      onGatewayVersionChange(gatewayUpdate.currentVersion)
    }
  }, [gatewayUpdate, gwPhase, onGatewayVersionChange])

  const applyServiceSnapshot = useCallback((info: GatewayUpdateInfo) => {
    const task = gatewayServiceTask(info)
    if (!task) return false
    const desc = describeServiceTaskPhase(info, task, t)
    setGwInfo(info)
    store.setGatewayUpdate(info)
    if (info.currentVersion) onGatewayVersionChange(info.currentVersion)
    setGwBadge({
      text: desc.badge,
      tone: desc.failed ? 'danger' : desc.active ? 'warning' : 'success',
    })
    setGwStatusText(desc.text)
    if (desc.active) {
      setGwPhase('service')
      setGwErr('')
    } else if (desc.failed) {
      setGwPhase('idle')
      setGwErr(desc.text)
    } else {
      setGwPhase('idle')
      setGwErr('')
    }
    return desc.active
  }, [onGatewayVersionChange])

  const watchServiceTask = useCallback((initialInfo: GatewayUpdateInfo) => {
    if (pollingActiveRef.current) return
    const gen = ++pollGenRef.current
    const id = serverIdentity()
    const expectedVersion = gatewayServiceTask(initialInfo)?.version || ''
    pollingActiveRef.current = true
    applyServiceSnapshot(initialInfo)

    void (async () => {
      let disconnectedAt = 0
      try {
        while (mountedRef.current && pollGenRef.current === gen && serverIdentity() === id) {
          await sleep(POLL_MS)
          if (!mountedRef.current || pollGenRef.current !== gen || serverIdentity() !== id) return
          try {
            const next = await getCachedGatewayUpdate(undefined, { suppressNetworkError: true })
            if (!mountedRef.current || pollGenRef.current !== gen || serverIdentity() !== id) return
            const task = gatewayServiceTask(next)
            if (!task || isObsoleteFailedServiceTask(next, task)) {
              const current = normalizeVersionTag(next.currentVersion)
              const target = normalizeVersionTag(expectedVersion)
              if (current && target && current === target) {
                setGwInfo(next)
                store.setGatewayUpdate(next)
                if (next.currentVersion) onGatewayVersionChange(next.currentVersion)
                setGwPhase('idle')
                setGwPercent(0)
                setGwBadge({ text: t('更新完成'), tone: 'success' })
                setGwStatusText(t('已更新至 {version}，服务已恢复。', { version: expectedVersion }))
                setGwErr('')
                store.toast(t('网关已更新至 {version}，服务已恢复', { version: expectedVersion }), 'success')
                void store.refresh(true)
                return
              }
              throw new Error('status unavailable')
            }
            const stillActive = applyServiceSnapshot(next)
            if (task.phase === 'downloading') {
              const dl = await getGatewayDownloadProgress({ suppressNetworkError: true }).catch(() => null)
              if (dl && typeof dl.percent === 'number') setGwPercent(Math.max(0, Math.min(100, dl.percent)))
            } else if (task.phase === 'verifying') {
              setGwPercent(60)
            } else if (task.phase === 'installing') {
              setGwPercent(80)
            } else if (task.phase === 'restarting') {
              setGwPercent(92)
            }
            disconnectedAt = 0
            if (!stillActive) {
              setGwPercent(0)
              if (task.phase === 'completed' && normalizeVersionTag(next.currentVersion) === normalizeVersionTag(task.version)) {
                store.toast(t('网关已更新至 {version}，服务已恢复', { version: task.version }), 'success')
                void store.refresh(true)
              }
              return
            }
          } catch {
            if (!disconnectedAt) disconnectedAt = Date.now()
            setGwBadge({ text: t('重启中'), tone: 'warning' })
            setGwStatusText(t('服务正在重启，等待自动重连…'))
            if (Date.now() - disconnectedAt > SERVICE_DISCONNECT_TIMEOUT_MS) {
              setGwPhase('idle')
              setGwPercent(0)
              setGwBadge({ text: t('等待恢复'), tone: 'danger' })
              setGwErr(t('暂未确认服务恢复，请检查服务器状态后刷新页面；不会自动重复安装。'))
              return
            }
          }
        }
      } finally {
        if (pollGenRef.current === gen) pollingActiveRef.current = false
      }
    })()
  }, [applyServiceSnapshot, onGatewayVersionChange])

  const watchDockerDownload = useCallback((initialTask?: GatewayDownloadTask | null) => {
    if (pollingActiveRef.current) return
    const gen = ++pollGenRef.current
    const id = serverIdentity()
    pollingActiveRef.current = true
    setGwPhase('downloading')
    setGwErr('')
    setGwBadge({ text: t('下载中'), tone: 'warning' })
    setGwPercent(Math.max(0, Math.min(100, Number(initialTask?.percent) || 0)))
    setGwStatusText(t('正在下载服务端更新包…'))

    void (async () => {
      try {
        while (mountedRef.current && pollGenRef.current === gen && serverIdentity() === id) {
          await sleep(POLL_MS)
          if (!mountedRef.current || pollGenRef.current !== gen || serverIdentity() !== id) return
          const task = await getGatewayDownloadProgress({ suppressNetworkError: true }).catch(() => null)
          if (!task) {
            setGwPhase('idle')
            setGwPercent(0)
            return
          }
          if (task.active) {
            const pct = Math.max(0, Math.min(100, Number(task.percent) || 0))
            setGwPercent(pct)
            setGwStatusText(
              task.preparing
                ? t('正在准备下载服务端更新包…')
                : t('正在下载服务端更新包 ({percent}%)…', { percent: pct }),
            )
            continue
          }
          setGwPercent(0)
          if (task.error) {
            setGwPhase('idle')
            setGwBadge({ text: t('下载失败'), tone: 'danger' })
            setGwErr(t('下载失败：{error}', { error: task.error }))
            return
          }
          if (task.canceled) {
            setGwPhase('idle')
            setGwBadge({ text: t('已取消'), tone: 'warning' })
            setGwStatusText(t('下载已取消，可重新点击「下载并更新」。'))
            return
          }
          if (task.done && task.path) {
            setGwPhase('ready')
            setGwBadge({ text: t('可安装'), tone: 'success' })
            setGwStatusText(t('更新包已就绪，点击「安装并重启」完成升级。'))
            return
          }
          setGwPhase('idle')
          return
        }
      } finally {
        if (pollGenRef.current === gen) pollingActiveRef.current = false
      }
    })()
  }, [])

  const waitForDockerRestart = useCallback((targetVersion: string) => {
    stopPolling()
    const gen = ++pollGenRef.current
    const id = serverIdentity()
    pollingActiveRef.current = true
    setGwPhase('restarting')
    setGwPercent(92)
    setGwErr('')
    setGwBadge({ text: t('重启中'), tone: 'warning' })
    setGwRestartSeconds(RESTART_COUNTDOWN_SECONDS)

    void (async () => {
      try {
        for (let s = RESTART_COUNTDOWN_SECONDS; s > 0; s -= 1) {
          if (!mountedRef.current || pollGenRef.current !== gen || serverIdentity() !== id) return
          setGwRestartSeconds(s)
          setGwStatusText(t('服务正在重启，等待自动重连…（{seconds}s）', { seconds: s }))
          await sleep(1000)
        }
        setGwRestartSeconds(0)
        for (let attempt = 0; attempt < DOCKER_HEALTH_RETRIES; attempt += 1) {
          if (!mountedRef.current || pollGenRef.current !== gen || serverIdentity() !== id) return
          setGwStatusText(t('正在确认网关恢复并刷新版本号…'))
          try {
            const probeInfo = await getCachedGatewayUpdate(undefined, { suppressNetworkError: true })
            if (!mountedRef.current || pollGenRef.current !== gen || serverIdentity() !== id) return
            const expected = normalizeVersionTag(targetVersion)
            const current = normalizeVersionTag(probeInfo?.currentVersion)
            if (probeInfo && probeInfo.pendingRestart !== true && (!expected || !current || expected === current)) {
              setGwInfo(probeInfo)
              store.setGatewayUpdate(probeInfo)
              if (probeInfo.currentVersion) onGatewayVersionChange(probeInfo.currentVersion)
              setGwPhase('idle')
              setGwPercent(0)
              setGwBadge({ text: t('更新完成'), tone: 'success' })
              setGwStatusText(
                probeInfo.currentVersion
                  ? t('已更新至 v{version}，服务已恢复。', { version: probeInfo.currentVersion })
                  : t('服务已恢复。'),
              )
              store.toast(
                probeInfo.currentVersion
                  ? t('网关已更新至 v{version}', { version: probeInfo.currentVersion })
                  : t('网关服务已恢复'),
                'success',
              )
              void store.refresh(true)
              return
            }
          } catch {
            /* 重启中暂不可达，继续探测 */
          }
          await sleep(POLL_MS)
        }
        setGwPhase('idle')
        setGwPercent(0)
        setGwBadge({ text: t('等待恢复'), tone: 'warning' })
        setGwErr(t('服务重启耗时较长，请稍后刷新确认新版本状态。'))
      } finally {
        if (pollGenRef.current === gen) pollingActiveRef.current = false
      }
    })()
  }, [onGatewayVersionChange, stopPolling])

  const syncFromCache = useCallback(async () => {
    if (!server?.base || !session) return
    const id = serverIdentity()
    try {
      const info = await getCachedGatewayUpdate()
      if (!mountedRef.current || serverIdentity() !== id) return
      setGwInfo(info)
      store.setGatewayUpdate(info)
      if (info.currentVersion) onGatewayVersionChange(info.currentVersion)
      const task = gatewayServiceTask(info)
      if (task && !isObsoleteFailedServiceTask(info, task) && isServiceTaskActive(task)) {
        watchServiceTask(info)
        return
      }
      if (isGatewaySelfUpdate(info) && !info.pendingRestart) {
        const dl = await getGatewayDownloadProgress({ suppressNetworkError: true }).catch(() => null)
        if (!mountedRef.current || serverIdentity() !== id) return
        if (dl?.active) {
          watchDockerDownload(dl)
          return
        }
        if (dl?.done && dl.path) {
          setGwPhase('ready')
          setGwBadge({ text: t('可安装'), tone: 'success' })
          setGwStatusText(t('更新包已就绪，点击「安装并重启」完成升级。'))
          return
        }
      }
      if (info.channelChanged && info.checked === false) {
        setGwBadge({ text: t('未检查'), tone: 'neutral' })
        setGwStatusText(t('更新通道已改变，请重新检查更新。'))
        setGwErr('')
      } else if (info.pendingRestart) {
        setGwBadge({ text: t('待重启'), tone: 'warning' })
        setGwStatusText(t('更新已应用到容器内，重启服务后生效。'))
        setGwErr('')
      } else if (info.lastError && Number(info.lastAttemptAt) > (Number(info.checkedAt) || 0) && !info.checking) {
        setGwBadge({ text: t('检查失败'), tone: 'danger' })
        setGwErr(describeGatewayBackendError(info.lastError, t))
      } else if (task && isRecentCompletedServiceTask(info, task, dismissedTaskIdRef.current)) {
        setGwBadge({ text: t('更新完成'), tone: 'success' })
        setGwStatusText(t('已更新至 {version}，服务已恢复。', { version: task.version }))
        setGwErr('')
      } else if (task && !isObsoleteFailedServiceTask(info, task) && task.phase === 'failed') {
        setGwBadge({ text: t('更新失败'), tone: 'danger' })
        setGwErr(t('更新失败：{error}', { error: task.error || t('请检查服务日志') }))
      } else if (info.checked && info.hasUpdate === true) {
        setGwBadge({ text: t('有新版本'), tone: 'warning' })
        setGwStatusText('')
        setGwErr('')
      } else if (info.checked && info.hasUpdate === false) {
        setGwBadge({ text: t('已是最新'), tone: 'success' })
        setGwStatusText('')
        setGwErr('')
      }
    } catch {
      /* ignore silent cache read failure */
    }
  }, [onGatewayVersionChange, server?.base, session, watchDockerDownload, watchServiceTask])

  useEffect(() => {
    if (!active || !server?.base || !session) return
    const key = serverIdentity()
    const now = Date.now()
    if (
      syncedRef.current.serverKey === key
      && syncedRef.current.seq === refreshSeq
      && syncedRef.current.at > 0
      && now - syncedRef.current.at < 30_000
    ) {
      return
    }
    syncedRef.current = { seq: refreshSeq, at: now, serverKey: key }
    if (!pollingActiveRef.current) void syncFromCache()
  }, [active, refreshSeq, server?.base, session, syncFromCache])

  const handleCheck = async () => {
    if (pollingActiveRef.current || gwPhase === 'checking' || gwPhase === 'installing') return
    setGwPhase('checking')
    setGwErr('')
    setGwConfirmOpen(null)
    setGwBadge({ text: t('检查中'), tone: 'warning' })
    setGwStatusText(t('正在查询最新网关版本…'))
    try {
      const info = await checkGatewayUpdate()
      if (!mountedRef.current) return
      const doneTask = gatewayServiceTask(info)
      if (doneTask && isMatchedCompletedServiceTask(info, doneTask)) {
        dismissedTaskIdRef.current = doneTask.id
      }
      setGwInfo(info)
      store.setGatewayUpdate(info)
      if (info.currentVersion) onGatewayVersionChange(info.currentVersion)
      if (info.pendingRestart) {
        setGwBadge({ text: t('待重启'), tone: 'warning' })
        setGwStatusText(t('更新已应用到容器内，重启服务后生效。'))
      } else if (info.hasUpdate === true) {
        setGwBadge({ text: t('有新版本'), tone: 'warning' })
        setGwStatusText('')
        store.toast(t('发现网关新版本 {version}', { version: info.latestVersion || '' }), 'success')
      } else if (info.hasUpdate === false) {
        setGwBadge({ text: t('已是最新'), tone: 'success' })
        setGwStatusText('')
        store.toast(t('网关已是最新版本'), 'success')
      } else {
        setGwBadge({ text: t('无法比较'), tone: 'warning' })
        setGwStatusText(t('未能比较当前网关版本号。'))
      }
    } catch (err) {
      if (!mountedRef.current) return
      setGwBadge({ text: t('检查失败'), tone: 'danger' })
      setGwStatusText('')
      setGwErr(summarizeNetworkError(err, t).summary || t('检查更新失败'))
    } finally {
      if (mountedRef.current) setGwPhase('idle')
    }
  }

  const handleConfirmServiceUpdate = async () => {
    if (!gwInfo?.latestVersion || pollingActiveRef.current) return
    setGwConfirmOpen(null)
    setGwErr('')
    try {
      const task = gwInfo.updateCapability?.mode === 'windows-service'
        ? await startGatewayWindowsServiceUpdate(gwInfo.latestVersion)
        : await startGatewaySystemdUpdate(gwInfo.latestVersion)
      watchServiceTask({ ...gwInfo, serviceTask: task })
    } catch (err) {
      setGwBadge({ text: t('启动失败'), tone: 'danger' })
      setGwErr(summarizeNetworkError(err, t).summary || t('无法开始更新'))
    }
  }

  const handleStartDockerDownload = async () => {
    const asset = gatewayDownloadAsset(gwInfo)
    if (!asset?.url || pollingActiveRef.current) return
    setGwErr('')
    try {
      const task = await startGatewayDownload(asset.url, asset.name)
      watchDockerDownload(task)
    } catch (err) {
      setGwBadge({ text: t('下载失败'), tone: 'danger' })
      setGwErr(summarizeNetworkError(err, t).summary || t('下载失败'))
    }
  }

  const handleConfirmDockerInstall = async () => {
    setGwConfirmOpen(null)
    setGwPhase('installing')
    setGwErr('')
    setGwBadge({ text: t('安装中'), tone: 'warning' })
    setGwStatusText(t('正在校验并替换容器内的程序与界面文件…'))
    try {
      const res = await installGatewaySelfUpdate()
      const version = String(res?.version || gwInfo?.latestVersion || '').trim()
      await restartGatewayService().catch(() => {})
      waitForDockerRestart(version)
    } catch (err) {
      setGwPhase('idle')
      setGwBadge({ text: t('安装失败'), tone: 'danger' })
      setGwErr(summarizeNetworkError(err, t).summary || t('安装失败'))
    }
  }

  const handleRestartPendingDocker = async () => {
    setGwErr('')
    setGwBadge({ text: t('重启中'), tone: 'warning' })
    setGwStatusText(t('正在请求重启网关服务…'))
    await restartGatewayService().catch(() => {})
    waitForDockerRestart('')
  }

  if (!session) return null

  const verDisplay = normalizeVersionTag(gwInfo?.currentVersion || gatewayVer)
  const asset = gatewayDownloadAsset(gwInfo)
  const manual = isGatewayManualUpdate(gwInfo)
  const isService = isGatewayServiceUpdate(gwInfo)
  const isDocker = isGatewaySelfUpdate(gwInfo)
  const deployText = gatewayDeploymentLabel(gwInfo?.updateCapability, t)
  const hasNew = gwInfo?.hasUpdate === true
  const manualNote = hasNew && manual ? gatewayManualReason(gwInfo, t) : ''
  const missingNote = hasNew && !manual && !asset?.url ? gatewayMissingAssetReason(gwInfo, t) : ''
  const busy = gwPhase === 'checking' || gwPhase === 'downloading' || gwPhase === 'installing' || gwPhase === 'restarting' || gwPhase === 'service'
  const releaseUrl = asset?.url || updatePageUrl(gwInfo?.pageUrl)

  return (
    <CommonCard>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10, flexWrap: 'wrap' }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 10, minWidth: 0, flex: 1 }}>
          <span className='fc-icon-badge'>
            <GlyphIcon name='server' size={18} />
          </span>
          <div style={{ minWidth: 0 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
              <span style={{ fontSize: 14.5, fontWeight: 700 }}>
                {verDisplay ? t('网关服务端 v{version}', { version: verDisplay }) : t('网关服务端')}
              </span>
              {gwBadge ? <TonalChip tone={gwBadge.tone}>{gwBadge.text}</TonalChip> : null}
            </div>
            <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
              {gwStatusText
                || (hasNew && gwInfo?.latestVersion
                  ? `${t('发现新版本 {version}', { version: gwInfo.latestVersion })}${deployText ? ` · ${deployText}` : ''}`
                  : deployText || t('检查当前连接的网关服务端版本'))}
            </div>
          </div>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexShrink: 0, flexWrap: 'wrap' }}>
          {gwPhase === 'downloading' ? (
            <button
              type='button'
              className='fc-btn is-sm is-pill'
              onClick={async () => {
                await cancelGatewayDownload()
                stopPolling()
                setGwPhase('idle')
                setGwPercent(0)
                setGwBadge({ text: t('已取消'), tone: 'warning' })
                setGwStatusText(t('下载已取消，可重新点击「下载并更新」。'))
              }}
            >
              {t('取消')}
            </button>
          ) : gwPhase === 'ready' ? (
            <>
              <button type='button' className='fc-btn is-tonal is-sm is-pill' onClick={() => void handleCheck()}>
                {t('重新检查')}
              </button>
              <button type='button' className='fc-btn is-primary is-sm is-pill' onClick={() => setGwConfirmOpen('docker')}>
                {t('安装并重启')}
              </button>
            </>
          ) : gwInfo?.pendingRestart && gwPhase === 'idle' ? (
            <button type='button' className='fc-btn is-primary is-sm is-pill' onClick={() => void handleRestartPendingDocker()}>
              {t('立即重启')}
            </button>
          ) : gwPhase === 'service' || gwPhase === 'restarting' || gwPhase === 'installing' ? (
            <span className='fc-inline-spinner' aria-hidden='true' />
          ) : (
            <>
              <button
                type='button'
                className='fc-btn is-tonal is-sm is-pill'
                disabled={busy}
                onClick={() => void handleCheck()}
              >
                {gwPhase === 'checking' ? t('检查中…') : hasNew ? t('重新检查') : t('检查更新')}
              </button>
              {hasNew && isService && asset?.url ? (
                <button type='button' className='fc-btn is-primary is-sm is-pill' onClick={() => setGwConfirmOpen('service')}>
                  {t('一键更新')}
                </button>
              ) : null}
              {hasNew && isDocker && asset?.url ? (
                <button type='button' className='fc-btn is-primary is-sm is-pill' onClick={() => void handleStartDockerDownload()}>
                  {t('下载并更新')}
                </button>
              ) : null}
              {hasNew && (manual || !asset?.url) ? (
                <button type='button' className='fc-btn is-primary is-sm is-pill' onClick={() => void openExternalUrl(releaseUrl)}>
                  {asset?.url ? t('下载服务端包') : t('查看发布页')}
                </button>
              ) : null}
            </>
          )}
        </div>
      </div>

      {gwPhase === 'downloading' || gwPhase === 'service' || gwPhase === 'restarting' ? (
        <ProgressBar percent={gwPhase === 'restarting' && gwRestartSeconds > 0 ? Math.max(20, 100 - gwRestartSeconds * 8) : gwPercent || 18} />
      ) : null}

      {gwConfirmOpen ? (
        <div className='fc-inner-block' style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div style={{ fontSize: 12.5, color: 'var(--fc-text)', lineHeight: 1.5 }}>
            {gwConfirmOpen === 'service'
              ? t('将把网关更新至 {version}。校验通过后会短暂重启服务，账号与配置会保留。', { version: gwInfo?.latestVersion || '' })
              : t('将把容器内程序与界面替换为 {version} 并重启服务，重启期间连接会短暂断开。', { version: gwInfo?.latestVersion || '' })}
          </div>
          <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
            <button type='button' className='fc-btn is-sm is-pill' onClick={() => setGwConfirmOpen(null)}>
              {t('取消')}
            </button>
            <button
              type='button'
              className='fc-btn is-primary is-sm is-pill'
              onClick={() => void (gwConfirmOpen === 'service' ? handleConfirmServiceUpdate() : handleConfirmDockerInstall())}
            >
              {t('确认更新')}
            </button>
          </div>
        </div>
      ) : null}

      {manualNote || missingNote ? (
        <div className='fc-inner-block' style={{ fontSize: 12, color: 'var(--fc-text-secondary)', lineHeight: 1.5 }}>
          {manualNote || missingNote}
        </div>
      ) : null}

      {gwInfo?.notes && hasNew ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <button
            type='button'
            className='fc-btn is-sm is-pill'
            style={{ alignSelf: 'flex-start' }}
            onClick={() => setGwNotesOpen(prev => !prev)}
          >
            {gwNotesOpen ? t('收起更新说明') : t('查看更新说明')}
          </button>
          {gwNotesOpen ? (
            <div className='fc-inner-block' style={{ fontSize: 12, color: 'var(--fc-text-secondary)', whiteSpace: 'pre-wrap' }}>
              {gwInfo.notes}
            </div>
          ) : null}
        </div>
      ) : null}

      {gwErr ? <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>{gwErr}</div> : null}
    </CommonCard>
  )
}
