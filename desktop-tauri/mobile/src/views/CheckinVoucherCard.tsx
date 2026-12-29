import { useEffect, useState } from 'react'
import { claimVoucher } from '../core/api'
import { copyText } from '../core/format'
import { t } from '../core/i18n'
import {
  getCachedCheckinVoucher,
  isCheckinVoucherFresh,
  loadCachedCheckinVoucher,
  updateCachedCheckinVoucher,
} from '../core/page-cache'
import { openExternalUrl } from '../core/servers'
import { store } from '../core/store'
import {
  buildPartnerVoucherItems,
  isSafeVoucherHttps,
  isVoucherDismissed,
  markVoucherDismissed,
  safeVoucherImage,
  type ActiveVoucherPayload,
  type PartnerVoucherItem,
} from '../../../ui-shared/checkin-voucher'
import { useImageFallback } from '../../../ui-shared/use-image-fallback'
import '../ui/voucher-card.css'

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
    <svg width='14' height='14' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M18 6 6 18M6 6l12 12' />
    </svg>
  )
}

function VoucherLogo({ item }: { item: PartnerVoucherItem }) {
  const light = useImageFallback(safeVoucherImage(item.imageUrl))
  const dark = useImageFallback(safeVoucherImage(item.imageDarkUrl), safeVoucherImage(item.imageUrl))
  if (!light.src && !dark.src) {
    return (
      <span className='fc-voucher-logo-fallback' aria-hidden='true'>
        <GiftSvg />
      </span>
    )
  }
  return (
    <picture className='fc-voucher-logo'>
      {light.src ? <img className='fc-voucher-logo-img fc-voucher-logo-light' src={light.src} alt='' referrerPolicy='no-referrer' onError={light.onError} /> : null}
      {dark.src ? <img className='fc-voucher-logo-img fc-voucher-logo-dark' src={dark.src} alt='' referrerPolicy='no-referrer' onError={dark.onError} /> : null}
    </picture>
  )
}

export function CheckinVoucherCard({
  refreshNonce = 0,
  inBenefits = false,
}: {
  refreshNonce?: number
  inBenefits?: boolean
}) {
  const [payload, setPayload] = useState<ActiveVoucherPayload | null>(
    () => getCachedCheckinVoucher() ?? null,
  )
  const [dismissedId, setDismissedId] = useState(() => {
    const cached = getCachedCheckinVoucher()
    const cid = cached?.active && cached.campaign?.id ? cached.campaign.id : ''
    return cid && isVoucherDismissed(cid) ? cid : ''
  })
  const [claimingId, setClaimingId] = useState('')
  const [copiedId, setCopiedId] = useState('')

  useEffect(() => {
    let alive = true
    const load = async (force = false) => {
      if (!force && isCheckinVoucherFresh()) {
        const cached = getCachedCheckinVoucher() ?? null
        setPayload(cached)
        const cid = cached?.active && cached.campaign?.id ? cached.campaign.id : ''
        setDismissedId(cid && isVoucherDismissed(cid) ? cid : '')
        return
      }
      try {
        const res = await loadCachedCheckinVoucher({ force })
        if (!alive) return
        setPayload(res)
        const cid = res?.active && res.campaign?.id ? res.campaign.id : ''
        setDismissedId(cid && isVoucherDismissed(cid) ? cid : '')
      } catch {
        // 离线或拉取失败时保留已有本地记录，避免干扰签到流程
      }
    }
    void load(refreshNonce > 0)
    const onSession = () => { void load(true) }
    window.addEventListener('wb:management-session-changed', onSession)
    return () => {
      alive = false
      window.removeEventListener('wb:management-session-changed', onSession)
    }
  }, [refreshNonce])

  const allItems = buildPartnerVoucherItems(payload)
  const visibleItems = inBenefits
    ? allItems
    : allItems.filter(item => item.active && item.id !== dismissedId && !isVoucherDismissed(item.id))

  if (visibleItems.length === 0) return null

  const handleClose = (item: PartnerVoucherItem) => {
    markVoucherDismissed(item.id)
    setDismissedId(item.id)
    store.toast(
      item.claimed?.code
        ? t('已收起，可在「福利与任务」随时复制兑换码')
        : t('已收起，可在「福利与任务」随时领取'),
      'info',
    )
  }

  const handleClaim = async (item: PartnerVoucherItem) => {
    if (claimingId) return
    setClaimingId(item.id)
    try {
      const res = await claimVoucher(item.id)
      if (res?.claimed && res.code) {
        const inviteUrl = res.inviteUrl && isSafeVoucherHttps(res.inviteUrl) ? res.inviteUrl : item.inviteUrl
        const record = {
          campaignId: item.id,
          code: res.code,
          inviteUrl,
          claimedAt: typeof res.claimedAt === 'number' && res.claimedAt > 0 ? res.claimedAt : Date.now(),
          sponsorName: item.sponsorName,
          headline: item.headline,
          description: item.description,
          imageUrl: item.imageUrl,
          imageDarkUrl: item.imageDarkUrl,
        }
        setPayload(prev => {
          const prevHistory = (prev?.history ?? []).filter(entry => entry.campaignId !== item.id)
          const next: ActiveVoucherPayload = {
            ...(prev ?? {}),
            active: Boolean(prev?.active),
            campaign: prev?.campaign,
            claimed: prev?.campaign?.id === item.id ? record : prev?.claimed ?? null,
            history: [record, ...prevHistory],
          }
          updateCachedCheckinVoucher(next)
          return next
        })
        store.toast(t('兑换码已领取'), 'success')
      } else if (res?.soldOut) {
        store.toast(res.message || t('当前兑换码已领完'), 'info')
        setPayload(prev => {
          const next: ActiveVoucherPayload = { active: false, history: prev?.history ?? [] }
          updateCachedCheckinVoucher(next)
          return next
        })
      } else {
        store.toast(res?.message || t('领取失败，请稍后再试'), 'danger')
      }
    } catch (err) {
      const msg = err instanceof Error && err.message ? err.message : t('领取失败，请检查网络后重试')
      store.toast(msg, 'danger')
    } finally {
      setClaimingId('')
    }
  }

  const handleCopy = async (item: PartnerVoucherItem) => {
    if (!item.claimed?.code) return
    const ok = await copyText(item.claimed.code)
    if (ok) {
      setCopiedId(item.id)
      store.toast(t('已复制兑换码'), 'success')
      window.setTimeout(() => setCopiedId(curr => (curr === item.id ? '' : curr)), 1800)
    } else {
      store.toast(t('复制失败，请手动选中复制'), 'info')
    }
  }

  const handleRedeem = (item: PartnerVoucherItem) => {
    const target = item.claimed?.inviteUrl && isSafeVoucherHttps(item.claimed.inviteUrl)
      ? item.claimed.inviteUrl
      : item.inviteUrl
    if (isSafeVoucherHttps(target)) void openExternalUrl(target)
  }

  return (
    <>
      {visibleItems.map(item => {
        const claimed = item.claimed
        const claiming = claimingId === item.id
        const copied = copiedId === item.id
        const redeemUrl = claimed?.inviteUrl && isSafeVoucherHttps(claimed.inviteUrl)
          ? claimed.inviteUrl
          : isSafeVoucherHttps(item.inviteUrl) ? item.inviteUrl : ''
        return (
          <aside key={item.id} className='fc-voucher-card' aria-label={item.sponsorName}>
            <div className='fc-voucher-head'>
              <div className='fc-voucher-brand'>
                <VoucherLogo item={item} />
                <span className='fc-voucher-name'>{item.sponsorName}</span>
                <span className='fc-voucher-tag'>{t('合作福利')}</span>
              </div>
              {!inBenefits ? (
                <button
                  type='button'
                  className='fc-voucher-close'
                  aria-label={t('关闭')}
                  onClick={() => handleClose(item)}
                >
                  <CloseSvg />
                </button>
              ) : null}
            </div>

            <div className='fc-voucher-title'>{item.headline}</div>

            {claimed?.code ? (
              <>
                <div className='fc-voucher-code-box'>
                  <div className='fc-voucher-code-head'>
                    <span>{t('你的专属兑换码')}</span>
                    <button type='button' className='fc-voucher-copy' onClick={() => void handleCopy(item)}>
                      {copied ? <CheckSvg /> : <CopySvg />}
                      <span>{copied ? t('已复制') : t('复制')}</span>
                    </button>
                  </div>
                  <div className='fc-voucher-code fc-mono' onClick={() => void handleCopy(item)} title={t('点击复制')}>
                    <code>{claimed.code}</code>
                  </div>
                </div>
                <div className='fc-voucher-actions'>
                  {redeemUrl ? (
                    <button type='button' className='fc-btn is-primary is-sm is-pill fc-voucher-primary' onClick={() => handleRedeem(item)}>
                      <span>{t('去兑换')}</span>
                      <ExternalSvg />
                    </button>
                  ) : null}
                  {!inBenefits ? (
                    <button type='button' className='fc-btn is-sm is-pill' onClick={() => handleClose(item)}>
                      {t('收起')}
                    </button>
                  ) : null}
                </div>
              </>
            ) : (
              <>
                {item.description ? <p className='fc-voucher-desc'>{item.description}</p> : null}
                <div className='fc-voucher-actions'>
                  <button
                    type='button'
                    className='fc-btn is-primary is-sm is-pill fc-voucher-primary'
                    disabled={claiming}
                    onClick={() => void handleClaim(item)}
                  >
                    <GiftSvg />
                    <span>{claiming ? t('领取中…') : t('立即领取兑换码')}</span>
                  </button>
                  {!inBenefits ? (
                    <button type='button' className='fc-btn is-sm is-pill' onClick={() => handleClose(item)}>
                      {t('收起')}
                    </button>
                  ) : null}
                </div>
              </>
            )}
          </aside>
        )
      })}
    </>
  )
}
