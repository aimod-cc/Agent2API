import * as React from 'react'
import { Alert, AlertDescription, AlertTitle, Badge, Button, Checkbox, Empty, Spinner } from '@ui'
import { t } from '../i18n'
import { AddFoot } from './add-account-kit'
import { accountRequest, closeAddModals, describeError, shared, toast } from './add-account-bridge'
import { readProxyDraft, type ProxyDraft } from './accounts-proxy-form'
import {
  formatBatchImportToast,
  isProviderFirstAccount,
  type BatchImportFailure,
  type BatchImportOutcome,
} from './add-dynamic-batch'
import { accountImportNotice } from '../../../ui-shared/account-import-result'

type ZcodeSwitchScanItem = {
  id: string
  name: string
  provider: string
  providerLabel: string
  userId?: string
  email?: string
  hasJwt?: boolean
  hasCodingKey?: boolean
  hasOauth?: boolean
  jwtExpired?: boolean
  alreadyImported?: boolean
  importable: boolean
  reason?: string
}

type ZcodeSwitchScanResponse = {
  available: boolean
  path?: string
  reason?: string
  total?: number
  otherProviderCount?: number
  accounts: ZcodeSwitchScanItem[]
}

export function ZcodeSwitchImportPanel({
  provider,
  label,
  active,
  disabled,
  footerHost,
  proxyDraft,
  readSettingsPayload,
  onSelectPane,
  onBusyChange,
  onResetSettings,
}: {
  provider: string
  label: string
  active: boolean
  disabled?: boolean
  footerHost: HTMLElement | null
  proxyDraft: ProxyDraft
  readSettingsPayload: () => { payload: Record<string, unknown> } | { error: string; pane: 'basic' | 'forwarding' | 'query' | 'limiter' | 'network' }
  onSelectPane: (pane: 'basic' | 'forwarding' | 'query' | 'limiter' | 'network') => void
  onBusyChange: (busy: boolean) => void
  onResetSettings: () => void
}): React.ReactElement | null {
  const [loading, setLoading] = React.useState(false)
  const [scan, setScan] = React.useState<ZcodeSwitchScanResponse | null>(null)
  const [checked, setChecked] = React.useState<Set<string>>(() => new Set())
  const [importing, setImporting] = React.useState(false)
  const [error, setError] = React.useState('')
  const [failures, setFailures] = React.useState<BatchImportFailure[]>([])
  const alive = React.useRef(true)

  React.useEffect(() => {
    alive.current = true
    return () => { alive.current = false }
  }, [])

  const runScan = React.useCallback(async () => {
    setLoading(true)
    setError('')
    setFailures([])
    try {
      const data = await accountRequest(
        'GET',
        `/api/import/zcode-switch?provider=${encodeURIComponent(provider)}`,
      ) as ZcodeSwitchScanResponse
      if (!alive.current) return
      const next: ZcodeSwitchScanResponse = {
        available: Boolean(data?.available),
        path: data?.path,
        reason: data?.reason,
        total: data?.total,
        otherProviderCount: data?.otherProviderCount,
        accounts: Array.isArray(data?.accounts) ? data.accounts : [],
      }
      setScan(next)
      setChecked(new Set(next.accounts.filter(item => item.importable).map(item => item.id)))
    } catch (cause) {
      if (!alive.current) return
      setScan({ available: false, reason: describeError(cause), accounts: [] })
      setChecked(new Set())
    } finally {
      if (alive.current) setLoading(false)
    }
  }, [provider])

  React.useEffect(() => {
    if (active) void runScan()
  }, [active, runScan])

  if (!active) return null

  const accounts = scan?.accounts || []
  const importable = accounts.filter(item => item.importable)
  const selectedIds = importable.filter(item => checked.has(item.id)).map(item => item.id)
  const allSelected = importable.length > 0 && selectedIds.length === importable.length
  const busy = Boolean(disabled || loading || importing)
  const otherEditionLabel = provider === 'zcode-intl' ? t('ZCode 国内版') : t('ZCode 国际版')

  function toggleOne(id: string): void {
    setChecked(prev => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  function toggleAll(): void {
    if (allSelected) setChecked(new Set())
    else setChecked(new Set(importable.map(item => item.id)))
  }

  async function handleImport(): Promise<void> {
    if (!selectedIds.length || busy) return
    setError('')
    setFailures([])
    let proxyPayload
    try {
      proxyPayload = readProxyDraft(proxyDraft)
    } catch (cause) {
      onSelectPane('network')
      setError(describeError(cause))
      return
    }
    if (proxyPayload && 'source' in proxyPayload && proxyPayload.source === 'rotate') {
      onSelectPane('network')
      setError(t('登录代理不支持轮询出网，请选择一条已保存的代理'))
      return
    }
    const settingsResult = readSettingsPayload()
    if ('error' in settingsResult) {
      onSelectPane(settingsResult.pane)
      setError(settingsResult.error)
      return
    }
    const wasFirstAccount = isProviderFirstAccount(provider)
    setImporting(true)
    onBusyChange(true)
    try {
      const raw = await accountRequest('POST', '/api/import/zcode-switch', {
        provider,
        ids: selectedIds,
        proxy: proxyPayload,
        ...settingsResult.payload,
      }) as Record<string, unknown>
      if (!alive.current) return
      const errors = Array.isArray(raw?.errors) ? raw.errors : []
      const failureList: BatchImportFailure[] = errors
        .filter((entry): entry is Record<string, unknown> => Boolean(entry && typeof entry === 'object'))
        .map(entry => ({
          label: typeof entry.id === 'string' && entry.id.trim() ? entry.id.trim() : t('未知账号'),
          reason: typeof entry.message === 'string' && entry.message.trim() ? entry.message.trim() : t('导入失败'),
        }))
      const notice = accountImportNotice(raw)
      const outcome: BatchImportOutcome = {
        added: Number(raw?.added) || 0,
        updated: Number(raw?.updated) || 0,
        skipped: Number(raw?.skipped) || 0,
        otherProviderSkipped: Number(raw?.otherProviderSkipped) || 0,
        failed: Number(raw?.failed) || 0,
        failures: failureList,
        failedUploadIds: new Set(),
        notices: notice ? [notice.text] : [],
        hasWarning: Boolean(notice?.warning),
      }
      const summary = formatBatchImportToast(label, outcome)
      if (outcome.added + outcome.updated > 0) {
        await shared().wbApp?.refresh?.()
        toast(summary.message, summary.tone)
        if (outcome.failed === 0) {
          onResetSettings()
          closeAddModals()
          if (wasFirstAccount) {
            shared().wbModelsFetchModal?.open?.({
              providerId: provider,
              custom: false,
              name: label || provider,
              autoFetch: true,
              onRefreshed: () => { void shared().wbModelsPanel?.load?.({ force: true }) },
            })
          }
          return
        }
        setFailures(failureList)
        void runScan()
        return
      }
      if (failureList.length === 1) {
        setError(`${failureList[0].label}：${failureList[0].reason}`)
      } else if (failureList.length > 1) {
        setFailures(failureList)
      } else {
        setError(summary.message)
      }
    } catch (cause) {
      if (alive.current) setError(describeError(cause))
    } finally {
      onBusyChange(false)
      if (alive.current) setImporting(false)
    }
  }

  return (
    <section className='plugin-login-content'>
      {loading ? (
        <p role='status' className='flex items-center gap-2 text-sm text-muted-foreground'>
          <Spinner />
          {t('正在扫描本机 zcode-switch 账号…')}
        </p>
      ) : !scan || !scan.available ? (
        <Empty className='py-6'>
          <p className='text-sm text-muted-foreground mb-3'>
            {scan?.reason || t('未能读取本机 zcode-switch 账号目录')}
          </p>
          <Button type='button' variant='outline' size='sm' disabled={busy} onClick={() => void runScan()}>
            {t('重新扫描')}
          </Button>
        </Empty>
      ) : accounts.length === 0 ? (
        <Empty className='py-6'>
          <p className='text-sm text-muted-foreground mb-2'>
            {scan.otherProviderCount
              ? t('zcode-switch 里没有属于当前版本的账号（另有 {n} 个「{other}」账号）', {
                  n: scan.otherProviderCount,
                  other: otherEditionLabel,
                })
              : t('本机 zcode-switch 目录里暂无可导入的账号')}
          </p>
          <Button type='button' variant='outline' size='sm' disabled={busy} onClick={() => void runScan()}>
            {t('重新扫描')}
          </Button>
        </Empty>
      ) : (
        <div className='flex flex-col gap-3'>
          <div className='flex items-center justify-between gap-2 text-xs text-muted-foreground'>
            <span>
              {t('在 zcode-switch 中找到 {total} 个账号，其中 {ready} 个可导入', {
                total: accounts.length,
                ready: importable.length,
              })}
              {scan.otherProviderCount
                ? t('（另有 {n} 个「{other}」账号）', { n: scan.otherProviderCount, other: otherEditionLabel })
                : ''}
            </span>
            <div className='flex items-center gap-1'>
              {importable.length > 1 ? (
                <Button type='button' variant='ghost' size='xs' disabled={busy} onClick={toggleAll}>
                  {allSelected ? t('取消全选') : t('全选')}
                </Button>
              ) : null}
              <Button type='button' variant='ghost' size='xs' disabled={busy} onClick={() => void runScan()}>
                {t('重新扫描')}
              </Button>
            </div>
          </div>

          <div className='flex flex-col gap-1.5 max-h-[260px] overflow-y-auto pr-1'>
            {accounts.map(item => {
              const isChecked = checked.has(item.id)
              const subtitle = !item.importable
                ? (item.reason || t('不可导入'))
                : [item.email, item.userId ? `ID ${item.userId}` : ''].filter(Boolean).join(' · ')
              return (
                <div
                  key={item.id}
                  className={`flex items-start gap-2.5 rounded-md border px-3 py-2 text-sm transition-colors${
                    item.importable ? ' cursor-pointer hover:bg-muted/40' : ' opacity-60'
                  }`}
                  onClick={() => { if (item.importable && !busy) toggleOne(item.id) }}
                >
                  <div className='pt-0.5'>
                    <Checkbox
                      checked={item.importable && isChecked}
                      disabled={!item.importable || busy}
                      aria-label={item.name || item.id}
                      onClick={event => event.stopPropagation()}
                      onCheckedChange={() => { if (item.importable && !busy) toggleOne(item.id) }}
                    />
                  </div>
                  <div className='min-w-0 flex-1'>
                    <div className='flex flex-wrap items-center gap-1.5'>
                      <span className='font-medium truncate'>{item.name || item.id}</span>
                      {item.hasCodingKey ? <Badge variant='outline' shape='tag'>{t('编码套餐')}</Badge> : null}
                      {item.hasJwt ? (
                        <Badge variant={item.jwtExpired ? 'warning' : 'outline'} shape='tag'>
                          {item.jwtExpired ? t('套餐 JWT 已过期') : t('套餐池')}
                        </Badge>
                      ) : null}
                      {!item.hasCodingKey && !item.hasJwt && item.hasOauth ? (
                        <Badge variant='outline' shape='tag'>{t('自动换取编码密钥')}</Badge>
                      ) : null}
                      {item.alreadyImported ? (
                        <Badge variant='secondary' shape='tag'>{t('已存在 · 将更新')}</Badge>
                      ) : null}
                    </div>
                    {subtitle ? (
                      <div className='text-xs text-muted-foreground truncate mt-0.5'>{subtitle}</div>
                    ) : null}
                  </div>
                </div>
              )
            })}
          </div>
        </div>
      )}

      {error ? (
        <Alert variant='destructive'>
          <AlertTitle>{t('导入失败')}</AlertTitle>
          <AlertDescription className='whitespace-pre-wrap break-words'>{error}</AlertDescription>
        </Alert>
      ) : null}

      {failures.length ? (
        <Alert variant='destructive'>
          <AlertTitle>{t('部分项目导入失败（{count}）', { count: failures.length })}</AlertTitle>
          <AlertDescription>
            <ul className='plugin-credential-failures'>
              {failures.slice(0, 6).map((item, idx) => (
                <li key={`${item.label}:${idx}`}>{item.label}：{item.reason}</li>
              ))}
            </ul>
            {failures.length > 6 ? (
              <p className='mt-1 text-xs'>{t('其余 {n} 项失败未展开', { n: failures.length - 6 })}</p>
            ) : null}
          </AlertDescription>
        </Alert>
      ) : null}

      <AddFoot host={footerHost} active={active}>
        <Button disabled={busy || !selectedIds.length} onClick={() => void handleImport()}>
          {importing ? <Spinner /> : null}
          {importing
            ? t('导入中…')
            : selectedIds.length
              ? t('批量导入 {count} 个账号', { count: selectedIds.length })
              : t('导入所选')}
        </Button>
      </AddFoot>
    </section>
  )
}
