import * as React from 'react'
import {
  Badge,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@ui'
import { t } from '../i18n'
import { CheckIcon, CopyIcon } from './settings-account-ui'
import { ExternalLinkIcon } from './update-card-view'
import { MOBILE_DOWNLOAD_URLS, openExternal, toast } from './update-shared'
import { buildQrRingPaths } from './update-mobile-qr'

type MobilePlatformId = 'android' | 'ios'

const QR_CACHE: Record<MobilePlatformId, { size: number; rings: string[] }> = {
  android: buildQrRingPaths(MOBILE_DOWNLOAD_URLS.android),
  ios: buildQrRingPaths(MOBILE_DOWNLOAD_URLS.ios),
}

function AndroidMark({ size = 22 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='currentColor' aria-hidden='true'>
      <path d='M18.4395 5.5586c-.675 1.1664-1.352 2.3318-2.0274 3.498-.0366-.0155-.0742-.0286-.1113-.043-1.8249-.6957-3.484-.8-5.3203-.787-1.8552.0133-3.3532.4222-4.2949.8125-.0759.0314-.1506.0642-.2246.0977L4.4336 5.6367c-.1388-.2406-.4466-.323-.6875-.1836-.2406.1388-.323.4466-.1836.6875l1.9883 3.4434C2.6873 11.1804.8518 14.1225.4785 17.5625h23.043c-.3753-3.4573-2.2266-6.4121-5.1133-8.0059l1.9922-3.4512c.1388-.2406.0564-.5484-.1836-.6875-.2409-.1394-.5487-.057-.6875.1836l-.0898-.043ZM7.0156 12.8281a1.0547 1.0547 0 1 1 0 2.1094 1.0547 1.0547 0 0 1 0-2.1094Zm9.9688 0a1.0547 1.0547 0 1 1 0 2.1094 1.0547 1.0547 0 0 1 0-2.1094Z' />
    </svg>
  )
}

function AppleMark({ size = 21 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='currentColor' aria-hidden='true'>
      <path d='M12.152 6.896c-.948 0-2.415-1.078-3.96-1.04-2.04.027-3.91 1.183-4.961 3.014-2.117 3.675-.546 9.103 1.519 12.09 1.013 1.454 2.208 3.09 3.792 3.039 1.52-.065 2.09-.987 3.935-.987 1.831 0 2.35.987 3.96.948 1.637-.026 2.676-1.48 3.676-2.948 1.156-1.688 1.636-3.325 1.662-3.415-.039-.013-3.182-1.221-3.22-4.857-.026-3.04 2.48-4.494 2.597-4.559-1.429-2.09-3.623-2.324-4.39-2.376-2-.156-3.675 1.09-4.61 1.09zM15.53 3.83c.843-1.012 1.4-2.427 1.245-3.83-1.207.052-2.662.805-3.532 1.818-.78.896-1.454 2.338-1.273 3.714 1.338.104 2.715-.688 3.559-1.701' />
    </svg>
  )
}

function QrCodeIcon({ size = 13 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.85' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <rect x='3' y='3' width='7' height='7' rx='1.2' />
      <rect x='14' y='3' width='7' height='7' rx='1.2' />
      <rect x='3' y='14' width='7' height='7' rx='1.2' />
      <path d='M14 14h2.5v2.5H14zM19 14h2v2M14 19h2M18.5 18.5H21V21h-2.5z' />
    </svg>
  )
}

function RotateCcwIcon({ size = 12 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M3 12a9 9 0 1 0 3-6.7L3 8' />
      <path d='M3 3v5h5' />
    </svg>
  )
}

async function copyText(value: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(value)
    return true
  } catch {
    /* 非安全上下文下回落 execCommand */
  }
  try {
    const area = document.createElement('textarea')
    area.value = value
    area.style.position = 'fixed'
    area.style.opacity = '0'
    document.body.appendChild(area)
    area.select()
    const ok = document.execCommand('copy')
    area.remove()
    return ok
  } catch {
    return false
  }
}

function QrViewfinder({
  platform,
  active,
  revealKey,
  label,
}: {
  platform: MobilePlatformId
  active: boolean
  revealKey: number
  label: string
}) {
  const qr = QR_CACHE[platform]
  return (
    <div className='qr-stage' data-platform={platform} data-active={active}>
      <span className='qr-corner tl' aria-hidden='true' />
      <span className='qr-corner tr' aria-hidden='true' />
      <span className='qr-corner bl' aria-hidden='true' />
      <span className='qr-corner br' aria-hidden='true' />

      <div className='qr-frame'>
        <svg
          key={revealKey}
          className='qr-svg'
          viewBox={`-2 -2 ${qr.size + 4} ${qr.size + 4}`}
          role='img'
          aria-label={label}
        >
          <rect x='-2' y='-2' width={qr.size + 4} height={qr.size + 4} fill='#ffffff' />
          {qr.rings.map((d, idx) => (
            <g key={idx} className={`qr-ring qr-ring-${idx}`}>
              <path d={d} fill='#111113' />
            </g>
          ))}
        </svg>

        <div key={`badge-${revealKey}`} className='qr-center-badge' aria-hidden='true'>
          <span className='qr-center-badge-inner' data-platform={platform}>
            {platform === 'android' ? <AndroidMark size={15} /> : <AppleMark size={14} />}
          </span>
        </div>

        <span className='qr-laser' aria-hidden='true' />
      </div>
    </div>
  )
}

/**
 * 「下载手机端」弹窗（位于「设置 → 关于与更新」顶部右侧）。
 * 展示 Android 与 iOS 两张独立 3D 翻转卡片：正面支持直接跳转官网下载页，
 * 点击「扫码下载」后原地翻转展示高容错（EC-H）真机可扫二维码与取景框轻扫动效。
 */
export function MobileDownloadDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const [flipped, setFlipped] = React.useState<Record<MobilePlatformId, boolean>>({
    android: false,
    ios: false,
  })
  const [revealTick, setRevealTick] = React.useState<Record<MobilePlatformId, number>>({
    android: 0,
    ios: 0,
  })
  const [copiedId, setCopiedId] = React.useState<MobilePlatformId | null>(null)
  const copyTimer = React.useRef<number | null>(null)

  React.useEffect(() => {
    if (!open) {
      setFlipped({ android: false, ios: false })
      setCopiedId(null)
    }
    return () => {
      if (copyTimer.current !== null) {
        window.clearTimeout(copyTimer.current)
        copyTimer.current = null
      }
    }
  }, [open])

  const platforms = [
    {
      id: 'android' as const,
      name: 'Android',
      badge: t('.apk 安装包'),
      desc: t('下载官方 APK 安装包，支持直接安装与后续检查更新。'),
      scanTitle: t('Android 扫码下载'),
      qrAria: t('Android 下载二维码'),
      url: MOBILE_DOWNLOAD_URLS.android,
    },
    {
      id: 'ios' as const,
      name: 'iOS',
      badge: t('.ipa 未签名'),
      desc: t('下载官方 IPA 安装包，需自签（如 AltStore / 巨魔等）安装。'),
      scanTitle: t('iOS 扫码下载'),
      qrAria: t('iOS 下载二维码'),
      url: MOBILE_DOWNLOAD_URLS.ios,
    },
  ]

  function toggleFlip(id: MobilePlatformId) {
    setFlipped(prev => {
      const next = !prev[id]
      if (next) {
        setRevealTick(curr => ({ ...curr, [id]: curr[id] + 1 }))
      }
      return { ...prev, [id]: next }
    })
  }

  async function handleCopyUrl(id: MobilePlatformId, url: string, name: string) {
    const ok = await copyText(url)
    if (!ok) {
      toast(t('复制失败，请手动选择复制'), 'err')
      return
    }
    setCopiedId(id)
    toast(t('已复制 {platform} 下载链接', { platform: name }), 'ok')
    if (copyTimer.current !== null) window.clearTimeout(copyTimer.current)
    copyTimer.current = window.setTimeout(() => {
      setCopiedId(curr => (curr === id ? null : curr))
      copyTimer.current = null
    }, 2000)
  }

  return (
    <Dialog open={open} onOpenChange={next => { if (!next) onClose() }}>
      <DialogContent className='w-[min(640px,calc(100vw-48px))]'>
        <DialogHeader>
          <DialogTitle>{t('下载手机端')}</DialogTitle>
        </DialogHeader>
        <DialogBody className='gap-3'>
          <DialogDescription className='support-intro'>
            {t('选择你的手机系统，可直接跳转官网下载页，或点击「扫码下载」用手机直接扫描安装。')}
          </DialogDescription>

          <div className='mobile-dl-grid'>
            {platforms.map(item => {
              const isFlipped = flipped[item.id]
              const copied = copiedId === item.id
              return (
                <div key={item.id} className='mobile-flip-scene' data-flipped={isFlipped}>
                  <div className='mobile-flip-inner'>
                    <div className='mobile-flip-face mobile-flip-front' aria-hidden={isFlipped}>
                      <div className='flex items-center justify-between gap-2'>
                        <span className='mobile-dl-brand' data-platform={item.id}>
                          {item.id === 'android' ? <AndroidMark size={23} /> : <AppleMark size={22} />}
                        </span>
                        <Badge variant='outline' shape='tag'>
                          {item.badge}
                        </Badge>
                      </div>

                      <div className='mt-3.5 flex flex-col gap-1.5'>
                        <span className='text-[15px] font-semibold text-foreground'>{item.name}</span>
                        <span className='text-[12px] leading-relaxed text-muted-foreground'>
                          {item.desc}
                        </span>
                      </div>

                      <div className='mt-auto flex flex-col gap-2 pt-4'>
                        <Button
                          type='button'
                          size='sm'
                          variant='default'
                          className='w-full justify-center'
                          onClick={() => void openExternal(item.url)}
                        >
                          {t('前往官网下载')}
                          <ExternalLinkIcon size={12} />
                        </Button>
                        <Button
                          type='button'
                          size='sm'
                          variant='outline'
                          className='w-full justify-center'
                          onClick={() => toggleFlip(item.id)}
                        >
                          <QrCodeIcon size={13} />
                          {t('扫码下载')}
                        </Button>
                      </div>
                    </div>

                    <div
                      className='mobile-flip-face mobile-flip-back'
                      data-platform={item.id}
                      aria-hidden={!isFlipped}
                    >
                      <div className='flex w-full items-center justify-between gap-2'>
                        <span className='inline-flex items-center gap-1.5 text-[12.5px] font-semibold text-foreground'>
                          <span
                            className='inline-flex size-5 items-center justify-center rounded-[5px] text-white'
                            style={{ background: item.id === 'android' ? '#27B866' : '#1D1D1F' }}
                          >
                            {item.id === 'android' ? <AndroidMark size={13} /> : <AppleMark size={12} />}
                          </span>
                          {item.scanTitle}
                        </span>
                        <Button
                          type='button'
                          size='xs'
                          variant='ghost'
                          onClick={() => toggleFlip(item.id)}
                        >
                          <RotateCcwIcon size={12} />
                          {t('返回')}
                        </Button>
                      </div>

                      <QrViewfinder
                        platform={item.id}
                        active={isFlipped}
                        revealKey={revealTick[item.id]}
                        label={item.qrAria}
                      />

                      <div className='flex w-full items-center justify-between gap-2'>
                        <Button
                          type='button'
                          size='xs'
                          variant='outline'
                          className='flex-1 justify-center'
                          onClick={() => void handleCopyUrl(item.id, item.url, item.name)}
                        >
                          {copied ? <CheckIcon size={12} /> : <CopyIcon size={12} />}
                          {copied ? t('已复制链接') : t('复制链接')}
                        </Button>
                        <Button
                          type='button'
                          size='xs'
                          variant='outline'
                          className='flex-1 justify-center'
                          onClick={() => void openExternal(item.url)}
                        >
                          {t('浏览器打开')}
                          <ExternalLinkIcon size={11} />
                        </Button>
                      </div>
                    </div>
                  </div>
                </div>
              )
            })}
          </div>

          <p className='support-note'>
            {t('也可以在手机浏览器中直接访问网关地址的 /m 路径，无需安装 App 即可管理。')}
          </p>
        </DialogBody>
      </DialogContent>
    </Dialog>
  )
}
