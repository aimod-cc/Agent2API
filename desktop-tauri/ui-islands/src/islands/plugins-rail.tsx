import * as React from 'react'
import {
  Badge, NavItem, NavList, Select, SelectContent, SelectGroup, SelectItem, SelectLabel,
  SelectTrigger, SelectValue, StatusDot, useMediaQuery,
} from '@ui'
import { t } from '../i18n'

export type PluginRailKey =
  | 'installed'
  | 'updatable'
  | 'error'
  | 'providers'
  | 'scheduled'
  | 'local-collectors'
  | 'client-collectors'

export type PluginRailCounts = {
  installed: number
  updatable: number
  error: number
  providers: number
  scheduled: number
  scheduledUpdatable: number
  localCollectors: number
  localCollectorsUpdatable: number
  clientCollectors?: number
  clientCollectorsUpdatable?: number
}

export function normalizePluginRailKey(raw: string, remoteMode = false): PluginRailKey {
  switch (raw) {
    case 'installed':
    case 'updatable':
    case 'error':
    case 'providers':
    case 'scheduled':
    case 'local-collectors':
      return raw
    case 'client-collectors':
      return remoteMode ? 'client-collectors' : 'local-collectors'
    default:
      return 'providers'
  }
}

export function pluginRailTitle(key: PluginRailKey, remoteMode = false): string {
  switch (key) {
    case 'installed': return t('已安装插件')
    case 'updatable': return t('可更新插件')
    case 'error': return t('启动异常')
    case 'providers': return t('提供商插件')
    case 'scheduled': return t('定时任务')
    case 'local-collectors': return remoteMode ? t('服务器采集') : t('本机采集')
    case 'client-collectors': return t('本机采集')
  }
}

export function pluginRailSubtitle(key: PluginRailKey, remoteMode = false): string {
  switch (key) {
    case 'installed': return remoteMode ? t('远程服务器上已安装的插件') : t('汇总全部三类已安装插件')
    case 'updatable': return remoteMode ? t('远程服务器上待更新的插件') : t('汇总全部三类待更新插件')
    case 'error': return t('需要处理或更新的已安装插件')
    case 'providers': return t('接入各类 AI 模型服务与账号能力')
    case 'scheduled': return t('按计划自动执行签到、巡检等轻脚本')
    case 'local-collectors':
      return remoteMode
        ? t('在远程服务器上离线只读扫描该服务器本地客户端用量')
        : t('离线只读扫描未走网关的本机客户端用量')
    case 'client-collectors':
      return t('安装在当前电脑，离线只读采集后同步到远程服务器')
  }
}

export const PluginCategoryRail = React.memo(function PluginCategoryRail({
  value,
  counts,
  remoteMode = false,
  remoteServerName = '',
  onChange,
}: {
  value: PluginRailKey
  counts: PluginRailCounts
  remoteMode?: boolean
  remoteServerName?: string
  onChange: (next: PluginRailKey) => void
}) {
  const compact = useMediaQuery('(max-width: 960px)')
  const clientCount = counts.clientCollectors ?? 0
  const clientUpdatable = counts.clientCollectorsUpdatable ?? 0
  const serverCollectorLabel = remoteMode ? t('服务器采集') : t('本机采集')
  const remoteHeading = remoteServerName
    ? t('远程 · {name}', { name: remoteServerName })
    : t('远程服务器')

  const currentCount = value === 'installed' ? counts.installed
    : value === 'updatable' ? counts.updatable
      : value === 'error' ? counts.error
        : value === 'providers' ? counts.providers
          : value === 'scheduled' ? counts.scheduled
            : value === 'client-collectors' ? clientCount
              : counts.localCollectors

  if (compact) {
    return (
      <div className='plugins-rail-mobile'>
        <Select value={value} onValueChange={next => { if (next) onChange(next as PluginRailKey) }}>
          <SelectTrigger className='w-full text-xs' aria-label={t('插件分类')}>
            <SelectValue>{`${pluginRailTitle(value, remoteMode)} (${currentCount})`}</SelectValue>
          </SelectTrigger>
          <SelectContent>
            {remoteMode ? (
              <SelectGroup>
                <SelectLabel>{t('当前电脑')}</SelectLabel>
                <SelectItem value='client-collectors'>{`${t('本机采集')} (${clientCount})`}</SelectItem>
              </SelectGroup>
            ) : null}
            <SelectGroup>
              <SelectLabel>{remoteMode ? remoteHeading : t('我的')}</SelectLabel>
              <SelectItem value='installed'>{`${t('已安装')} (${counts.installed})`}</SelectItem>
              <SelectItem value='updatable'>{`${t('可更新')} (${counts.updatable})`}</SelectItem>
              {counts.error > 0 ? <SelectItem value='error'>{`${t('启动异常')} (${counts.error})`}</SelectItem> : null}
            </SelectGroup>
            <SelectGroup>
              <SelectLabel>{t('按类型')}</SelectLabel>
              <SelectItem value='providers'>{`${t('提供商')} (${counts.providers})`}</SelectItem>
              <SelectItem value='scheduled'>{`${t('定时任务')} (${counts.scheduled})`}</SelectItem>
              <SelectItem value='local-collectors'>{`${serverCollectorLabel} (${counts.localCollectors})`}</SelectItem>
            </SelectGroup>
          </SelectContent>
        </Select>
      </div>
    )
  }

  return (
    <aside className='plugins-category-rail' aria-label={t('插件分类')}>
      <div>
        <div className='plugins-category-heading truncate' title={remoteMode ? remoteHeading : undefined}>
          {remoteMode ? remoteHeading : t('我的')}
        </div>
        <NavList>
          <NavItem active={value === 'installed'} count={counts.installed} onClick={() => onChange('installed')}>
            {t('已安装')}
          </NavItem>
          <NavItem
            active={value === 'updatable'}
            trailing={
              counts.updatable > 0 ? (
                <Badge variant='warning' shape='tag' className='px-1.5 text-[10.5px]'>
                  {counts.updatable}
                </Badge>
              ) : (
                <span className='text-[11px] tabular-nums text-muted-foreground'>0</span>
              )
            }
            onClick={() => onChange('updatable')}
          >
            {t('可更新')}
          </NavItem>
          {counts.error > 0 ? (
            <NavItem
              active={value === 'error'}
              trailing={
                <Badge variant='destructive' shape='tag' className='px-1.5 text-[10.5px]'>
                  {counts.error}
                </Badge>
              }
              onClick={() => onChange('error')}
            >
              {t('启动异常')}
            </NavItem>
          ) : null}
        </NavList>
      </div>

      <div className='border-t border-hairline pt-2.5'>
        <div className='plugins-category-heading'>{t('按类型')}</div>
        <NavList>
          <NavItem active={value === 'providers'} count={counts.providers} onClick={() => onChange('providers')}>
            {t('提供商')}
          </NavItem>
          <NavItem
            active={value === 'scheduled'}
            count={counts.scheduled}
            trailing={
              counts.scheduledUpdatable > 0 ? (
                <span
                  className='inline-flex items-center'
                  title={t('有 {count} 个插件可更新', { count: counts.scheduledUpdatable })}
                  aria-label={t('有 {count} 个插件可更新', { count: counts.scheduledUpdatable })}
                >
                  <StatusDot variant='warning' />
                </span>
              ) : undefined
            }
            onClick={() => onChange('scheduled')}
          >
            {t('定时任务')}
          </NavItem>
          <NavItem
            active={value === 'local-collectors'}
            count={counts.localCollectors}
            trailing={
              counts.localCollectorsUpdatable > 0 ? (
                <span
                  className='inline-flex items-center'
                  title={t('有 {count} 个插件可更新', { count: counts.localCollectorsUpdatable })}
                  aria-label={t('有 {count} 个插件可更新', { count: counts.localCollectorsUpdatable })}
                >
                  <StatusDot variant='warning' />
                </span>
              ) : undefined
            }
            onClick={() => onChange('local-collectors')}
          >
            {serverCollectorLabel}
          </NavItem>
        </NavList>
      </div>

      {remoteMode ? (
        <div className='border-t border-hairline pt-2.5'>
          <div className='plugins-category-heading'>{t('当前电脑')}</div>
          <NavList>
            <NavItem
              active={value === 'client-collectors'}
              count={clientCount}
              trailing={
                clientUpdatable > 0 ? (
                  <span
                    className='inline-flex items-center'
                    title={t('有 {count} 个插件可更新', { count: clientUpdatable })}
                    aria-label={t('有 {count} 个插件可更新', { count: clientUpdatable })}
                  >
                    <StatusDot variant='warning' />
                  </span>
                ) : undefined
              }
              onClick={() => onChange('client-collectors')}
            >
              {t('本机采集')}
            </NavItem>
          </NavList>
        </div>
      ) : null}
    </aside>
  )
})
