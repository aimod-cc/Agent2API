import { useEffect, useRef, useState } from 'react'
import { t } from '../core/i18n'
import {
  checkAllPluginUpdates,
  fetchPluginSettings,
  notifyPluginSettingsChanged,
  PLUGIN_SETTINGS_EVENT,
  savePluginAutoUpdate,
  summarizeNetworkError,
  type PluginSettings,
} from '../core/plugin-updater'
import { serverIdentity } from '../core/servers'
import { store, useStore } from '../core/store'
import { CommonCard, CommonSwitch, SectionHeader, TonalChip } from '../ui/components'
import { GlyphIcon } from '../ui/icons'
import { SettingsGatewayUpdateCard } from './SettingsGatewayUpdateCard'
import { SettingsMobileUpdateCard } from './SettingsMobileUpdateCard'

export function SettingsUpdatesSection({
  active,
  gatewayVer,
  onGatewayVersionChange,
}: {
  active: boolean
  gatewayVer: string
  onGatewayVersionChange: (version: string) => void
}) {
  const { server, session, pluginUpdateCount, refreshSeq } = useStore()
  const mountedRef = useRef(true)
  const serverKeyRef = useRef(serverIdentity())

  const [pluginChecking, setPluginChecking] = useState(false)
  const [pluginChecked, setPluginChecked] = useState(false)
  const [pluginErr, setPluginErr] = useState('')
  const [pluginSettings, setPluginSettings] = useState<PluginSettings | null>(null)
  const [pluginAutoBusy, setPluginAutoBusy] = useState(false)
  const pluginSettingsRef = useRef<{ seq: number; at: number; serverKey: string }>({ seq: -1, at: 0, serverKey: '' })

  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])

  useEffect(() => {
    const nextKey = serverIdentity()
    if (serverKeyRef.current !== nextKey) {
      serverKeyRef.current = nextKey
      setPluginChecked(false)
      setPluginErr('')
      setPluginSettings(null)
    }
  }, [server?.base, server?.id, server?.entryPath])

  useEffect(() => {
    const handler = (ev: Event) => {
      const detail = (ev as CustomEvent<PluginSettings>).detail
      if (detail && typeof detail.autoUpdate === 'boolean') {
        setPluginSettings(detail)
      }
    }
    window.addEventListener(PLUGIN_SETTINGS_EVENT, handler)
    return () => window.removeEventListener(PLUGIN_SETTINGS_EVENT, handler)
  }, [])

  useEffect(() => {
    if (!active || !session) return
    const key = serverIdentity()
    const now = Date.now()
    if (
      pluginSettingsRef.current.serverKey === key
      && pluginSettingsRef.current.seq === refreshSeq
      && pluginSettingsRef.current.at > 0
      && now - pluginSettingsRef.current.at < 60_000
    ) {
      return
    }
    pluginSettingsRef.current = { seq: refreshSeq, at: now, serverKey: key }
    void fetchPluginSettings()
      .then(cfg => {
        if (mountedRef.current && serverIdentity() === key) setPluginSettings(cfg)
      })
      .catch(() => {})
  }, [active, refreshSeq, session])

  const handleCheckPlugins = async () => {
    if (pluginChecking || !session) return
    setPluginChecking(true)
    setPluginErr('')
    try {
      const { snapshot, errorMessage } = await checkAllPluginUpdates(t)
      if (!mountedRef.current) return
      setPluginChecked(true)
      store.setPluginUpdateCount(snapshot.actionableCount)
      if (errorMessage) {
        setPluginErr(errorMessage)
      } else if (snapshot.actionableCount > 0) {
        store.toast(t('发现 {n} 个可更新插件', { n: snapshot.actionableCount }), 'success')
      } else {
        store.toast(t('所有插件已是最新版本'), 'success')
      }
    } catch (err) {
      if (!mountedRef.current) return
      setPluginErr(summarizeNetworkError(err, t).summary || t('检查更新失败'))
    } finally {
      if (mountedRef.current) setPluginChecking(false)
    }
  }

  const handleTogglePluginAutoUpdate = async (next: boolean) => {
    if (!pluginSettings || pluginAutoBusy) return
    const prev = pluginSettings
    setPluginSettings({ ...pluginSettings, autoUpdate: next })
    setPluginAutoBusy(true)
    try {
      const saved = await savePluginAutoUpdate(next)
      if (!mountedRef.current) return
      setPluginSettings(saved)
      notifyPluginSettingsChanged(saved)
      if (saved.saved === false) {
        store.toast(t('设置已生效，但写入磁盘失败（重启后会恢复原设置）'), 'danger')
      } else {
        store.toast(next ? t('已开启自动更新插件') : t('已关闭自动更新插件'), 'success')
      }
    } catch (err) {
      if (mountedRef.current) {
        setPluginSettings(prev)
        store.toast(t('保存失败：{message}', { message: err instanceof Error ? err.message : String(err) }), 'danger')
      }
    } finally {
      if (mountedRef.current) setPluginAutoBusy(false)
    }
  }

  return (
    <>
      <SectionHeader title={t('应用更新')} />

      <SettingsMobileUpdateCard />

      <SettingsGatewayUpdateCard
        active={active}
        gatewayVer={gatewayVer}
        onGatewayVersionChange={onGatewayVersionChange}
      />

      {session ? (
        <CommonCard>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10, flexWrap: 'wrap' }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 10, minWidth: 0, flex: 1 }}>
              <span className='fc-icon-badge'>
                <GlyphIcon name='cube' size={18} />
              </span>
              <div style={{ minWidth: 0 }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                  <span style={{ fontSize: 14.5, fontWeight: 700 }}>{t('插件更新')}</span>
                  {pluginUpdateCount > 0 ? (
                    <TonalChip tone='warning'>{t('{n} 个可更新', { n: pluginUpdateCount })}</TonalChip>
                  ) : pluginChecked ? (
                    <TonalChip tone='success'>{t('已是最新')}</TonalChip>
                  ) : null}
                </div>
                <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
                  {t('官方 WASM、脚本插件、定时任务与采集插件')}
                </div>
              </div>
            </div>

            <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexShrink: 0 }}>
              <button
                type='button'
                className='fc-btn is-tonal is-sm is-pill'
                disabled={pluginChecking}
                onClick={() => void handleCheckPlugins()}
              >
                {pluginChecking ? t('检查中…') : t('检查更新')}
              </button>
              <button
                type='button'
                className={`fc-btn is-sm is-pill ${pluginUpdateCount > 0 ? 'is-primary' : ''}`}
                onClick={() => store.openSheet({ kind: 'plugin-updates' })}
              >
                {pluginUpdateCount > 0 ? t('去更新') : t('查看列表')}
              </button>
            </div>
          </div>

          {pluginErr ? <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>{pluginErr}</div> : null}

          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 12,
              paddingTop: 10,
              borderTop: '1px solid var(--fc-line)',
            }}
          >
            <div style={{ minWidth: 0 }}>
              <div style={{ fontSize: 13.5, fontWeight: 600 }}>{t('自动更新插件')}</div>
              <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)', marginTop: 2 }}>
                {t('仅自动更新已启用且通过可信签名的插件')}
              </div>
            </div>
            <CommonSwitch
              checked={pluginSettings?.autoUpdate === true}
              disabled={!pluginSettings || pluginAutoBusy}
              onChange={next => void handleTogglePluginAutoUpdate(next)}
            />
          </div>
        </CommonCard>
      ) : null}
    </>
  )
}
