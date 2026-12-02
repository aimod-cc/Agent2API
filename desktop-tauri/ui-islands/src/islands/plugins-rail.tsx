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

export type PluginRailCounts = {
  installed: number
  updatable: number
  error: number
  providers: number
  scheduled: number
  scheduledUpdatable: number
  localCollectors: number
  localCollectorsUpdatable: number
}

export function normalizePluginRailKey(raw: string): PluginRailKey {
  switch (raw) {
    case 'installed':
    case 'updatable':
    case 'error':
    case 'providers':
    case 'scheduled':
    case 'local-collectors':
      return raw
    default:
      return 'providers'
  }
}

export function pluginRailTitle(key: PluginRailKey): string {
  switch (key) {
    case 'installed': return t('已安装插件')
    case 'updatable': return t('可更新插件')
    case 'error': return t('启动异常')
    case 'providers': return t('提供商插件')
    case 'scheduled': return t('定时任务')
    case 'local-collectors': return t('本机采集')
  }
}

export function pluginRailSubtitle(key: PluginRailKey): string {
  switch (key) {
    case 'installed': return t('汇总全部三类已安装插件')
    case 'updatable': return t('汇总全部三类待更新插件')
    case 'error': return t('需要处理或更新的已安装插件')
    case 'providers': return t('接入各类 AI 模型服务与账号能力')
    case 'scheduled': return t('按计划自动执行签到、巡检等轻脚本')
    case 'local-collectors': return t('离线只读扫描未走网关的本机客户端用量')
  }
}

export const PluginCategoryRail = React.memo(function PluginCategoryRail({
  value,
  counts,
  onChange,
}: {
  value: PluginRailKey
  counts: PluginRailCounts
  onChange: (next: PluginRailKey) => void
}) {
  const compact = useMediaQuery('(max-width: 960px)')

  const currentCount = value === 'installed' ? counts.installed
    : value === 'updatable' ? counts.updatable
      : value === 'error' ? counts.error
        : value === 'providers' ? counts.providers
          : value === 'scheduled' ? counts.scheduled
            : counts.localCollectors

  if (compact) {
    return (
      <div className='plugins-rail-mobile'>
        <Select value={value} onValueChange={next => { if (next) onChange(next as PluginRailKey) }}>
          <SelectTrigger className='w-full text-xs' aria-label={t('插件分类')}>
            <SelectValue>{`${pluginRailTitle(value)} (${currentCount})`}</SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              <SelectLabel>{t('我的')}</SelectLabel>
              <SelectItem value='installed'>{`${t('已安装')} (${counts.installed})`}</SelectItem>
              <SelectItem value='updatable'>{`${t('可更新')} (${counts.updatable})`}</SelectItem>
              {counts.error > 0 ? <SelectItem value='error'>{`${t('启动异常')} (${counts.error})`}</SelectItem> : null}
            </SelectGroup>
            <SelectGroup>
              <SelectLabel>{t('按类型')}</SelectLabel>
              <SelectItem value='providers'>{`${t('提供商')} (${counts.providers})`}</SelectItem>
              <SelectItem value='scheduled'>{`${t('定时任务')} (${counts.scheduled})`}</SelectItem>
              <SelectItem value='local-collectors'>{`${t('本机采集')} (${counts.localCollectors})`}</SelectItem>
            </SelectGroup>
          </SelectContent>
        </Select>
      </div>
    )
  }

  return (
    <aside className='plugins-category-rail' aria-label={t('插件分类')}>
      <div>
        <div className='plugins-category-heading'>{t('我的')}</div>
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
            {t('本机采集')}
          </NavItem>
        </NavList>
      </div>
    </aside>
  )
})
