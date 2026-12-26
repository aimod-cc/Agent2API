import * as React from 'react'
import { Badge, Button, Spinner } from '@ui'
import {
  isSafeVoucherHttps,
  safeVoucherImage,
  type VoucherCampaign,
} from '../../../ui-shared/checkin-voucher'
import { useImageFallback } from '../../../ui-shared/use-image-fallback'
import {
  claimPartnerVoucher,
  copyVoucherCode,
  dismissCornerVoucher,
  isCornerVoucherDismissed,
  openPartnerInBenefits,
  openVoucherRedeem,
  useVoucherStore,
} from './checkin-voucher-store'
import { t } from '../i18n'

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
  const light = useImageFallback(safeVoucherImage(campaign.imageUrl))
  const dark = useImageFallback(safeVoucherImage(campaign.imageDarkUrl), safeVoucherImage(campaign.imageUrl))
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
 * - 与「福利与任务」第一家共用同一份状态，领码后两边即时同步
 * - 当用户切到「福利与任务」页签时自动避让隐藏，避免同时出现两张相同卡片
 * - 收起后仍可在「福利与任务」第一家随时查看与复制
 */
export function CheckinVoucherCard({ hidden = false }: { hidden?: boolean }): React.ReactElement | null {
  const { payload, claimingId } = useVoucherStore()
  const [copied, setCopied] = React.useState(false)

  const campaign = payload?.active && payload.campaign?.id && isSafeVoucherHttps(payload.campaign.inviteUrl)
    ? payload.campaign
    : null
  const claimed = campaign && payload?.claimed?.code ? payload.claimed : null

  if (hidden || !campaign || isCornerVoucherDismissed(campaign.id)) return null

  const claiming = claimingId === campaign.id

  const handleClose = () => {
    dismissCornerVoucher(campaign.id, Boolean(claimed?.code))
  }

  const handleCopy = async () => {
    if (!claimed?.code) return
    const ok = await copyVoucherCode(claimed.code)
    if (ok) {
      setCopied(true)
      window.setTimeout(() => setCopied(false), 1800)
    }
  }

  const handleRedeem = () => {
    const target = claimed?.inviteUrl && isSafeVoucherHttps(claimed.inviteUrl) ? claimed.inviteUrl : campaign.inviteUrl
    openVoucherRedeem(target)
  }

  const handleGoBenefits = () => {
    openPartnerInBenefits(campaign.id)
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
            <Button variant='outline' size='xs' onClick={handleGoBenefits}>
              {t('去福利页')}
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
            <Button
              variant='default'
              size='xs'
              className='flex-1'
              disabled={claiming}
              onClick={() => void claimPartnerVoucher(campaign.id)}
            >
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
              {t('收起')}
            </Button>
          </div>
        </>
      )}
    </aside>
  )
}
