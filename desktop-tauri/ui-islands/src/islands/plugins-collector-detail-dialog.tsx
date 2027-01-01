import * as React from 'react'
import {
  Alert,
  Badge,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  StatusDot,
  Switch,
  cn,
} from '@ui'
import { PluginArtwork } from '../../../ui-shared/plugin-artwork'
import { PluginFundingStrip, resolvePluginFunding } from '../../../ui-shared/plugins-details'
import type { PluginSourceBadgeMeta } from '../../../ui-shared/plugins-store'
import type { PluginNotes } from './plugins-notes'
import type {
  CollectorAllowedRoot,
  CollectorSourceSlice,
  CollectorUpdateEntry,
  InstalledCollectorCard,
  StoreCollectorEntry,
  UnifiedCollectorRow,
} from './plugins-collectors-pane'
import { openExternal } from './update-shared'
import { t } from '../i18n'

type GroupedRoot = {
  key: string
  label: string
  auxiliary: boolean
  wsl: boolean
  detectedCount: number
  paths: Array<{ prefix: string; rel: string; raw: string }>
}

const COLLAPSE_LIMIT = 3

function splitAllowedRootPath(spec: CollectorAllowedRoot): { prefix: string; rel: string; raw: string } {
  const prefix =
    spec.base === 'home'
      ? '~'
      : spec.base === 'app_config'
        ? '{app_config}'
        : spec.base === 'app_data'
          ? '{app_data}'
          : spec.base === 'local_app_data'
            ? '{local_app_data}'
            : spec.base === 'env_or_home'
              ? spec.env || '~'
              : spec.base
  const rel = spec.rel || spec.fallbackRel || ''
  return {
    prefix,
    rel,
    raw: rel ? `${prefix}/${rel}` : prefix,
  }
}

/** 按应用名称归并同源路径变体，区分主日志目录与辅助目录，并把本机已识别分组置前。 */
function groupAllowedRoots(
  allowedRoots: CollectorAllowedRoot[],
  detectedRoots?: InstalledCollectorCard['detectedRoots'],
): {
  primary: GroupedRoot[]
  auxiliary: GroupedRoot[]
  totalRules: number
} {
  const detectedByKind = new Map<string, number>()
  const detectedByLabel = new Map<string, number>()
  if (detectedRoots) {
    for (const d of detectedRoots) {
      if (!d.exists || d.custom) continue
      detectedByKind.set(d.kind, (detectedByKind.get(d.kind) ?? 0) + 1)
      detectedByLabel.set(d.kindLabel, (detectedByLabel.get(d.kindLabel) ?? 0) + 1)
    }
  }

  const map = new Map<string, GroupedRoot>()
  const seenKindsByGroup = new Map<string, Set<string>>()

  for (const spec of allowedRoots) {
    const aux = Boolean(spec.auxiliary)
    const key = `${aux ? 'aux' : 'main'}:${spec.label}`
    const parsed = splitAllowedRootPath(spec)
    let group = map.get(key)
    if (!group) {
      group = {
        key,
        label: spec.label,
        auxiliary: aux,
        wsl: Boolean(spec.wsl),
        detectedCount: 0,
        paths: [],
      }
      map.set(key, group)
      seenKindsByGroup.set(key, new Set())
    }
    if (spec.wsl) group.wsl = true
    if (!group.paths.some(p => p.raw === parsed.raw)) {
      group.paths.push(parsed)
    }
    const kindSet = seenKindsByGroup.get(key)!
    if (!kindSet.has(spec.kind)) {
      kindSet.add(spec.kind)
      group.detectedCount += detectedByKind.get(spec.kind) ?? 0
    }
  }

  // 兜底按名称匹配一次，兼容不同 kind 命名
  for (const group of map.values()) {
    if (group.detectedCount === 0) {
      group.detectedCount = detectedByLabel.get(group.label) ?? 0
    }
  }

  const all = Array.from(map.values())
  const sortGroup = (a: GroupedRoot, b: GroupedRoot) => {
    const aHit = a.detectedCount > 0 ? 0 : 1
    const bHit = b.detectedCount > 0 ? 0 : 1
    return aHit - bHit
  }

  return {
    primary: all.filter(g => !g.auxiliary).sort(sortGroup),
    auxiliary: all.filter(g => g.auxiliary).sort(sortGroup),
    totalRules: allowedRoots.length,
  }
}

function readableCapabilityLabel(cap: string): string {
  switch (cap) {
    case 'collector.fs.v1':
      return t('只读文件')
    case 'collector.sqlite.v1':
      return t('只读数据库')
    default:
      return cap
  }
}

function LaptopIcon({ size = 11 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.85' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0'>
      <rect x='3' y='4' width='18' height='12' rx='2' />
      <path d='M2 20h20' />
    </svg>
  )
}

function CloudServerIcon({ size = 11 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.85' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0'>
      <path d='M6.5 19h11a4 4 0 0 0 .9-7.9A5.5 5.5 0 0 0 7.7 9.4 3.5 3.5 0 0 0 6.5 19Z' />
    </svg>
  )
}

function ShieldCheckIcon({ size = 14, className }: { size?: number; className?: string }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.85' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className={className ?? 'shrink-0'}>
      <path d='M12 3 5 6v6c0 4.5 3 7.8 7 9 4-1.2 7-4.5 7-9V6l-7-3Z' />
      <path d='m9 12 2 2 4-4' />
    </svg>
  )
}

function FolderIcon({ size = 12 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.8' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0'>
      <path d='M3 7a2 2 0 0 1 2-2h4.2l1.8 2H19a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7Z' />
    </svg>
  )
}

function ChevronIcon({ open, size = 13 }: { open: boolean; size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='2'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className={cn('shrink-0 transition-transform duration-150', open && 'rotate-180')}
    >
      <path d='m6 9 6 6 6-6' />
    </svg>
  )
}

function ExternalIcon({ size = 11 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.85' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0'>
      <path d='M14 5h5v5' />
      <path d='M10 14 19 5' />
      <path d='M19 14v4a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1h4' />
    </svg>
  )
}

function PathLine({ prefix, rel }: { prefix: string; rel: string }) {
  const segments = rel ? rel.split('/') : []
  return (
    <code className='block break-words [overflow-wrap:anywhere] font-mono text-[11px] leading-[1.55]'>
      <span className='inline-block text-muted-foreground'>
        {prefix}
        {rel ? '/' : ''}
      </span>
      {segments.map((seg, i) => {
        const isLast = i === segments.length - 1
        return (
          <React.Fragment key={`${seg}-${i}`}>
            <span
              className={cn(
                'inline-block max-w-full break-all',
                isLast ? 'font-medium text-foreground' : 'text-subtle',
              )}
            >
              {seg}
              {!isLast ? <span className='text-muted-foreground'>/</span> : null}
            </span>
            {!isLast ? <wbr /> : null}
          </React.Fragment>
        )
      })}
    </code>
  )
}

function RootGroupRow({
  group,
  showDetected,
}: {
  group: GroupedRoot
  showDetected: boolean
}) {
  const detected = showDetected && group.detectedCount > 0
  return (
    <div className='flex flex-col gap-1 px-3.5 py-2'>
      <div className='flex flex-wrap items-center justify-between gap-2'>
        <div className='flex min-w-0 items-center gap-1.5'>
          {detected ? <StatusDot variant='success' className='shrink-0' /> : null}
          <span className='text-[12px] font-medium text-foreground'>{group.label}</span>
          {group.wsl ? (
            <span className='rounded-xs bg-surface-2 px-1.5 py-px text-[10.5px] font-normal text-muted-foreground'>
              {t('含 WSL')}
            </span>
          ) : null}
        </div>
        {detected ? (
          <span className='shrink-0 text-[11px] tabular-nums text-success'>
            {t('已识别 {n} 个', { n: group.detectedCount })}
          </span>
        ) : null}
      </div>
      <div className='flex flex-col gap-0.5'>
        {group.paths.map(p => (
          <PathLine key={p.raw} prefix={p.prefix} rel={p.rel} />
        ))}
      </div>
    </div>
  )
}

export function CollectorDetailDialog({
  row,
  iconSrc,
  sourceMeta,
  tokenParts,
  remoteMode,
  serverLabel,
  locked,
  busyKey,
  onClose,
  onToggleEnabled,
  onExportZip,
  onRequestUninstall,
  onUpdateCollector,
  onInstallStoreItem,
  onOpenAppUpdate,
  onOpenNotes,
}: {
  row: UnifiedCollectorRow | null
  iconSrc: string | null
  sourceMeta: PluginSourceBadgeMeta | null
  tokenParts: { value: string; unit: string } | null
  remoteMode: boolean
  serverLabel: string
  locked: boolean
  busyKey: string
  onClose: () => void
  onToggleEnabled: (slice: CollectorSourceSlice, pack: InstalledCollectorCard, enabled: boolean) => void
  onExportZip: (slice: CollectorSourceSlice, pack: InstalledCollectorCard) => void
  onRequestUninstall: (slice: CollectorSourceSlice, pack: InstalledCollectorCard) => void
  onUpdateCollector: (slice: CollectorSourceSlice, pack: InstalledCollectorCard, update: CollectorUpdateEntry) => void
  onInstallStoreItem: (slice: CollectorSourceSlice, item: StoreCollectorEntry) => void
  onOpenAppUpdate: () => void
  onOpenNotes?: (notes: PluginNotes) => void
}) {
  const [rootsExpanded, setRootsExpanded] = React.useState(false)
  const [techExpanded, setTechExpanded] = React.useState(false)

  const rowKey = row?.key ?? null
  React.useEffect(() => {
    setRootsExpanded(false)
    setTechExpanded(false)
  }, [rowKey])

  return (
    <Dialog open={row !== null} onOpenChange={open => { if (!open) onClose() }}>
      <DialogContent className='flex max-h-[min(760px,calc(100dvh-48px))] w-[min(610px,calc(100vw-32px))] flex-col text-foreground'>
        {row && sourceMeta ? (() => {
          const isInstalled = row.kind === 'installed'
          const name = row.name
          const version = isInstalled ? row.pack.version : (row.item.version || '')
          const description = isInstalled ? row.pack.description : (row.item.description || '')
          const allowedRoots = isInstalled ? row.pack.allowedRoots : (row.item.allowedRoots ?? [])
          const requires = isInstalled
            ? (row.pack.requires ?? row.store?.requires ?? [])
            : (row.item.requires ?? [])
          const targetStore = isInstalled ? row.store : row.item
          const needsUpgrade = targetStore?.upgradeAppRequired === true || targetStore?.hostCompatible === false
          const abi = typeof targetStore?.abi === 'number' && targetStore.abi > 0 ? targetStore.abi : null
          const repository = isInstalled
            ? ((row.pack.sourceInfo?.kind === 'community_wasm' || row.pack.sourceInfo?.kind === 'github_repo')
              ? row.pack.sourceInfo.repository
              : row.store?.repository)
            : row.item.repository
          const homepage = isInstalled
            ? (row.pack.homepage || row.store?.homepage)
            : row.item.homepage
          const notesPayload: PluginNotes | null = isInstalled
            ? (row.update?.notes
              ? { name, version: row.update.latest, notes: row.update.notes, page: row.update.page, prerelease: row.update.prerelease }
              : row.store?.notes
                ? { name, version: row.store.version || version, notes: row.store.notes, page: row.store.page, prerelease: row.store.prerelease }
                : null)
            : (row.item.version
              ? { name, version: row.item.version, notes: row.item.notes, page: row.item.page, prerelease: row.item.prerelease }
              : null)

          const actionKey = isInstalled
            ? `${row.slice.scope}:${row.pack.packId}`
            : `${row.slice.scope}:${row.item.id}`
          const disabled = locked || busyKey === actionKey

          const { primary, auxiliary, totalRules } = groupAllowedRoots(
            allowedRoots,
            isInstalled ? row.pack.detectedRoots : undefined,
          )
          const needsCollapse = primary.length > COLLAPSE_LIMIT || auxiliary.length > 0
          const visiblePrimary = needsCollapse && !rootsExpanded ? primary.slice(0, COLLAPSE_LIMIT) : primary
          const hiddenPrimaryCount = Math.max(0, primary.length - visiblePrimary.length)
          const hiddenAuxCount = rootsExpanded ? 0 : auxiliary.length
          const readablePerms = requires
            .filter(cap => cap.startsWith('collector.'))
            .map(readableCapabilityLabel)

          const expandLabel = hiddenPrimaryCount > 0 && hiddenAuxCount > 0
            ? t('展开其余 {primary} 组日志目录、{aux} 组辅助目录（共 {total} 条路径规则）', {
              primary: hiddenPrimaryCount,
              aux: hiddenAuxCount,
              total: totalRules,
            })
            : hiddenPrimaryCount > 0
              ? t('展开其余 {primary} 组日志目录（共 {total} 条路径规则）', {
                primary: hiddenPrimaryCount,
                total: totalRules,
              })
              : t('展开 {aux} 组辅助目录（共 {total} 条路径规则）', {
                aux: hiddenAuxCount,
                total: totalRules,
              })

          const rootCount = isInstalled ? row.pack.detectedRoots.filter(r => r.exists).length : 0

          return (
            <>
              <DialogHeader className='shrink-0 items-start gap-3 pr-11'>
                <PluginArtwork src={iconSrc} kind='providers' />
                <div className='min-w-0 flex-1'>
                  <div className='flex flex-wrap items-center gap-2'>
                    <DialogTitle className='m-0 !flex-none truncate text-[15px] font-semibold leading-5'>
                      {name}
                    </DialogTitle>
                    {isInstalled ? (
                      <Badge
                        variant={row.pack.lastError ? 'warning' : row.pack.enabled ? 'success' : 'outline'}
                        shape='tag'
                        className='gap-1 font-medium'
                      >
                        <StatusDot
                          variant={row.pack.lastError ? 'warning' : row.pack.enabled ? 'success' : 'muted'}
                          className='size-1.5'
                        />
                        {row.pack.lastError ? t('部分异常') : row.pack.enabled ? t('运行中') : t('已停用')}
                      </Badge>
                    ) : null}
                    {isInstalled && row.update ? (
                      <Badge variant='brand' shape='tag' className='tabular-nums'>
                        {t('可更新 v{ver}', { ver: row.update.latest })}
                      </Badge>
                    ) : null}
                  </div>

                  <div className='mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted-foreground'>
                    {version ? <span className='tabular-nums'>v{version}</span> : null}
                    {version ? <span aria-hidden='true'>·</span> : null}
                    <span className={sourceMeta.bucket === 'official' ? 'font-medium text-primary-fg' : ''}>
                      {sourceMeta.label}
                    </span>
                    {remoteMode ? (
                      <>
                        <span aria-hidden='true'>·</span>
                        <span className='inline-flex items-center gap-1'>
                          {row.scope === 'client' ? <LaptopIcon size={11} /> : <CloudServerIcon size={11} />}
                          {row.scope === 'client' ? t('当前电脑') : t('远程 · {name}', { name: serverLabel })}
                        </span>
                      </>
                    ) : null}
                  </div>
                </div>
              </DialogHeader>
              <DialogDescription className='sr-only'>{t('插件详情')}</DialogDescription>

              <DialogBody className='min-h-0 flex-1 gap-3 overflow-y-auto py-4 [scrollbar-gutter:stable] [&>*]:shrink-0'>
                {description ? (
                  <p className='m-0 text-[12.5px] leading-[1.6] text-subtle'>{description}</p>
                ) : null}

                {needsUpgrade ? (
                  <Alert variant='warning'>
                    <div className='flex flex-wrap items-center justify-between gap-2'>
                      <span>{targetStore?.compatibilityReason || t('当前软件版本过低，请先升级主程序')}</span>
                      <Button variant='outline' size='xs' onClick={() => { onClose(); onOpenAppUpdate() }}>
                        {t('升级主程序')}
                      </Button>
                    </div>
                  </Alert>
                ) : null}

                {isInstalled && row.pack.lastError ? (
                  <Alert variant='destructive' className='text-xs leading-relaxed'>
                    {row.pack.lastError}
                  </Alert>
                ) : null}

                {isInstalled ? (
                  <section className='divide-y divide-hairline overflow-hidden rounded-md border border-border bg-surface-inset'>
                    <div className='grid grid-cols-3 divide-x divide-hairline'>
                      <div className='flex flex-col gap-0.5 px-3.5 py-2.5'>
                        <span className='text-[11px] text-muted-foreground'>{t('已识别目录')}</span>
                        <div className='flex items-baseline gap-1'>
                          <strong className='text-[15px] font-semibold tabular-nums text-foreground'>
                            {rootCount}
                          </strong>
                          <span className='text-[11.5px] text-muted-foreground'>{t('个')}</span>
                        </div>
                      </div>
                      <div className='flex flex-col gap-0.5 px-3.5 py-2.5'>
                        <span className='text-[11px] text-muted-foreground'>{t('已采集记录')}</span>
                        <div className='flex items-baseline gap-1'>
                          <strong className='text-[15px] font-semibold tabular-nums text-foreground'>
                            {row.pack.requests > 0 ? row.pack.requests.toLocaleString() : '—'}
                          </strong>
                          {row.pack.requests > 0 ? (
                            <span className='text-[11.5px] text-muted-foreground'>{t('条')}</span>
                          ) : null}
                        </div>
                      </div>
                      <div className='flex flex-col gap-0.5 px-3.5 py-2.5'>
                        <span className='text-[11px] text-muted-foreground'>{t('累计 Token')}</span>
                        <div className='flex items-baseline gap-1'>
                          <strong className='text-[15px] font-semibold tabular-nums text-foreground'>
                            {tokenParts ? tokenParts.value : '—'}
                          </strong>
                          {tokenParts?.unit ? (
                            <span className='text-[11.5px] text-muted-foreground'>{tokenParts.unit}</span>
                          ) : null}
                        </div>
                      </div>
                    </div>

                    <div className='flex flex-wrap items-center justify-between gap-2.5 bg-surface-2/50 px-3.5 py-2.5'>
                      <div className='min-w-0 flex-1 text-xs'>
                        <div className='font-medium text-foreground'>{t('扫描目录与同步')}</div>
                        <div className='mt-0.5 text-[11.5px] text-muted-foreground'>
                          {!row.pack.enabled
                            ? t('已停用，暂停本机日志扫描与增量上报')
                            : remoteMode && row.slice.scope === 'client'
                              ? t('本机采集后自动增量上报至「{name}」', { name: serverLabel })
                              : t('管理自定义扫描目录或触发重新扫描')}
                        </div>
                      </div>
                      <div className='flex shrink-0 items-center gap-2.5'>
                        <Button
                          type='button'
                          variant='outline'
                          size='xs'
                          disabled={disabled}
                          onClick={() => {
                            onClose()
                            row.slice.onOpenLocalDirect()
                          }}
                        >
                          <FolderIcon size={12} />
                          {t('目录与同步')}
                        </Button>
                        <span className='h-4 w-px bg-hairline' aria-hidden='true' />
                        <Switch
                          checked={row.pack.enabled}
                          disabled={disabled}
                          aria-label={t('启用 {name}', { name: row.pack.name })}
                          onCheckedChange={checked => onToggleEnabled(row.slice, row.pack, Boolean(checked))}
                        />
                      </div>
                    </div>
                  </section>
                ) : null}

                <section className='overflow-hidden rounded-md border border-border bg-surface-inset'>
                  <div className='flex items-start justify-between gap-3 border-b border-hairline px-3.5 py-3'>
                    <div className='min-w-0 flex-1'>
                      <div className='flex items-center gap-1.5 text-[12.5px] font-semibold text-foreground'>
                        <ShieldCheckIcon size={14} className='shrink-0 text-success' />
                        <span>{t('离线只读沙箱')}</span>
                      </div>
                      <p className='m-0 mt-1 text-[11.5px] leading-relaxed text-muted-foreground'>
                        {t('仅以只读方式读取下列白名单目录，不联网、不改写磁盘文件。')}
                      </p>
                    </div>
                    <Badge variant='success' shape='tag' className='shrink-0'>
                      {t('零网络权限')}
                    </Badge>
                  </div>

                  {visiblePrimary.length > 0 ? (
                    <div className='divide-y divide-hairline'>
                      {visiblePrimary.map(group => (
                        <RootGroupRow
                          key={group.key}
                          group={group}
                          showDetected={isInstalled}
                        />
                      ))}
                    </div>
                  ) : null}

                  {rootsExpanded && auxiliary.length > 0 ? (
                    <div className='border-t border-hairline'>
                      <div className='bg-surface-2/70 px-3.5 py-1.5 text-[11px] font-medium text-muted-foreground'>
                        {t('辅助目录 · 仅用于识别账号登录状态')}
                      </div>
                      <div className='divide-y divide-hairline'>
                        {auxiliary.map(group => (
                          <RootGroupRow
                            key={group.key}
                            group={group}
                            showDetected={isInstalled}
                          />
                        ))}
                      </div>
                    </div>
                  ) : null}

                  {needsCollapse ? (
                    <button
                      type='button'
                      onClick={() => setRootsExpanded(prev => !prev)}
                      className='flex w-full cursor-pointer items-center justify-center gap-1.5 border-0 border-t border-hairline bg-surface-2/40 px-3.5 py-2 text-[11.5px] font-medium text-subtle transition-colors hover:bg-control-hover hover:text-foreground'
                    >
                      <span>{rootsExpanded ? t('收起白名单目录') : expandLabel}</span>
                      <ChevronIcon open={rootsExpanded} size={13} />
                    </button>
                  ) : null}

                  {requires.length > 0 || repository ? (
                    <div className='border-t border-hairline bg-surface-2/50 px-3.5 py-2'>
                      <div className='flex flex-wrap items-center justify-between gap-2 text-[11.5px]'>
                        <div className='flex flex-wrap items-center gap-1.5 text-muted-foreground'>
                          {readablePerms.map(label => (
                            <span
                              key={label}
                              className='rounded-xs border border-hairline bg-surface px-1.5 py-px text-[11px] text-subtle'
                            >
                              {label}
                            </span>
                          ))}
                          {requires.length > 0 ? (
                            <button
                              type='button'
                              onClick={() => setTechExpanded(prev => !prev)}
                              className='inline-flex cursor-pointer items-center gap-0.5 border-0 bg-transparent px-1 py-0 text-[11px] text-muted-foreground transition-colors hover:text-foreground'
                            >
                              <span>{t('技术详情')}</span>
                              <ChevronIcon open={techExpanded} size={11} />
                            </button>
                          ) : null}
                        </div>

                        {repository ? (
                          homepage ? (
                            <button
                              type='button'
                              className='inline-flex min-w-0 max-w-full cursor-pointer items-center gap-1 border-0 bg-transparent p-0 font-mono text-[11px] text-primary underline-offset-2 hover:underline'
                              onClick={() => void openExternal(homepage)}
                              title={repository}
                            >
                              <span className='truncate'>{repository}</span>
                              <ExternalIcon size={11} />
                            </button>
                          ) : (
                            <span className='truncate font-mono text-[11px] text-foreground' title={repository}>
                              {repository}
                            </span>
                          )
                        ) : null}
                      </div>

                      {techExpanded && requires.length > 0 ? (
                        <div className='mt-2.5 flex flex-col gap-1.5 border-t border-hairline pt-2.5 text-[11px] text-muted-foreground'>
                          <div className='flex flex-wrap items-center gap-1.5'>
                            <span className='shrink-0'>{t('宿主能力')}：</span>
                            {requires.map(cap => (
                              <code
                                key={cap}
                                className='rounded-xs border border-hairline bg-surface px-1.5 py-px font-mono text-[10.5px] text-subtle'
                              >
                                {cap}
                              </code>
                            ))}
                          </div>
                          <div className='tabular-nums'>
                            {t('运行环境')}：{t('WASM 离线只读沙箱')}
                            {abi ? ` · ABI v${abi}` : ''}
                          </div>
                        </div>
                      ) : null}
                    </div>
                  ) : null}
                </section>
                <PluginFundingStrip
                  funding={resolvePluginFunding(targetStore?.funding, null, targetStore?.fundingHidden)}
                  onOpenExternal={url => void openExternal(url)}
                  t={t}
                />
              </DialogBody>

              <DialogFooter className='shrink-0 flex items-center gap-2'>
                {notesPayload && onOpenNotes ? (
                  <Button
                    variant='ghost'
                    size='sm'
                    onClick={() => {
                      onClose()
                      onOpenNotes(notesPayload)
                    }}
                  >
                    {t('查看更新日志')}
                  </Button>
                ) : null}
                <span className='flex-1' />
                {isInstalled ? (
                  <>
                    <Button
                      variant='outline'
                      size='sm'
                      disabled={disabled}
                      onClick={() => onExportZip(row.slice, row.pack)}
                    >
                      {t('导出 ZIP')}
                    </Button>
                    <Button
                      variant='destructive'
                      size='sm'
                      disabled={disabled}
                      onClick={() => onRequestUninstall(row.slice, row.pack)}
                    >
                      {t('卸载')}
                    </Button>
                    {row.update ? (
                      <Button
                        size='sm'
                        disabled={disabled}
                        onClick={() => {
                          const { slice, pack, update } = row
                          onClose()
                          onUpdateCollector(slice, pack, update!)
                        }}
                      >
                        {t('更新至 v{ver}', { ver: row.update.latest })}
                      </Button>
                    ) : null}
                  </>
                ) : (
                  <>
                    <Button variant='outline' size='sm' onClick={onClose}>{t('关闭')}</Button>
                    {needsUpgrade ? (
                      <Button
                        size='sm'
                        onClick={() => {
                          onClose()
                          onOpenAppUpdate()
                        }}
                      >
                        {t('升级主程序')}
                      </Button>
                    ) : (
                      <Button
                        size='sm'
                        disabled={disabled || !row.item.asset}
                        onClick={() => {
                          const { slice, item } = row
                          onClose()
                          onInstallStoreItem(slice, item)
                        }}
                      >
                        {t('安装')}
                      </Button>
                    )}
                  </>
                )}
              </DialogFooter>
            </>
          )
        })() : null}
      </DialogContent>
    </Dialog>
  )
}
