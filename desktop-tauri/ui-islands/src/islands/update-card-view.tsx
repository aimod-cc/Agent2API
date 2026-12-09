import * as React from 'react'
import {
  Alert,
  Badge,
  BadgeDot,
  Button,
  Card,
  CardAction,
  CardContent,
  CardHeader,
  CardTitle,
  Empty,
  HtmlContent,
  Progress,
  Spinner,
  cn,
} from '@ui'
import { t } from '../i18n'
import { connectionBridge } from './desktop-connection'
import { GitHubMark } from './settings-account-ui'

export type UpdateBadgeTone = '' | 'ok' | 'warn' | 'bad'

const BADGE_VARIANT: Record<UpdateBadgeTone, 'outline' | 'success' | 'warning' | 'destructive'> = {
  '': 'outline',
  ok: 'success',
  warn: 'warning',
  bad: 'destructive',
}

/* ─── 内联精简图标（统一线条粗细 1.85~1.9，与 @ui Button sm 尺寸对齐）─── */

export function RefreshIcon({ size = 13, className }: { size?: number; className?: string }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className={className}>
      <path d='M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8' />
      <path d='M3 3v5h5' />
      <path d='M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16' />
      <path d='M16 16h5v5' />
    </svg>
  )
}

export function SlidersIcon({ size = 13 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3' />
      <path d='M1 14h6M9 8h6M17 16h6' />
    </svg>
  )
}

export function ArrowRightIcon({ size = 14, className }: { size?: number; className?: string }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className={className}>
      <path d='M5 12h14' />
      <path d='m13 6 6 6-6 6' />
    </svg>
  )
}

export function ExternalLinkIcon({ size = 12 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M15 3h6v6' />
      <path d='M10 14 21 3' />
      <path d='M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6' />
    </svg>
  )
}

export function DownloadIcon({ size = 13 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4' />
      <path d='m7 10 5 5 5-5M12 15V3' />
    </svg>
  )
}

export function HeartIcon({ size = 13 }: { size?: number }) {
  return (
    <svg viewBox='0 0 24 24' width={size} height={size} fill='none' stroke='currentColor' strokeWidth='1.85' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M20.8 4.6a5.5 5.5 0 0 0-7.8 0L12 5.7l-1.1-1.1a5.5 5.5 0 0 0-7.8 7.8L12 21l8.8-8.6a5.5 5.5 0 0 0 0-7.8Z' />
    </svg>
  )
}

export function UsersIcon({ size = 13 }: { size?: number }) {
  return (
    <svg viewBox='0 0 24 24' width={size} height={size} fill='none' stroke='currentColor' strokeWidth='1.85' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2' />
      <circle cx='9' cy='7' r='4' />
      <path d='M22 21v-2a4 4 0 0 0-3-3.87' />
      <path d='M16 3.13a4 4 0 0 1 0 7.75' />
    </svg>
  )
}

export function SmartphoneIcon({ size = 13 }: { size?: number }) {
  return (
    <svg viewBox='0 0 24 24' width={size} height={size} fill='none' stroke='currentColor' strokeWidth='1.85' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <rect x='5' y='2' width='14' height='20' rx='2.4' />
      <path d='M12 18h.01' />
    </svg>
  )
}

export function GlobeIcon({ size = 13 }: { size?: number }) {
  return (
    <svg viewBox='0 0 24 24' width={size} height={size} fill='none' stroke='currentColor' strokeWidth='1.85' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <circle cx='12' cy='12' r='9' />
      <path d='M3 12h18' />
      <ellipse cx='12' cy='12' rx='4.2' ry='9' />
    </svg>
  )
}

export function HelpCircleIcon({ size = 14 }: { size?: number }) {
  return (
    <svg viewBox='0 0 24 24' width={size} height={size} fill='none' stroke='currentColor' strokeWidth='1.85' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <circle cx='12' cy='12' r='9' />
      <path d='M9.4 9.5a2.7 2.7 0 0 1 5.1.9c0 1.8-2.5 2.2-2.5 3.6' />
      <path d='M12 17.5h.01' />
    </svg>
  )
}

/** 根据壳注入的平台标识生成本机环境标签（例如「本机 · Windows」；网页端返回空串） */
export function localPlatformTag(): string {
  const raw = String(connectionBridge()?.platform || '').toLowerCase()
  if (raw === 'web') return ''
  const ua = typeof navigator !== 'undefined' ? navigator.userAgent || '' : ''
  let os = ''
  if (raw.includes('win') || (!raw && /Windows/i.test(ua))) os = 'Windows'
  else if (raw.includes('mac') || raw.includes('darwin') || (!raw && /Macintosh|Mac OS/i.test(ua))) os = 'macOS'
  else if (raw.includes('linux') || (!raw && /Linux/i.test(ua))) os = 'Linux'
  return os ? `${t('本机')} · ${os}` : t('本机')
}

/* ─── 统一更新卡片（桌面客户端 / 远端服务器 / 本机软件更新共用）─── */

export type UpdatePrimaryAction = {
  id?: string
  label: string
  disabled: boolean
  kind: 'primary' | 'cancel' | 'manual'
  onClick: () => void
}

export type UpdateProgressInfo = {
  label: string
  detail?: string
  percent?: number
  spinning?: boolean
}

export type UpdateNotesInfo = {
  containerId?: string
  metaId?: string
  bodyId?: string
  version: string
  publishedAt: string
  pageUrl: string
  html: string
  hasNotes: boolean
  checked: boolean
}

export type UpdateCardViewProps = {
  id: string
  title: string
  envTag?: string
  tip?: string
  badgeId?: string
  badgeText: string
  badgeTone: UpdateBadgeTone
  settingsControl: React.ReactNode
  checkButtonId?: string
  checking: boolean
  checkDisabled: boolean
  onCheck: () => void
  primaryAction?: UpdatePrimaryAction | null
  currentVersionId?: string
  latestVersionId?: string
  currentVersion: string
  latestVersion: string
  hasUpdate: boolean
  prerelease: boolean
  betaEnabled: boolean
  statusNote?: string
  checkedAtText?: string
  stateId?: string
  errorText?: string
  warningText?: string
  fallbackActions?: React.ReactNode
  progress?: UpdateProgressInfo | null
  notes: UpdateNotesInfo
  onClick?: React.MouseEventHandler<HTMLElement>
}

export function UpdateCardView({
  id,
  title,
  envTag,
  tip,
  badgeId,
  badgeText,
  badgeTone,
  settingsControl,
  checkButtonId,
  checking,
  checkDisabled,
  onCheck,
  primaryAction,
  currentVersionId,
  latestVersionId,
  currentVersion,
  latestVersion,
  hasUpdate,
  prerelease,
  betaEnabled,
  statusNote,
  checkedAtText,
  stateId,
  errorText,
  warningText,
  fallbackActions,
  progress,
  notes,
  onClick,
}: UpdateCardViewProps) {
  const showStateOnBar = !errorText && !warningText

  return (
    <Card render={<section />} id={id} onClick={onClick}>
      <CardHeader>
        <div className='flex min-w-0 flex-wrap items-center gap-2'>
          <CardTitle>{title}</CardTitle>
          {envTag ? (
            <Badge variant='outline' shape='tag'>
              {envTag}
            </Badge>
          ) : null}
          <Badge id={badgeId} variant={BADGE_VARIANT[badgeTone]} data-tone={badgeTone}>
            <BadgeDot />
            {badgeText}
          </Badge>
          {tip ? (
            <button
              type='button'
              data-tip={tip}
              aria-label={t('更新说明')}
              className='inline-flex size-5 items-center justify-center rounded-full border-0 bg-transparent p-0 text-muted-foreground transition-colors hover:bg-surface-2 hover:text-foreground focus-visible:shadow-focus focus-visible:outline-none'
            >
              <HelpCircleIcon size={14} />
            </button>
          ) : null}
        </div>

        <CardAction>
          {settingsControl}

          <Button
            id={checkButtonId}
            variant='outline'
            size='sm'
            disabled={checkDisabled}
            onClick={onCheck}
          >
            {checking ? <Spinner className='size-3.5' /> : <RefreshIcon />}
            {checking ? t('检查中…') : t('检查更新')}
          </Button>

          {primaryAction ? (
            <Button
              id={primaryAction.id}
              variant={primaryAction.kind === 'cancel' ? 'outline' : 'default'}
              size='sm'
              disabled={primaryAction.disabled}
              onClick={primaryAction.onClick}
            >
              {primaryAction.kind === 'manual' ? (
                <ExternalLinkIcon />
              ) : primaryAction.kind === 'cancel' ? null : (
                <DownloadIcon />
              )}
              {primaryAction.label}
            </Button>
          ) : null}
        </CardAction>
      </CardHeader>

      <CardContent className='flex flex-col gap-3.5'>
        {/* 统一版本概览条：当前版本 → 最新版本 + 精简状态/检查时刻 */}
        <div className='flex flex-wrap items-center justify-between gap-x-5 gap-y-2.5 rounded-md border border-border bg-surface-inset px-4 py-3'>
          <div className='flex flex-wrap items-center gap-3'>
            <div className='flex items-baseline gap-2'>
              <span className='text-[11.5px] text-muted-foreground'>{t('当前版本')}</span>
              <span
                id={currentVersionId}
                className='font-mono text-[14px] font-semibold tabular-nums text-foreground'
              >
                {currentVersion || '—'}
              </span>
            </div>

            <ArrowRightIcon size={14} className='shrink-0 text-muted-foreground' />

            <div className='flex flex-wrap items-center gap-2'>
              <span className='text-[11.5px] text-muted-foreground'>{t('最新版本')}</span>
              <span
                id={latestVersionId}
                className={cn(
                  'font-mono text-[14px] font-semibold tabular-nums',
                  hasUpdate
                    ? 'rounded-xs border border-success-bd bg-success-soft px-2 py-0.5 text-[13px] text-success'
                    : 'text-foreground',
                )}
              >
                {latestVersion || '—'}
              </span>
              {prerelease ? (
                <Badge shape='tag' variant='warning'>
                  {t('预发布')}
                </Badge>
              ) : null}
              {betaEnabled && !prerelease ? (
                <Badge shape='tag' variant='outline'>
                  {t('含 Beta')}
                </Badge>
              ) : null}
            </div>
          </div>

          <div
            id={showStateOnBar ? stateId : undefined}
            className='flex flex-wrap items-center gap-x-2 gap-y-1 text-[12px] text-muted-foreground'
          >
            {statusNote ? <span className='text-subtle'>{statusNote}</span> : null}
            {statusNote && checkedAtText ? <span aria-hidden='true'>·</span> : null}
            {checkedAtText ? <span className='tabular-nums'>{checkedAtText}</span> : null}
          </div>
        </div>

        {/* 错误与警示提示（检查失败 / 下载失败 / 手动升级 / 待重启） */}
        {errorText ? (
          <Alert id={stateId} variant='destructive'>
            {errorText}
          </Alert>
        ) : null}

        {!errorText && warningText ? (
          <Alert id={stateId} variant='warning'>
            {warningText}
          </Alert>
        ) : null}

        {fallbackActions ? (
          <div className='flex flex-wrap items-center gap-2'>{fallbackActions}</div>
        ) : null}

        {/* 下载 / 服务升级进度块 */}
        {progress ? (
          <div className='flex flex-col gap-2 rounded-md border border-border bg-surface-2/60 px-3.5 py-2.5'>
            <div className='flex flex-wrap items-center justify-between gap-2 text-[12px]'>
              <span className='inline-flex items-center gap-2 font-medium text-foreground'>
                {progress.spinning ? <Spinner className='size-3.5' /> : null}
                <span>{progress.label}</span>
              </span>
              {progress.detail ? (
                <span className='font-mono text-[11.5px] tabular-nums text-muted-foreground'>
                  {progress.detail}
                </span>
              ) : null}
            </div>
            {typeof progress.percent === 'number' && progress.percent > 0 && progress.percent < 100 ? (
              <Progress value={progress.percent} />
            ) : null}
          </div>
        ) : null}

        {/* 单层通透更新日志：去掉旧版三层嵌套边框 */}
        <div id={notes.containerId} className='flex flex-col gap-2'>
          <div className='flex flex-wrap items-center justify-between gap-2'>
            <div className='flex flex-wrap items-center gap-2'>
              <span className='text-[13px] font-semibold text-foreground'>{t('更新日志')}</span>
              {notes.version ? (
                <Badge id={notes.metaId} variant='outline' shape='tag' className='font-mono tabular-nums'>
                  {notes.version}
                </Badge>
              ) : null}
            </div>

            {notes.hasNotes ? (
              <div className='flex flex-wrap items-center gap-3 text-[11.5px]'>
                {notes.publishedAt ? (
                  <span className='tabular-nums text-muted-foreground'>{notes.publishedAt}</span>
                ) : null}
                {notes.pageUrl ? (
                  <a
                    href={notes.pageUrl}
                    data-external={notes.pageUrl}
                    target='_blank'
                    rel='noopener'
                    title={t('在浏览器中打开官网发布页')}
                    className='inline-flex items-center gap-1 font-medium text-primary-fg no-underline hover:underline'
                  >
                    <span>{t('在官网查看完整说明')}</span>
                    <ExternalLinkIcon size={11.5} />
                  </a>
                ) : null}
              </div>
            ) : null}
          </div>

          <div
            id={notes.bodyId}
            className='update-notes-scroll rounded-md border border-border bg-surface-inset/50 px-4 py-3.5'
          >
            {notes.hasNotes ? (
              notes.html ? (
                <HtmlContent className='md-body' html={notes.html} />
              ) : (
                <div className='md-body'>
                  <Empty className='md-body-empty'>{t('这个版本没有填写发布说明。')}</Empty>
                </div>
              )
            ) : (
              <div className='update-log-hint'>
                {notes.checked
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

/* ─── 页面底部共享「关于作者」卡片（所有子标签页共用，切换时不跳动）─── */

export function AboutAuthorCard({
  sourceRepository,
  onOpenQqGroup,
  onOpenSupport,
  onClick,
}: {
  sourceRepository: string
  onOpenQqGroup: () => void
  onOpenSupport: () => void
  onClick?: React.MouseEventHandler<HTMLElement>
}) {
  const repo = sourceRepository ? `https://github.com/${sourceRepository}` : ''
  const ownerName = sourceRepository ? sourceRepository.split('/')[0] : ''
  const ownerUrl = ownerName ? `https://github.com/${ownerName}` : ''

  return (
    <Card render={<section />} id='update-author' size='sm' onClick={onClick}>
      <CardContent className='flex flex-wrap items-center justify-between gap-x-4 gap-y-2.5 px-4 py-3'>
        <div className='min-w-0 flex-1 text-[12px] leading-relaxed text-subtle'>
          <strong className='mr-1.5 font-semibold text-foreground'>{t('关于作者')}</strong>
          {ownerUrl && repo ? (
            <span>
              {t('本工具由')}{' '}
              <a
                id='update-author-link'
                href={ownerUrl}
                data-external={ownerUrl}
                target='_blank'
                rel='noopener'
                className='font-semibold text-primary-fg no-underline hover:underline'
              >
                {ownerName}
              </a>{' '}
              {t('个人开发并开源维护，免费使用，也不会收集你的账号数据。如果它帮到了你，欢迎到项目仓库点个 Star 支持一下。')}
            </span>
          ) : (
            <span>{t('Agent2API 一直在更新，是因为有人在背后持续投入。如果它帮到了你，欢迎请作者喝杯咖啡。')}</span>
          )}
        </div>

        <div className='flex flex-wrap items-center gap-2'>
          <Button
            type='button'
            size='sm'
            variant='outline'
            title={t('QQ 群 / Telegram 都在这里')}
            onClick={onOpenQqGroup}
          >
            <UsersIcon />
            {t('加入交流群')}
          </Button>
          {ownerUrl && repo ? (
            <Button
              id='btn-update-favorite'
              type='button'
              size='sm'
              variant='outline'
              data-external={repo}
              title={t('在浏览器中打开项目仓库，点 Star 支持作者')}
            >
              <GitHubMark size={13} />
              {t('开源仓库')}
            </Button>
          ) : null}
          <Button
            id='btn-update-support'
            type='button'
            size='sm'
            variant='outline'
            onClick={onOpenSupport}
          >
            <HeartIcon />
            {t('支持作者')}
          </Button>
        </div>
      </CardContent>
    </Card>
  )
}
