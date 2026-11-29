import * as React from 'react'
import { Alert, Badge, Button, Input, Switch } from '@ui'
import type { CustomPluginSourceState } from '../../../ui-shared/plugins'
import { api, errorMessage, toast } from './plugins-shared'
import { t } from '../i18n'

export function PluginSourcesPane({
  onChanged,
  onInstallGithub,
}: {
  onChanged: () => Promise<void>
  onInstallGithub?: () => void
}) {
  const [sources, setSources] = React.useState<CustomPluginSourceState[]>([])
  const [loading, setLoading] = React.useState(true)
  const [busyId, setBusyId] = React.useState('')
  const [name, setName] = React.useState('')
  const [url, setUrl] = React.useState('')
  const [adding, setAdding] = React.useState(false)

  const load = React.useCallback(async () => {
    setLoading(true)
    try {
      const res = await api<{ sources: CustomPluginSourceState[] }>('GET', '/api/plugins/sources')
      setSources(Array.isArray(res.sources) ? res.sources : [])
    } catch (cause) {
      toast(t('读取插件源失败：{error}', { error: errorMessage(cause) }), 'err')
    } finally {
      setLoading(false)
    }
  }, [])

  React.useEffect(() => { void load() }, [load])

  const handleAdd = async (event?: React.FormEvent) => {
    event?.preventDefault()
    const trimmedName = name.trim()
    const trimmedUrl = url.trim()
    if (!trimmedName || !trimmedUrl || adding) return
    setAdding(true)
    try {
      const res = await api<{ source: CustomPluginSourceState; refreshError?: string | null }>('POST', '/api/plugins/sources', {
        name: trimmedName,
        url: trimmedUrl,
      })
      setName('')
      setUrl('')
      await load()
      await onChanged()
      if (res.refreshError) {
        toast(t('插件源已添加，但首次拉取失败：{error}', { error: res.refreshError }), 'err')
      } else {
        toast(t('自定义插件源已添加'), 'ok')
      }
    } catch (cause) {
      toast(errorMessage(cause), 'err')
    } finally {
      setAdding(false)
    }
  }

  const handleToggle = async (source: CustomPluginSourceState, enabled: boolean) => {
    if (busyId) return
    setBusyId(source.id)
    try {
      await api('PATCH', '/api/plugins/sources', { id: source.id, enabled })
      await load()
      await onChanged()
    } catch (cause) {
      toast(errorMessage(cause), 'err')
    } finally {
      setBusyId('')
    }
  }

  const handleRefresh = async (source: CustomPluginSourceState) => {
    if (busyId) return
    setBusyId(source.id)
    try {
      const res = await api<{ error?: string | null }>('POST', '/api/plugins/sources/refresh', { sourceId: source.id })
      await load()
      await onChanged()
      if (res.error) toast(res.error, 'err')
      else toast(t('插件源「{name}」已刷新', { name: source.name }), 'ok')
    } catch (cause) {
      toast(errorMessage(cause), 'err')
    } finally {
      setBusyId('')
    }
  }

  const handleDelete = async (source: CustomPluginSourceState) => {
    if (busyId) return
    setBusyId(source.id)
    try {
      await api('DELETE', '/api/plugins/sources', { id: source.id })
      await load()
      await onChanged()
      toast(t('已移除插件源「{name}」', { name: source.name }), 'ok')
    } catch (cause) {
      toast(errorMessage(cause), 'err')
    } finally {
      setBusyId('')
    }
  }

  return (
    <div className='flex flex-col gap-4'>
      <div className='settings-dlg-pane-head'>
        <h3>{t('自定义插件源')}</h3>
        <p>{t('添加第三方 HTTPS 插件目录网址，或直接从 GitHub 仓库安装沙箱插件。自定义源直连拉取，默认不自动静默更新。')}</p>
      </div>

      <form className='flex flex-col gap-2 rounded-md border border-hairline bg-surface/60 p-3' onSubmit={event => void handleAdd(event)}>
        <div className='grid grid-cols-1 gap-2 sm:grid-cols-[140px_1fr]'>
          <Input
            value={name}
            disabled={adding}
            placeholder={t('来源名称')}
            aria-label={t('来源名称')}
            onChange={event => setName(event.currentTarget.value)}
          />
          <Input
            value={url}
            disabled={adding}
            placeholder='https://example.com/plugins.json'
            aria-label={t('目录地址')}
            onChange={event => setUrl(event.currentTarget.value)}
          />
        </div>
        <div className='flex flex-wrap items-center justify-between gap-2'>
          {onInstallGithub ? (
            <Button type='button' variant='outline' size='sm' onClick={onInstallGithub}>
              {t('从 GitHub 仓库直接安装…')}
            </Button>
          ) : <span />}
          <Button type='submit' size='sm' disabled={adding || !name.trim() || !url.trim()}>
            {adding ? t('添加中…') : t('添加插件源')}
          </Button>
        </div>
      </form>

      {loading ? (
        <p className='m-0 text-[12px] text-muted-foreground'>{t('正在读取自定义插件源…')}</p>
      ) : sources.length === 0 ? (
        <Alert>{t('暂未添加自定义插件源。')}</Alert>
      ) : (
        <div className='flex flex-col gap-2'>
          {sources.map(source => {
            const itemBusy = busyId === source.id
            return (
              <div key={source.id} className='flex flex-col gap-2 rounded-md border border-hairline bg-surface p-3'>
                <div className='flex items-start justify-between gap-2'>
                  <div className='min-w-0 flex-1'>
                    <div className='flex flex-wrap items-center gap-1.5'>
                      <span className='truncate text-[13px] font-medium text-foreground'>{source.name}</span>
                      <Badge variant='outline' shape='tag'>
                        {t('{count} 个插件', { count: source.plugins.length })}
                      </Badge>
                    </div>
                    <div className='mt-0.5 break-all font-mono text-[11px] text-muted-foreground'>{source.url}</div>
                  </div>
                  <Switch
                    checked={source.enabled}
                    disabled={Boolean(busyId)}
                    aria-label={source.name}
                    onCheckedChange={checked => void handleToggle(source, checked === true)}
                  />
                </div>
                {source.error && source.reason ? (
                  <div className='text-[11.5px] text-destructive'>{source.reason}</div>
                ) : null}
                <div className='flex items-center justify-end gap-1.5'>
                  <Button variant='outline' size='xs' disabled={Boolean(busyId) || !source.enabled} onClick={() => void handleRefresh(source)}>
                    {itemBusy ? t('处理中…') : t('刷新')}
                  </Button>
                  <Button variant='ghost' size='xs' disabled={Boolean(busyId)} onClick={() => void handleDelete(source)}>
                    {t('移除')}
                  </Button>
                </div>
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
}
