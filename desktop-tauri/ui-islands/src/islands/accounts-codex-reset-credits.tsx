import * as React from 'react'
import {
  Badge, Button, Dialog, DialogBody, DialogContent, DialogDescription,
  DialogFooter, DialogHeader, DialogTitle, Empty, Spinner, cn,
} from '@ui'
import { t } from '../i18n'
import { api } from './plugins-shared'
import { displayNameOf, providerOf } from './accounts-domain'
import { errorMessage, formatTime, toast, type AccountRecord, type UsageEntry } from './accounts-shared'
import { applyBalances, refreshList } from './accounts-data'

type ResetCreditItem = {
  id: string
  status: string
  resetType?: string
  title?: string
  description?: string
  grantedAt?: string
  grantedAtMs?: number
  expiresAt?: string
  expiresAtMs?: number
  redeemedAt?: string
  redeemedAtMs?: number
  expired: boolean
  redeemable: boolean
}

type PendingRedeem = {
  redeemRequestId: string
  creditId: string
  createdAt: number
  expiresAtMs?: number
}

type ResetCreditsReport = {
  accountId: string
  availableCount: number
  totalCount: number
  soonestExpiresAt?: number | null
  recommendedCreditId?: string | null
  credits: ResetCreditItem[]
  pendingRedeem?: PendingRedeem | null
  fetchedAt: number
}

type ConsumeResponse = {
  ok: boolean
  code?: string
  message?: string
  creditId?: string
  clearedCooldowns?: number
  usageRefreshed?: boolean
  usage?: { results?: Array<{ id?: string; usage?: UsageEntry }> }
}

let activeAccount: AccountRecord | null = null
const listeners = new Set<() => void>()
const publish = () => listeners.forEach(fn => fn())

export function openCodexResetCreditsDialog(account: AccountRecord): void {
  activeAccount = account
  publish()
}

function closeCodexResetCreditsDialog(): void {
  if (!activeAccount) return
  activeAccount = null
  publish()
}

function formatRemaining(targetMs: number | null | undefined, nowMs: number): { text: string; urgent: boolean; expired: boolean } | null {
  if (!targetMs || !Number.isFinite(targetMs)) return null
  const diff = targetMs - nowMs
  if (diff <= 0) return { text: t('已过期'), urgent: false, expired: true }
  const hours = diff / 3600_000
  if (hours < 1) {
    const mins = Math.max(1, Math.ceil(diff / 60_000))
    return { text: t('{n} 分钟后过期', { n: mins }), urgent: true, expired: false }
  }
  if (hours < 48) {
    return { text: t('{n} 小时后过期', { n: Math.ceil(hours) }), urgent: true, expired: false }
  }
  const days = Math.floor(hours / 24)
  return { text: t('{n} 天后过期', { n: days }), urgent: days <= 3, expired: false }
}

function shortCreditId(id: string): string {
  if (id.length <= 22) return id
  return `${id.slice(0, 12)}…${id.slice(-6)}`
}

function statusBadge(item: ResetCreditItem) {
  if (item.redeemable) return <Badge variant='success' shape='tag'>{t('可用')}</Badge>
  if (item.status === 'redeemed') return <Badge variant='secondary' shape='tag'>{t('已使用')}</Badge>
  if (item.expired || item.status === 'expired') return <Badge variant='destructive' shape='tag'>{t('已过期')}</Badge>
  return <Badge variant='secondary' shape='tag'>{item.status || t('未知')}</Badge>
}

export function CodexResetCreditsBadge({ account, entry, now }: {
  account: AccountRecord
  entry: UsageEntry
  now: number
}) {
  if (providerOf(account) !== 'codex-subscription') return null
  if (!entry || typeof entry !== 'object' || Array.isArray(entry)) return null
  const data = entry as Record<string, unknown>
  const count = typeof data.resetCreditsAvailable === 'number' ? data.resetCreditsAvailable : 0
  if (count <= 0) return null
  const soonest = typeof data.resetCreditsSoonestExpiresAt === 'number'
    ? data.resetCreditsSoonestExpiresAt
    : null
  const remaining = formatRemaining(soonest, now)
  const urgent = Boolean(remaining && !remaining.expired && remaining.urgent)

  return (
    <button
      type='button'
      onClick={event => {
        event.stopPropagation()
        openCodexResetCreditsDialog(account)
      }}
      className={cn(
        'inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium transition-colors cursor-pointer',
        urgent
          ? 'border-warning-bd bg-warning-bg text-warning hover:opacity-90'
          : 'border-hairline bg-surface text-muted-foreground hover:border-border-strong hover:text-foreground',
      )}
      title={t('点击查看 Codex 重置卡明细与到期时间，或手动使用一张重置卡')}
    >
      <span>{t('重置卡 ×{n}', { n: count })}</span>
      {remaining && !remaining.expired ? (
        <span className={urgent ? 'font-semibold' : 'text-subtle'}>· {remaining.text}</span>
      ) : null}
    </button>
  )
}

export function CodexResetCreditsDialogHost() {
  const account = React.useSyncExternalStore(
    listener => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    () => activeAccount,
  )
  const [loading, setLoading] = React.useState(false)
  const [error, setError] = React.useState('')
  const [report, setReport] = React.useState<ResetCreditsReport | null>(null)
  const [confirmTarget, setConfirmTarget] = React.useState<ResetCreditItem | null>(null)
  const [consuming, setConsuming] = React.useState(false)

  const loadCredits = React.useCallback(async (acc: AccountRecord) => {
    setLoading(true)
    setError('')
    try {
      const data = await api<ResetCreditsReport>(
        'GET',
        `/api/accounts/${encodeURIComponent(acc.id)}/codex-reset-credits`,
        undefined,
        { retry: 'never' },
      )
      setReport(data)
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setLoading(false)
    }
  }, [])

  React.useEffect(() => {
    if (!account) {
      setReport(null)
      setError('')
      setConfirmTarget(null)
      setConsuming(false)
      return
    }
    void loadCredits(account)
  }, [account, loadCredits])

  if (!account) return null

  const now = Date.now()
  const recommended = report?.credits.find(c => c.id === report.recommendedCreditId && c.redeemable)
    || report?.credits.find(c => c.redeemable)
    || null
  const soonestInfo = formatRemaining(report?.soonestExpiresAt, now)

  const handleConfirmConsume = async () => {
    if (!confirmTarget || consuming) return
    setConsuming(true)
    try {
      const res = await api<ConsumeResponse>(
        'POST',
        `/api/accounts/${encodeURIComponent(account.id)}/codex-reset-credits/consume`,
        { creditId: confirmTarget.id, confirm: true },
        { retry: 'never' },
      )
      if (res.ok) {
        toast(res.message || t('重置卡已生效，已刷新额度并解除网关冷却'), 'ok')
        if (res.usage?.results && Array.isArray(res.usage.results)) {
          applyBalances(res.usage.results as Parameters<typeof applyBalances>[0])
        }
        void refreshList()
        setConfirmTarget(null)
        void loadCredits(account)
      } else {
        toast(res.message || t('重置卡未消耗'), 'warn')
        setConfirmTarget(null)
        void loadCredits(account)
      }
    } catch (err) {
      toast(t('使用重置卡失败：{message}', { message: errorMessage(err) }), 'err')
    } finally {
      setConsuming(false)
    }
  }

  return (
    <Dialog open={Boolean(account)} onOpenChange={open => { if (!open && !consuming) closeCodexResetCreditsDialog() }}>
      <DialogContent className='max-w-[540px]'>
        <DialogHeader>
          <DialogTitle>{t('Codex 重置卡 · {name}', { name: displayNameOf(account) || account.id })}</DialogTitle>
          <DialogDescription>
            {t('重置卡仅支持手动点击使用，兑换成功后会自动刷新额度并解除网关限额冷却。')}
          </DialogDescription>
        </DialogHeader>

        <DialogBody className='max-h-[60vh] overflow-y-auto space-y-3'>
          {loading && !report ? (
            <div className='flex items-center justify-center gap-2 py-8 text-sm text-muted-foreground'>
              <Spinner className='size-4' />
              <span>{t('正在读取重置卡明细…')}</span>
            </div>
          ) : error ? (
            <div className='rounded-lg border border-destructive-bd bg-destructive-bg/40 p-3 text-sm text-destructive'>
              {error}
            </div>
          ) : report ? (
            <>
              <div className='flex flex-wrap items-center justify-between gap-2 rounded-lg border border-hairline bg-surface px-3 py-2 text-xs'>
                <div className='flex items-center gap-2'>
                  <span className='font-medium text-foreground'>
                    {t('当前可用：{n} 张', { n: report.availableCount })}
                  </span>
                  {soonestInfo && !soonestInfo.expired ? (
                    <Badge variant={soonestInfo.urgent ? 'warning' : 'secondary'} shape='tag'>
                      {t('最快到期：{text}', { text: soonestInfo.text })}
                    </Badge>
                  ) : null}
                </div>
                <Button variant='ghost' size='xs' disabled={loading || consuming} onClick={() => void loadCredits(account)}>
                  {loading ? <Spinner className='size-3' /> : t('刷新')}
                </Button>
              </div>

              {report.pendingRedeem ? (
                <div className='rounded-lg border border-warning-bd bg-warning-bg/50 px-3 py-2 text-xs text-warning'>
                  {t('检测到上次兑换（{id}）尚未收到明确回执，再次提交将自动复用同一幂等请求号，防止重复扣卡。', {
                    id: shortCreditId(report.pendingRedeem.creditId),
                  })}
                </div>
              ) : null}

              {confirmTarget ? (
                <div className='rounded-lg border border-warning-bd bg-warning-bg/40 p-3 space-y-2'>
                  <div className='text-sm font-medium text-foreground'>{t('确认消耗这张重置卡？')}</div>
                  <div className='text-xs text-muted-foreground space-y-1'>
                    <div>{t('卡片编号：')}<span className='font-mono text-foreground'>{confirmTarget.id}</span></div>
                    <div>
                      {t('到期时间：')}
                      <span className='text-foreground'>
                        {confirmTarget.expiresAtMs ? formatTime(confirmTarget.expiresAtMs) : t('无固定到期时间')}
                      </span>
                    </div>
                  </div>
                  <div className='flex items-center justify-end gap-2 pt-1'>
                    <Button variant='outline' size='xs' disabled={consuming} onClick={() => setConfirmTarget(null)}>
                      {t('取消')}
                    </Button>
                    <Button variant='default' size='xs' disabled={consuming} onClick={() => void handleConfirmConsume()}>
                      {consuming ? <Spinner className='size-3' /> : null}
                      <span>{t('确认使用')}</span>
                    </Button>
                  </div>
                </div>
              ) : null}

              {report.credits.length === 0 ? (
                <Empty className='py-6'>{t('当前账号暂无重置卡记录')}</Empty>
              ) : (
                <div className='space-y-2'>
                  {report.credits.map(item => {
                    const rem = formatRemaining(item.expiresAtMs, now)
                    const isRec = item.id === recommended?.id && item.redeemable
                    return (
                      <div
                        key={item.id}
                        className={cn(
                          'flex items-start justify-between gap-3 rounded-lg border px-3 py-2.5 text-xs',
                          isRec ? 'border-border-strong bg-surface' : 'border-hairline bg-background',
                        )}
                      >
                        <div className='min-w-0 space-y-1'>
                          <div className='flex flex-wrap items-center gap-1.5'>
                            {statusBadge(item)}
                            {isRec ? <Badge variant='info' shape='tag'>{t('推荐优先')}</Badge> : null}
                            <span className='font-mono text-foreground' title={item.id}>
                              {shortCreditId(item.id)}
                            </span>
                          </div>
                          {item.title || item.description ? (
                            <div className='text-muted-foreground'>{item.title || item.description}</div>
                          ) : null}
                          <div className='flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[11px] text-subtle'>
                            {item.grantedAtMs ? <span>{t('发放：{time}', { time: formatTime(item.grantedAtMs) })}</span> : null}
                            {item.expiresAtMs ? (
                              <span className={rem?.urgent && item.redeemable ? 'text-warning font-medium' : undefined}>
                                {t('到期：{time}', { time: formatTime(item.expiresAtMs) })}
                                {rem && item.redeemable ? `（${rem.text}）` : ''}
                              </span>
                            ) : (
                              <span>{t('到期：无固定期限')}</span>
                            )}
                            {item.redeemedAtMs ? <span>{t('使用于：{time}', { time: formatTime(item.redeemedAtMs) })}</span> : null}
                          </div>
                        </div>
                        {item.redeemable ? (
                          <Button
                            variant={isRec ? 'default' : 'outline'}
                            size='xs'
                            disabled={consuming}
                            onClick={() => setConfirmTarget(item)}
                          >
                            {t('使用')}
                          </Button>
                        ) : null}
                      </div>
                    )
                  })}
                </div>
              )}
            </>
          ) : null}
        </DialogBody>

        <DialogFooter>
          <Button variant='outline' size='sm' disabled={consuming} onClick={closeCodexResetCreditsDialog}>
            {t('关闭')}
          </Button>
          {recommended && !confirmTarget ? (
            <Button variant='default' size='sm' disabled={loading || consuming} onClick={() => setConfirmTarget(recommended)}>
              {t('使用最快到期重置卡')}
            </Button>
          ) : null}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
