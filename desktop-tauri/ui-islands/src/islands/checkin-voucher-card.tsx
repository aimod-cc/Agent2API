import * as React from 'react'
import { Badge, Button, Spinner, toastManager } from '@ui'
import { useImageFallback } from '../../../ui-shared/use-image-fallback'
import { openExternal } from './update-shared'
import { t } from '../i18n'

type VoucherCampaign = {
  id: string
  sponsorName: string
  headline: string
  description: string
  inviteUrl: string
  imageUrl: string
  imageDarkUrl: string
  revision: number
}

type ClaimedRecord = {
  code: string
  inviteUrl: string
  claimedAt: number
}

type ActiveVoucherPayload = {
  active?: boolean
  campaign?: VoucherCampaign
  claimed?: ClaimedRecord | null
}

type ClaimVoucherPayload = {
  claimed?: boolean
  alreadyClaimed?: boolean
  soldOut?: boolean
  code?: string
  campaignId?: string
  inviteUrl?: string
  message?: string
}

type VoucherBridge = {
  getActiveVoucher?: () => Promise<unknown>
  claimVoucher?: (campaignId: string) => Promise<unknown>
}

const DISMISS_STORAGE_PREFIX = 'wb:voucher:dismissed:'

function bridge(): VoucherBridge | undefined {
  return (window as unknown as { workbuddyDesktop?: VoucherBridge }).workbuddyDesktop
}

function dismissKey(campaignId: string): string {
  return `${DISMISS_STORAGE_PREFIX}${campaignId}`
}

function isDismissed(campaignId: string): boolean {
  try {
    return localStorage.getItem(dismissKey(campaignId)) === '1'
  } catch {
    return false
  }
}

function markDismissed(campaignId: string): void {
  try {
    localStorage.setItem(dismissKey(campaignId), '1')
  } catch {
    // 忽略隐私模式或存储受限
  }
}

function safeHttps(value: string): boolean {
  try {
    const url = new URL(value)
    return url.protocol === 'https:' && !url.username && !url.password
  } catch {
    return false
  }
}

function safeImage(value: string): string {
  const trimmed = (value || '').trim()
  if (!trimmed) return ''
  if (/^assets\/(?:[\w-]+\/)*[\w-]+\.(?:png|jpg|jpeg|webp)$/.test(trimmed)) return trimmed
  try {
    const url = new URL(trimmed)
    if (url.search || url.hash) return ''
    if (url.origin === 'https://agent2api.dev' && /^\/(?:ad-assets\/[\w-]+\.(?:png|jpg|jpeg|webp)|api\/media\/[a-f0-9-]+\.(?:png|jpg|webp))$/.test(url.pathname)) {
      return trimmed
    }
    if (url.origin === 'https://cdn.agent2api.dev' && /^\/advertisements\/[\w-]+\.(?:png|jpg|jpeg|webp)$/.test(url.pathname)) {
      return trimmed
    }
  } catch {
    return ''
  }
  return ''
}

function GiftSvg() {
  return (
    <svg width='14' height='14' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <rect x='3' y='8' width='18' height='4' rx='1' />
      <path d='M12 8v13' />
      <path d='M19 12v7a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2v-7' />
      <path d='M7.5 8a2.5 2.5 0 0 1 0-5A4.8 8 0 0 1 12 8a4.8 8 0 0 1 4.5-5 2.5 2.5 0 0 1 0 5' />
    </svg>
  )
}

function CopySvg() {
  return (
    <svg width='12' height='12' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <rect x='9' y='9' width='13' height='13' rx='2' />
      <path d='M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1' />
    </svg>
  )
}

function CheckSvg() {
  return (
    <svg width='12' height='12' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='2.2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M20 6 9 17l-5-5' />
    </svg>
  )
}

function ExternalSvg() {
  return (
    <svg width='12' height='12' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M15 3h6v6' />
      <path d='M10 14 21 3' />
      <path d='M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6' />
    </svg>
  )
}

function CloseSvg() {
  return (
    <svg width='13' height='13' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M18 6 6 18M6 6l12 12' />
    </svg>
  )
}

function VoucherLogo({ campaign }: { campaign: VoucherCampaign }) {
  const light = useImageFallback(safeImage(campaign.imageUrl))
  const dark = useImageFallback(safeImage(campaign.imageDarkUrl), safeImage(campaign.imageUrl))
  if (!light.src && !dark.src) {
    return (
      <span className='ck-voucher-logo-fallback' aria-hidden='true'>
        <GiftSvg />
      </span>
    )
  }
  return (
    <picture className='ck-voucher-logo'>
      {light.src ? <img className='ck-voucher-logo-img ck-voucher-logo-light' src={light.src} alt='' referrerPolicy='no-referrer' onError={light.onError} /> : null}
      {dark.src ? <img className='ck-voucher-logo-img ck-voucher-logo-dark' src={dark.src} alt='' referrerPolicy='no-referrer' onError={dark.onError} /> : null}
    </picture>
  )
}

/**
 * 签到中心右下角福利兑换码浮卡：
 * - 默认不展示，仅联网拉取到官网有效活动且有库存时展示
 * - 领取时向官网实时请求分配并扣减库存；若已领完则自动隐藏
 */
export function CheckinVoucherCard(): React.ReactElement | null {
  const [campaign, setCampaign] = React.useState<VoucherCampaign | null>(null)
  const [claimed, setClaimed] = React.useState<ClaimedRecord | null>(null)
  const [dismissed, setDismissed] = React.useState(false)
  const [claiming, setClaiming] = React.useState(false)
  const [copied, setCopied] = React.useState(false)

  React.useEffect(() => {
    let alive = true
    const load = async () => {
      const read = bridge()?.getActiveVoucher
      if (!read) return
      try {
        const res = (await read()) as ActiveVoucherPayload | null
        if (!alive || !res || !res.active || !res.campaign?.id || !safeHttps(res.campaign.inviteUrl)) {
          if (alive) setCampaign(null)
          return
        }
        if (isDismissed(res.campaign.id)) {
          if (alive) setDismissed(true)
          return
        }
        setDismissed(false)
        setCampaign(res.campaign)
        setClaimed(res.claimed && res.claimed.code ? res.claimed : null)
      } catch {
        // 离线或拉取失败时保持隐藏，避免误导用户
      }
    }
    void load()
    const onSession = () => { void load() }
    window.addEventListener('wb:management-session-changed', onSession)
    return () => {
      alive = false
      window.removeEventListener('wb:management-session-changed', onSession)
    }
  }, [])

  if (!campaign || dismissed) return null

  const handleClose = () => {
    markDismissed(campaign.id)
    setDismissed(true)
  }

  const handleClaim = async () => {
    if (claiming) return
    const runClaim = bridge()?.claimVoucher
    if (!runClaim) return
    setClaiming(true)
    try {
      const res = (await runClaim(campaign.id)) as ClaimVoucherPayload | null
      if (res?.claimed && res.code) {
        setClaimed({
          code: res.code,
          inviteUrl: res.inviteUrl && safeHttps(res.inviteUrl) ? res.inviteUrl : campaign.inviteUrl,
          claimedAt: Date.now(),
        })
        toastManager.add({ title: t('兑换码已领取'), type: 'success', timeout: 2400 })
      } else if (res?.soldOut) {
        toastManager.add({ title: res.message || t('当前兑换码已领完'), type: 'info', timeout: 2400 })
        setCampaign(null)
      } else {
        toastManager.add({ title: res?.message || t('领取失败，请稍后再试'), type: 'error', timeout: 2600 })
      }
    } catch (err) {
      const msg = err instanceof Error && err.message ? err.message : t('领取失败，请检查网络后重试')
      toastManager.add({ title: msg, type: 'error', timeout: 2800 })
    } finally {
      setClaiming(false)
    }
  }

  const handleCopy = async () => {
    if (!claimed?.code) return
    try {
      await navigator.clipboard.writeText(claimed.code)
      setCopied(true)
      toastManager.add({ title: t('已复制兑换码'), type: 'success', timeout: 2000 })
      window.setTimeout(() => setCopied(false), 1800)
    } catch {
      toastManager.add({ title: t('复制失败，请手动选中复制'), type: 'warning', timeout: 2200 })
    }
  }

  const handleRedeem = () => {
    const target = claimed?.inviteUrl && safeHttps(claimed.inviteUrl) ? claimed.inviteUrl : campaign.inviteUrl
    if (safeHttps(target)) void openExternal(target)
  }

  return (
    <aside className='ck-voucher-card' aria-label={campaign.sponsorName}>
      <div className='ck-voucher-head'>
        <div className='ck-voucher-brand'>
          <VoucherLogo campaign={campaign} />
          <span className='ck-voucher-name'>{campaign.sponsorName}</span>
          <Badge variant='outline' shape='tag' className='ck-voucher-tag'>{t('合作福利')}</Badge>
        </div>
        <Button variant='ghost' size='icon' className='ck-voucher-close' aria-label={t('关闭')} onClick={handleClose}>
          <CloseSvg />
        </Button>
      </div>

      <div className='ck-voucher-title'>{campaign.headline}</div>

      {claimed?.code ? (
        <>
          <div className='ck-voucher-code-box'>
            <div className='ck-voucher-code-head'>
              <span>{t('你的专属兑换码')}</span>
              <button type='button' className='ck-voucher-copy' onClick={() => void handleCopy()}>
                {copied ? <CheckSvg /> : <CopySvg />}
                <span>{copied ? t('已复制') : t('复制')}</span>
              </button>
            </div>
            <div className='ck-voucher-code' onClick={() => void handleCopy()} title={t('点击复制')}>
              <code>{claimed.code}</code>
            </div>
          </div>
          <div className='ck-voucher-actions'>
            <Button variant='default' size='xs' className='flex-1' onClick={handleRedeem}>
              <span>{t('去兑换')}</span>
              <ExternalSvg />
            </Button>
            <Button variant='ghost' size='xs' onClick={handleClose}>
              {t('收起')}
            </Button>
          </div>
        </>
      ) : (
        <>
          {campaign.description ? <p className='ck-voucher-desc'>{campaign.description}</p> : null}
          <div className='ck-voucher-actions'>
            <Button variant='default' size='xs' className='flex-1' disabled={claiming} onClick={() => void handleClaim()}>
              {claiming ? (
                <>
                  <Spinner className='size-3' />
                  <span>{t('领取中…')}</span>
                </>
              ) : (
                <>
                  <GiftSvg />
                  <span>{t('立即领取兑换码')}</span>
                </>
              )}
            </Button>
            <Button variant='ghost' size='xs' onClick={handleClose}>
              {t('不再提醒')}
            </Button>
          </div>
        </>
      )}
    </aside>
  )
}
