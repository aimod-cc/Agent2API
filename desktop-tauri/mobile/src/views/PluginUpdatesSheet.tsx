import { useCallback, useEffect, useRef, useState } from 'react'
import { formatBytes } from '../core/format'
import { t } from '../core/i18n'
import {
  checkAllPluginUpdates,
  executeSinglePluginUpdate,
  fetchPluginSettings,
  fetchPluginUpdatesSnapshot,
  formatPluginVersion,
  notifyPluginSettingsChanged,
  PLUGIN_SETTINGS_EVENT,
  savePluginAutoUpdate,
  summarizeNetworkError,
  type MobileUpdatablePlugin,
  type PluginSettings,
  type PluginUpdatesSnapshot,
  type ThirdPartyPrepareResult,
} from '../core/plugin-updater'
import { openExternalUrl, serverIdentity } from '../core/servers'
import { store } from '../core/store'
import { BottomSheet, CommonSwitch, EmptyBlock, RecordCard, TonalChip } from '../ui/components'
import { GlyphIcon } from '../ui/icons'

type RowState = {
  phase: 'idle' | 'working' | 'succeeded' | 'warning' | 'failed'
  message?: string
  percent?: number | null
}

function PluginAvatar({ icon, name }: { icon: string | null; name: string }) {
  const [failed, setFailed] = useState(false)
  const monogram = (name || 'P').slice(0, 1).toUpperCase()
  return (
    <span
      style={{
        width: 36,
        height: 36,
        borderRadius: 12,
        background: 'var(--fc-inset)',
        color: 'var(--fc-primary)',
        display: 'inline-flex',
        alignItems: 'center',
        justifyContent: 'center',
        fontWeight: 700,
        fontSize: 15,
        flexShrink: 0,
        overflow: 'hidden',
      }}
    >
      {icon && !failed ? (
        <img
          src={icon}
          alt={name}
          style={{ width: 24, height: 24, objectFit: 'contain' }}
          onError={() => setFailed(true)}
        />
      ) : (
        monogram
      )}
    </span>
  )
}

function PermissionSummary({ prepared }: { prepared: ThirdPartyPrepareResult }) {
  const pack = prepared.pack
  const lines: string[] = []
  if (pack.addedOrigins?.length) lines.push(`${t('新增访问域名')}：${pack.addedOrigins.join(', ')}`)
  if (pack.addedDomains?.length) lines.push(`${t('新增请求域名')}：${pack.addedDomains.join(', ')}`)
  if (pack.addedRequires?.length) lines.push(`${t('新增宿主能力')}：${pack.addedRequires.join(', ')}`)
  if (pack.addedRoots?.length) lines.push(`${t('新增读取目录')}：${pack.addedRoots.join(', ')}`)
  if (pack.notifyAdded) lines.push(t('新增发送系统通知权限'))
  if (!lines.length) lines.push(t('新版本声明了更广的权限范围，请确认是否信任后更新。'))
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 4, fontSize: 12, color: 'var(--fc-warning)' }}>
      {lines.map(line => (
        <div key={line} style={{ wordBreak: 'break-word' }}>{line}</div>
      ))}
    </div>
  )
}

export function PluginUpdatesSheet({ onClose }: { onClose: () => void }) {
  const [snapshot, setSnapshot] = useState<PluginUpdatesSnapshot | null>(null)
  const [loading, setLoading] = useState(true)
  const [checking, setChecking] = useState(false)
  const [error, setError] = useState('')
  const [rowStates, setRowStates] = useState<Record<string, RowState>>({})
  const [expandedNotes, setExpandedNotes] = useState<Record<string, boolean>>({})
  const [pendingConfirm, setPendingConfirm] = useState<{ key: string; prepared: ThirdPartyPrepareResult } | null>(null)
  const [batchProgress, setBatchProgress] = useState<{ done: number; total: number } | null>(null)
  const [busyKey, setBusyKey] = useState<string | null>(null)
  const [settings, setSettings] = useState<PluginSettings | null>(null)
  const [autoBusy, setAutoBusy] = useState(false)

  const mountedRef = useRef(true)
  const abortRef = useRef<AbortController | null>(null)
  const runningRef = useRef(false)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      abortRef.current?.abort()
    }
  }, [])

  useEffect(() => {
    const handler = (ev: Event) => {
      const detail = (ev as CustomEvent<PluginSettings>).detail
      if (detail && typeof detail.autoUpdate === 'boolean') setSettings(detail)
    }
    window.addEventListener(PLUGIN_SETTINGS_EVENT, handler)
    return () => window.removeEventListener(PLUGIN_SETTINGS_EVENT, handler)
  }, [])

  const loadSnapshot = useCallback(async (showSpinner = false) => {
    const id = serverIdentity()
    if (showSpinner) setLoading(true)
    setError('')
    try {
      const next = await fetchPluginUpdatesSnapshot(t)
      if (!mountedRef.current || serverIdentity() !== id) return
      setSnapshot(next)
      store.setPluginUpdateCount(next.actionableCount)
      if (next.catalogError) setError(summarizeNetworkError(next.catalogError, t).summary)
    } catch (err) {
      if (!mountedRef.current || serverIdentity() !== id) return
      setError(summarizeNetworkError(err, t).summary || t('读取插件更新失败'))
    } finally {
      if (mountedRef.current) setLoading(false)
    }
  }, [])

  useEffect(() => {
    const id = serverIdentity()
    void loadSnapshot(true)
    void fetchPluginSettings()
      .then(cfg => {
        if (mountedRef.current && serverIdentity() === id) setSettings(cfg)
      })
      .catch(() => {})
  }, [loadSnapshot])

  const handleCheck = async () => {
    if (checking || runningRef.current) return
    setChecking(true)
    setError('')
    setPendingConfirm(null)
    try {
      const { snapshot: next, errorMessage } = await checkAllPluginUpdates(t)
      if (!mountedRef.current) return
      setSnapshot(next)
      setRowStates({})
      store.setPluginUpdateCount(next.actionableCount)
      if (errorMessage) {
        setError(errorMessage)
      } else if (next.actionableCount > 0) {
        store.toast(t('发现 {n} 个可更新插件', { n: next.actionableCount }), 'success')
      } else {
        store.toast(t('所有插件已是最新版本'), 'success')
      }
    } catch (err) {
      if (!mountedRef.current) return
      setError(summarizeNetworkError(err, t).summary || t('检查更新失败'))
    } finally {
      if (mountedRef.current) setChecking(false)
    }
  }

  const handleToggleAuto = async (next: boolean) => {
    if (!settings || autoBusy) return
    const prev = settings
    setSettings({ ...settings, autoUpdate: next })
    setAutoBusy(true)
    try {
      const saved = await savePluginAutoUpdate(next)
      if (!mountedRef.current) return
      setSettings(saved)
      notifyPluginSettingsChanged(saved)
      if (saved.saved === false) {
        store.toast(t('设置已生效，但写入磁盘失败（重启后会恢复原设置）'), 'danger')
      } else {
        store.toast(next ? t('已开启自动更新插件') : t('已关闭自动更新插件'), 'success')
      }
    } catch (err) {
      if (mountedRef.current) {
        setSettings(prev)
        store.toast(t('保存失败：{message}', { message: err instanceof Error ? err.message : String(err) }), 'danger')
      }
    } finally {
      if (mountedRef.current) setAutoBusy(false)
    }
  }

  const updateRow = useCallback((key: string, next: RowState) => {
    if (!mountedRef.current) return
    setRowStates(prev => ({ ...prev, [key]: next }))
  }, [])

  const runSingle = async (
    item: MobileUpdatablePlugin,
    preparedConfirm?: { token: string; sha256: string },
  ) => {
    if (runningRef.current) return
    runningRef.current = true
    setBusyKey(item.key)
    setPendingConfirm(null)
    const controller = new AbortController()
    abortRef.current = controller
    updateRow(item.key, { phase: 'working', message: t('正在处理…'), percent: null })
    try {
      const outcome = await executeSinglePluginUpdate(item, snapshot?.target || '', t, {
        preparedConfirm,
        allowPermissionPrompt: !preparedConfirm,
        signal: controller.signal,
        onProgress: patch => {
          updateRow(item.key, {
            phase: 'working',
            message: patch.message || t('正在处理…'),
            percent: patch.percent ?? null,
          })
        },
      })
      if (!mountedRef.current) return
      if (outcome.status === 'needs_permission_confirm') {
        updateRow(item.key, { phase: 'idle' })
        setPendingConfirm({ key: item.key, prepared: outcome.prepared })
        return
      }
      if (outcome.status === 'warning') {
        updateRow(item.key, { phase: 'warning', message: outcome.notice, percent: 100 })
      } else {
        updateRow(item.key, { phase: 'succeeded', message: t('已更新'), percent: 100 })
        store.toast(t('{name} 已更新', { name: item.name }), 'success')
      }
      await loadSnapshot(false)
      void store.refresh(true)
    } catch (err) {
      if (!mountedRef.current || (err instanceof DOMException && err.name === 'AbortError')) return
      updateRow(item.key, {
        phase: 'failed',
        message: summarizeNetworkError(err, t).summary || t('更新失败'),
        percent: null,
      })
    } finally {
      runningRef.current = false
      if (mountedRef.current) setBusyKey(null)
    }
  }

  const runBatch = async (targets: MobileUpdatablePlugin[]) => {
    if (runningRef.current || !targets.length) return
    runningRef.current = true
    setPendingConfirm(null)
    setBatchProgress({ done: 0, total: targets.length })
    const controller = new AbortController()
    abortRef.current = controller
    let succeededCount = 0
    try {
      for (let i = 0; i < targets.length; i += 1) {
        const item = targets[i]
        if (!mountedRef.current || controller.signal.aborted) return
        setBusyKey(item.key)
        updateRow(item.key, { phase: 'working', message: t('正在处理…'), percent: null })
        try {
          const outcome = await executeSinglePluginUpdate(item, snapshot?.target || '', t, {
            allowPermissionPrompt: false,
            signal: controller.signal,
            onProgress: patch => {
              updateRow(item.key, {
                phase: 'working',
                message: patch.message || t('正在处理…'),
                percent: patch.percent ?? null,
              })
            },
          })
          if (!mountedRef.current) return
          if (outcome.status === 'warning') {
            updateRow(item.key, { phase: 'warning', message: outcome.notice, percent: 100 })
          } else {
            updateRow(item.key, { phase: 'succeeded', message: t('已更新'), percent: 100 })
            succeededCount += 1
          }
        } catch (err) {
          if (!mountedRef.current || (err instanceof DOMException && err.name === 'AbortError')) return
          updateRow(item.key, {
            phase: 'failed',
            message: summarizeNetworkError(err, t).summary || t('更新失败'),
            percent: null,
          })
        }
        setBatchProgress({ done: i + 1, total: targets.length })
      }
      if (!mountedRef.current) return
      await loadSnapshot(false)
      if (succeededCount > 0) {
        store.toast(t('已更新 {n} 个插件', { n: succeededCount }), 'success')
        void store.refresh(true)
      }
    } finally {
      runningRef.current = false
      if (mountedRef.current) setBusyKey(null)
    }
  }

  const items = snapshot?.items || []
  const actionableItems = items.filter(item => !item.upgradeAppRequired && !item.active && rowStates[item.key]?.phase !== 'succeeded')
  const failedItems = items.filter(item => !item.upgradeAppRequired && rowStates[item.key]?.phase === 'failed')
  const isBusy = busyKey !== null || checking

  return (
    <BottomSheet
      open
      title={t('插件更新')}
      onClose={onClose}
      actions={
        <button
          type='button'
          className='fc-tonal-icon-btn'
          style={{ width: 34, padding: 0, background: 'var(--fc-card)' }}
          disabled={isBusy}
          onClick={() => void handleCheck()}
          aria-label={t('检查更新')}
        >
          <GlyphIcon name='refresh' size={17} className={checking ? 'fc-spin' : undefined} />
        </button>
      }
      fixedHeader={
        <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
            <div style={{ fontSize: 13, color: 'var(--fc-text-secondary)' }}>
              {snapshot
                ? snapshot.actionableCount > 0
                  ? snapshot.blockedCount > 0
                    ? t('{n} 个可更新，{blocked} 个需先升级网关', { n: snapshot.actionableCount, blocked: snapshot.blockedCount })
                    : t('共 {n} 个可更新插件', { n: snapshot.actionableCount })
                  : snapshot.blockedCount > 0
                    ? t('{blocked} 个需先升级网关后更新', { blocked: snapshot.blockedCount })
                    : t('已安装 {n} 个插件，暂无可用更新', { n: snapshot.installedCount })
                : t('正在读取插件状态…')}
            </div>
            {actionableItems.length > 0 ? (
              <button
                type='button'
                className='fc-btn is-primary is-sm is-pill'
                disabled={isBusy}
                onClick={() => void runBatch(actionableItems)}
              >
                {batchProgress && busyKey
                  ? t('更新中 ({done}/{total})', { done: batchProgress.done, total: batchProgress.total })
                  : t('更新全部')}
              </button>
            ) : null}
          </div>

          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 12,
              padding: '8px 12px',
              borderRadius: 14,
              background: 'var(--fc-card)',
            }}
          >
            <div style={{ fontSize: 13, fontWeight: 600 }}>{t('自动更新插件')}</div>
            <CommonSwitch
              checked={settings?.autoUpdate === true}
              disabled={!settings || autoBusy}
              onChange={next => void handleToggleAuto(next)}
            />
          </div>
        </div>
      }
      footer={
        <div style={{ display: 'flex', width: '100%', gap: 10 }}>
          {failedItems.length > 0 && !busyKey ? (
            <button
              type='button'
              className='fc-btn is-tonal'
              style={{ flex: 1 }}
              onClick={() => void runBatch(failedItems)}
            >
              {t('重试失败项 ({n})', { n: failedItems.length })}
            </button>
          ) : null}
          <button
            type='button'
            className='fc-btn'
            style={{ flex: 1 }}
            onClick={onClose}
          >
            {busyKey ? t('停止并关闭') : t('关闭')}
          </button>
        </div>
      }
    >
      {error ? (
        <div
          className='fc-inner-block'
          style={{ fontSize: 12.5, color: 'var(--fc-danger)', lineHeight: 1.5 }}
        >
          {error}
        </div>
      ) : null}

      {loading ? (
        <div className='fc-inline-loading'>
          <span className='fc-inline-spinner' aria-hidden='true' />
          <span>{t('正在检查插件列表…')}</span>
        </div>
      ) : items.length === 0 ? (
        <EmptyBlock
          icon='check'
          title={t('所有插件已是最新')}
          description={t('点击右上角刷新可重新检查官方、社区、脚本、定时任务与采集插件更新。')}
          action={
            <button
              type='button'
              className='fc-btn is-tonal is-sm is-pill'
              disabled={checking}
              onClick={() => void handleCheck()}
            >
              {checking ? t('检查中…') : t('重新检查')}
            </button>
          }
        />
      ) : (
        items.map(item => {
          const row = rowStates[item.key] || { phase: item.active ? 'working' : 'idle' }
          const confirming = pendingConfirm?.key === item.key ? pendingConfirm.prepared : null
          const notesOpen = Boolean(expandedNotes[item.key])
          const currentVer = formatPluginVersion(item.currentVersion)
          const latestVer = formatPluginVersion(item.latestVersion, item.latestIsCommit)
          return (
            <RecordCard key={item.key}>
              <div style={{ display: 'flex', alignItems: 'flex-start', gap: 10 }}>
                <PluginAvatar icon={item.icon} name={item.name} />
                <div style={{ flex: 1, minWidth: 0 }}>
                  <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                    <span style={{ fontSize: 14.5, fontWeight: 700, wordBreak: 'break-word' }}>{item.name}</span>
                    <TonalChip tone='neutral'>{item.sourceLabel}</TonalChip>
                  </div>
                  <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginTop: 3 }}>
                    {currentVer && latestVer ? `${currentVer} → ${latestVer}` : latestVer || currentVer}
                    {item.size && item.size > 0 ? ` · ${formatBytes(item.size)}` : ''}
                  </div>
                </div>

                <div style={{ flexShrink: 0 }}>
                  {item.upgradeAppRequired ? (
                    <TonalChip tone='warning'>{t('需先升级网关')}</TonalChip>
                  ) : row.phase === 'working' ? (
                    <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6, fontSize: 12, color: 'var(--fc-primary)' }}>
                      <span className='fc-inline-spinner' aria-hidden='true' />
                    </span>
                  ) : row.phase === 'succeeded' ? (
                    <TonalChip tone='success'>{t('已更新')}</TonalChip>
                  ) : (
                    <button
                      type='button'
                      className={`fc-btn is-sm is-pill ${row.phase === 'failed' || row.phase === 'warning' ? 'is-tonal' : 'is-primary'}`}
                      disabled={isBusy}
                      onClick={() => void runSingle(item)}
                    >
                      {row.phase === 'failed' || row.phase === 'warning' ? t('重试') : t('更新')}
                    </button>
                  )}
                </div>
              </div>

              {row.phase === 'working' ? (
                <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
                  <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
                    {row.message || t('正在处理…')}
                    {typeof row.percent === 'number' ? ` (${Math.round(row.percent)}%)` : ''}
                  </div>
                  {typeof row.percent === 'number' ? (
                    <div style={{ height: 5, borderRadius: 999, background: 'var(--fc-inset)', overflow: 'hidden' }}>
                      <div
                        style={{
                          height: '100%',
                          width: `${Math.max(5, Math.min(100, row.percent))}%`,
                          background: 'var(--fc-primary)',
                          transition: 'width 180ms ease',
                        }}
                      />
                    </div>
                  ) : null}
                </div>
              ) : null}

              {item.upgradeAppRequired && item.compatibilityReason ? (
                <div style={{ fontSize: 12, color: 'var(--fc-warning)', lineHeight: 1.45 }}>
                  {item.compatibilityReason}
                </div>
              ) : null}

              {row.phase === 'failed' && row.message ? (
                <div style={{ fontSize: 12, color: 'var(--fc-danger)', lineHeight: 1.45 }}>
                  {row.message}
                </div>
              ) : null}

              {row.phase === 'warning' && row.message ? (
                <div style={{ fontSize: 12, color: 'var(--fc-warning)', lineHeight: 1.45 }}>
                  {row.message}
                </div>
              ) : null}

              {confirming ? (
                <div className='fc-inner-block' style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
                  <div style={{ fontSize: 12.5, fontWeight: 700, color: 'var(--fc-text)' }}>
                    {t('新版本新增了以下权限，确认后继续更新')}
                  </div>
                  <PermissionSummary prepared={confirming} />
                  <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
                    <button
                      type='button'
                      className='fc-btn is-sm is-pill'
                      onClick={() => setPendingConfirm(null)}
                    >
                      {t('取消')}
                    </button>
                    <button
                      type='button'
                      className='fc-btn is-primary is-sm is-pill'
                      onClick={() =>
                        void runSingle(item, {
                          token: confirming.token,
                          sha256: confirming.pack.sha256,
                        })
                      }
                    >
                      {t('信任并更新')}
                    </button>
                  </div>
                </div>
              ) : null}

              {item.notes || item.pageUrl ? (
                <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                  {item.notes ? (
                    <button
                      type='button'
                      className='fc-btn is-sm is-pill'
                      onClick={() => setExpandedNotes(prev => ({ ...prev, [item.key]: !notesOpen }))}
                    >
                      {notesOpen ? t('收起更新说明') : t('查看更新说明')}
                    </button>
                  ) : null}
                  {item.pageUrl ? (
                    <button
                      type='button'
                      className='fc-btn is-sm is-pill'
                      onClick={() => void openExternalUrl(item.pageUrl || '')}
                    >
                      {t('查看发布页')}
                    </button>
                  ) : null}
                </div>
              ) : null}

              {notesOpen && item.notes ? (
                <div className='fc-inner-block' style={{ fontSize: 12, color: 'var(--fc-text-secondary)', whiteSpace: 'pre-wrap' }}>
                  {item.notes}
                </div>
              ) : null}
            </RecordCard>
          )
        })
      )}
    </BottomSheet>
  )
}
