import * as React from 'react'
import { Badge, Button, Spinner } from '@ui'
import {
  isSafeVoucherHttps,
  safeVoucherImage,
  type PartnerVoucherItem,
} from '../../../ui-shared/checkin-voucher'
import { useImageFallback } from '../../../ui-shared/use-image-fallback'
import { formatShort } from './checkin-types'
import {
  claimPartnerVoucher,
  copyVoucherCode,
  openVoucherRedeem,
  useVoucherStore,
} from './checkin-voucher-store'
import { t } from '../i18n'

function GiftSvg({ size = 14 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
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

/** 左侧提供商栏用的合作方 Logo（24×24，支持浅/深色图片切换与兜底图标） */
export function PartnerRailLogo({ item }: { item: PartnerVoucherItem }): React.ReactElement {
  const light = useImageFallback(safeVoucherImage(item.imageUrl))
  const dark = useImageFallback(safeVoucherImage(item.imageDarkUrl), safeVoucherImage(item.imageUrl))
  if (!light.src && !dark.src) {
    return (
      <span className='ck-provider-partner-fallback' aria-hidden='true'>
        <GiftSvg size={13} />
      </span>
    )
  }
  return (
    <picture className='ck-provider-partner-logo'>
      {light.src ? <img className='ck-provider-partner-img ck-voucher-logo-light' src={light.src} alt='' referrerPolicy='no-referrer' onError={light.onError} /> : null}
      {dark.src ? <img className='ck-provider-partner-img ck-voucher-logo-dark' src={dark.src} alt='' referrerPolicy='no-referrer' onError={dark.onError} /> : null}
    </picture>
  )
}

function PartnerCardLogo({ item }: { item: PartnerVoucherItem }): React.ReactElement {
  const light = useImageFallback(safeVoucherImage(item.imageUrl))
  const dark = useImageFallback(safeVoucherImage(item.imageDarkUrl), safeVoucherImage(item.imageUrl))
  if (!light.src && !dark.src) {
    return (
      <span className='ck-partner-logo ck-partner-logo-fallback' aria-hidden='true'>
        <GiftSvg size={16} />
      </span>
    )
  }
  return (
    <picture className='ck-partner-logo'>
      {light.src ? <img className='ck-partner-logo-img ck-voucher-logo-light' src={light.src} alt='' referrerPolicy='no-referrer' onError={light.onError} /> : null}
      {dark.src ? <img className='ck-partner-logo-img ck-voucher-logo-dark' src={dark.src} alt='' referrerPolicy='no-referrer' onError={dark.onError} /> : null}
    </picture>
  )
}

function PartnerVoucherCard({
  item,
  claiming,
  focused,
}: {
  item: PartnerVoucherItem
  claiming: boolean
  focused: boolean
}): React.ReactElement {
  const [copied, setCopied] = React.useState(false)
  const claimed = item.claimed
  const isClaimed = Boolean(claimed?.code)
  const redeemUrl = claimed?.inviteUrl && isSafeVoucherHttps(claimed.inviteUrl)
    ? claimed.inviteUrl
    : isSafeVoucherHttps(item.inviteUrl) ? item.inviteUrl : ''

  const handleCopy = async () => {
    if (!claimed?.code) return
    const ok = await copyVoucherCode(claimed.code)
    if (ok) {
      setCopied(true)
      window.setTimeout(() => setCopied(false), 1800)
    }
  }

  const claimedTimeText = claimed?.claimedAt ? formatShort(claimed.claimedAt) : ''
  const subtitle = isClaimed
    ? !item.active
      ? claimedTimeText
        ? t('领取于 {time} · 活动已领完或结束，你已领到的专属兑换码仍可复制使用', { time: claimedTimeText })
        : t('活动已领完或结束，你已领到的专属兑换码仍可复制使用')
      : claimedTimeText
        ? t('领取于 {time} · 点击下方兑换码即可一键复制，前往 {name} 注册并兑换', { time: claimedTimeText, name: item.sponsorName })
        : t('点击下方兑换码即可一键复制，前往 {name} 注册并兑换', { name: item.sponsorName })
    : item.description

  return (
    <div className='ck-partner-item'>
      <div className='ck-partner-card'>
        <div className='ck-partner-main'>
          <PartnerCardLogo item={item} />

          <div className='ck-partner-info'>
            <div className='ck-partner-title-row'>
              <span className='ck-partner-name'>{item.sponsorName}</span>
              <Badge variant='outline' shape='tag' className='ck-voucher-tag'>{t('合作福利')}</Badge>
              <span className='ck-partner-headline'>{item.headline}</span>
              {isClaimed ? <Badge variant='success' shape='tag'>{t('已领取')}</Badge> : null}
              {!item.active ? <Badge variant='outline' shape='tag'>{t('活动已结束')}</Badge> : null}
            </div>
            {subtitle ? <div className='ck-partner-sub'>{subtitle}</div> : null}
          </div>

          <div className='ck-partner-actions'>
            {isClaimed ? (
              redeemUrl ? (
                <Button size='sm' variant='default' onClick={() => openVoucherRedeem(redeemUrl)}>
                  <span>{t('去兑换')}</span>
                  <ExternalSvg />
                </Button>
              ) : null
            ) : (
              <Button
                size='sm'
                variant='default'
                disabled={claiming}
                onClick={() => void claimPartnerVoucher(item.id)}
              >
                {claiming ? (
                  <>
                    <Spinner className='size-3' />
                    <span>{t('领取中…')}</span>
                  </>
                ) : (
                  <>
                    <GiftSvg size={13} />
                    <span>{t('立即领取兑换码')}</span>
                  </>
                )}
              </Button>
            )}
          </div>
        </div>

        {isClaimed && claimed ? (
          <div className='ck-partner-code-strip'>
            <span className='ck-partner-code-label'>{t('专属兑换码')}</span>
            <code
              className='ck-partner-code-value'
              onClick={() => void handleCopy()}
              title={t('点击复制')}
            >
              {claimed.code}
            </code>
            <Button size='xs' variant='outline' onClick={() => void handleCopy()}>
              {copied ? <CheckSvg /> : <CopySvg />}
              <span>{copied ? t('已复制') : t('复制')}</span>
            </Button>
          </div>
        ) : null}
      </div>

      {focused ? (
        <div className='ck-partner-steps'>
          <div className='ck-partner-step'>
            <span className='ck-partner-step-num'>1</span>
            <div className='min-w-0'>
              <div className='ck-partner-step-title'>{isClaimed ? t('复制专属兑换码') : t('领取专属兑换码')}</div>
              <div className='ck-partner-step-desc'>
                {isClaimed
                  ? t('点击上方兑换码或复制按钮，随时可回来再次查看。')
                  : t('每人限领 1 个，领取后自动保存在本机。')}
              </div>
            </div>
          </div>
          <div className='ck-partner-step'>
            <span className='ck-partner-step-num'>2</span>
            <div className='min-w-0'>
              <div className='ck-partner-step-title'>{t('前往 {name} 注册 / 登录', { name: item.sponsorName })}</div>
              <div className='ck-partner-step-desc'>{t('点击「去兑换」按钮在浏览器打开合作站点。')}</div>
            </div>
          </div>
          <div className='ck-partner-step'>
            <span className='ck-partner-step-num'>3</span>
            <div className='min-w-0'>
              <div className='ck-partner-step-title'>{t('粘贴兑换码激活额度')}</div>
              <div className='ck-partner-step-desc'>{t('在站内兑换码页面粘贴后即可获得体验额度。')}</div>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  )
}

/**
 * 签到中心「福利与任务」置顶第一块：合作福利（兑换码）。
 * 领取后直接亮码并保留在本地，随时回来一键复制，活动结束后仍可查看历史已领码。
 */
export function PartnerVoucherSection({
  items,
  focused,
}: {
  items: PartnerVoucherItem[]
  focused: boolean
}): React.ReactElement | null {
  const { claimingId } = useVoucherStore()
  if (items.length === 0) return null
  const hasClaimed = items.some(item => Boolean(item.claimed?.code))

  return (
    <div className='pb-1'>
      <div className='flex flex-wrap items-center gap-2 px-3.5 pb-1.5 pt-3'>
        <span className='text-[11px] font-semibold tracking-[0.08em] text-muted-foreground'>{t('合作福利')}</span>
        <span className='text-[11.5px] text-muted-foreground'>{t('{n} 项', { n: items.length })}</span>
        {hasClaimed ? (
          <span className='text-[11.5px] text-muted-foreground'>{t('已领兑换码保存在本地，随时可回来复制')}</span>
        ) : null}
      </div>
      <div className='ck-partner-wrap'>
        {items.map(item => (
          <PartnerVoucherCard
            key={item.id}
            item={item}
            claiming={claimingId === item.id}
            focused={focused}
          />
        ))}
      </div>
    </div>
  )
}
