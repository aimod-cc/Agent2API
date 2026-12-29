import { useEffect, useRef, useState } from 'react'
import { t } from '../core/i18n'
import { nativePlatform, openExternalUrl } from '../core/servers'
import { store, useStore } from '../core/store'
import {
  APP_VERSION,
  cancelApkDownload,
  canSelfUpdate,
  checkMobileUpdate,
  downloadApk,
  hasDownloadedApk,
  installDownloadedApk,
  resolveUpdatePageUrl,
  type DownloadProgress,
  type MobileUpdateInfo,
} from '../core/updater'
import { CommonCard, TonalChip } from '../ui/components'
import { GlyphIcon } from '../ui/icons'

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

export function SettingsMobileUpdateCard() {
  const { mobileUpdate } = useStore()
  const platform = nativePlatform()
  const selfUpdate = canSelfUpdate()
  const mountedRef = useRef(true)

  const [updatePhase, setUpdatePhase] = useState<
    'idle' | 'checking' | 'latest' | 'available' | 'downloading' | 'downloaded'
  >('idle')
  const [updateInfo, setUpdateInfo] = useState<MobileUpdateInfo | null>(null)
  const [dlProgress, setDlProgress] = useState<DownloadProgress | null>(null)
  const [updateErr, setUpdateErr] = useState('')
  const [notesOpen, setNotesOpen] = useState(false)

  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])

  useEffect(() => {
    void hasDownloadedApk().then(res => {
      if (mountedRef.current && res.exists) setUpdatePhase('downloaded')
    })
  }, [])

  useEffect(() => {
    if (!mobileUpdate) {
      setUpdateInfo(null)
      setUpdatePhase(prev => (prev === 'available' || prev === 'latest' ? 'idle' : prev))
      return
    }
    setUpdateInfo(mobileUpdate)
    setUpdatePhase(prev => {
      if (prev === 'downloading' || prev === 'downloaded' || prev === 'checking') return prev
      if (mobileUpdate.hasUpdate === true) return 'available'
      if (mobileUpdate.hasUpdate === false) return 'latest'
      return prev
    })
  }, [mobileUpdate])

  const updatePageUrlVal = resolveUpdatePageUrl(updateInfo?.pageUrl, {
    platform,
    version: updateInfo?.latestVersion,
    prerelease: updateInfo?.prerelease,
  })
  const hasDirectIpa = platform === 'ios' && Boolean(updateInfo?.asset?.url)

  const handleCheckAppUpdate = async () => {
    if (updatePhase === 'checking' || updatePhase === 'downloading') return
    const prevPhase = updatePhase
    const prevVersion = updateInfo?.latestVersion ?? null
    setUpdatePhase('checking')
    setUpdateErr('')
    try {
      const res = await checkMobileUpdate()
      setUpdateInfo(res)
      store.setMobileUpdate(res)
      if (res.hasUpdate === true) {
        const keepDownloaded =
          prevPhase === 'downloaded'
          && Boolean(prevVersion && res.latestVersion && res.latestVersion === prevVersion)
        setUpdatePhase(keepDownloaded ? 'downloaded' : 'available')
        if (prevVersion && res.latestVersion && res.latestVersion !== prevVersion) {
          store.toast(t('移动端发现新版本 {version}', { version: res.latestVersion }), 'success')
        }
      } else if (res.hasUpdate === false) {
        setUpdatePhase('latest')
        store.toast(t('移动端已是最新版本'), 'success')
      } else {
        setUpdatePhase('idle')
        store.toast(t('暂未发现适配当前设备的安装包'), 'info')
      }
    } catch (err) {
      setUpdateErr(err instanceof Error ? err.message : t('检查更新失败'))
      setUpdatePhase(prevPhase)
    }
  }

  const handleDownloadApk = async () => {
    const url = updateInfo?.asset?.url
    if (!url) {
      void openExternalUrl(resolveUpdatePageUrl(updateInfo?.pageUrl))
      return
    }
    setUpdatePhase('downloading')
    setUpdateErr('')
    setDlProgress({ received: 0, total: updateInfo.asset?.size || 0, percent: -1 })
    try {
      await downloadApk(url, p => setDlProgress(p))
      setUpdatePhase('downloaded')
      store.toast(t('新版本安装包下载完成'), 'success')
    } catch (err) {
      setUpdateErr(err instanceof Error ? err.message : t('下载失败'))
      setUpdatePhase('available')
    } finally {
      setDlProgress(null)
    }
  }

  const handleInstallApk = async () => {
    setUpdateErr('')
    try {
      const res = await installDownloadedApk()
      if (res === 'needs_permission') {
        store.toast(t('请授予「安装未知来源应用」权限后再次点击安装'), 'info')
      } else {
        store.toast(t('正在打开系统安装器…'), 'success')
      }
    } catch (err) {
      setUpdateErr(err instanceof Error ? err.message : t('安装失败'))
      const cached = await hasDownloadedApk()
      if (!cached.exists) {
        setUpdatePhase(updateInfo?.hasUpdate === true ? 'available' : 'idle')
      }
    }
  }

  return (
    <CommonCard>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10, flexWrap: 'wrap' }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 10, minWidth: 0, flex: 1 }}>
          <span className='fc-icon-badge'>
            <GlyphIcon name='bolt' size={18} />
          </span>
          <div style={{ minWidth: 0 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
              <span style={{ fontSize: 14.5, fontWeight: 700 }}>{t('移动端 v{version}', { version: APP_VERSION })}</span>
              {updatePhase === 'available' ? <TonalChip tone='warning'>{updateInfo?.latestVersion || t('有新版本')}</TonalChip> : null}
              {updatePhase === 'downloaded' ? <TonalChip tone='success'>{t('已就绪')}</TonalChip> : null}
              {updatePhase === 'latest' ? <TonalChip tone='success'>{t('已是最新')}</TonalChip> : null}
            </div>
            <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
              {updatePhase === 'downloading'
                ? dlProgress && dlProgress.percent >= 0
                  ? t('正在下载安装包 ({percent}%)…', { percent: dlProgress.percent })
                  : t('正在连接官网下载安装包…')
                : platform === 'web'
                  ? t('浏览器端随网关同步更新，仅检查移动端安装包')
                  : t('仅检查与更新移动端应用')}
            </div>
          </div>
        </div>

        {updatePhase === 'downloading' ? (
          <button
            type='button'
            className='fc-btn is-sm is-pill'
            onClick={async () => {
              await cancelApkDownload()
              setUpdatePhase('available')
              setDlProgress(null)
            }}
          >
            {t('取消')}
          </button>
        ) : updatePhase === 'downloaded' ? (
          <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexShrink: 0 }}>
            <button type='button' className='fc-btn is-tonal is-sm is-pill' onClick={handleCheckAppUpdate}>
              {t('重新检查')}
            </button>
            <button type='button' className='fc-btn is-primary is-sm is-pill' onClick={handleInstallApk}>
              {t('安装')}
            </button>
          </div>
        ) : updatePhase === 'available' ? (
          <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexShrink: 0 }}>
            <button type='button' className='fc-btn is-tonal is-sm is-pill' onClick={handleCheckAppUpdate}>
              {t('重新检查')}
            </button>
            <button
              type='button'
              className='fc-btn is-primary is-sm is-pill'
              onClick={selfUpdate ? handleDownloadApk : () => void openExternalUrl((hasDirectIpa ? updateInfo?.asset?.url : updatePageUrlVal) || updatePageUrlVal)}
            >
              {selfUpdate ? t('立即更新') : hasDirectIpa ? t('下载 IPA') : t('官网下载')}
            </button>
          </div>
        ) : (
          <button
            type='button'
            className='fc-btn is-tonal is-sm is-pill'
            disabled={updatePhase === 'checking'}
            onClick={handleCheckAppUpdate}
          >
            {updatePhase === 'checking' ? t('检查中…') : t('检查更新')}
          </button>
        )}
      </div>

      {updatePhase === 'downloading' ? <ProgressBar percent={dlProgress?.percent ?? 15} /> : null}

      {updatePhase === 'available' && platform === 'ios' ? (
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap' }}>
          <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
            {t('未签名 IPA，下载后需通过 AltStore / SideStore 或自签名安装')}
          </span>
          {hasDirectIpa ? (
            <button type='button' className='fc-btn is-tonal is-sm is-pill' onClick={() => void openExternalUrl(updatePageUrlVal)}>
              {t('官网下载页')}
            </button>
          ) : null}
        </div>
      ) : null}

      {updateInfo?.notes && (updatePhase === 'available' || updatePhase === 'downloaded') ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <button
            type='button'
            className='fc-btn is-sm is-pill'
            style={{ alignSelf: 'flex-start' }}
            onClick={() => setNotesOpen(prev => !prev)}
          >
            {notesOpen ? t('收起更新说明') : t('查看更新说明')}
          </button>
          {notesOpen ? (
            <div className='fc-inner-block' style={{ fontSize: 12, color: 'var(--fc-text-secondary)', whiteSpace: 'pre-wrap' }}>
              {updateInfo.notes}
            </div>
          ) : null}
        </div>
      ) : null}

      {updateErr ? <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>{updateErr}</div> : null}
    </CommonCard>
  )
}
