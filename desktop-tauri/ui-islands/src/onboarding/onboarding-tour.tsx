import * as React from 'react'
import { Button, useMediaQuery } from '@ui'
import { t } from '../i18n'
import {
  closeFeatureTour,
  setFeatureTourStep,
  useOnboarding,
  type TourPageKey,
} from './onboarding-state'

interface TargetRect {
  top: number
  left: number
  width: number
  height: number
}

interface TourStepDef {
  page: TourPageKey
  selector: string
  title: () => string
  body: () => string
}

const TOUR_STEPS: ReadonlyArray<TourStepDef> = [
  {
    page: 'accounts',
    selector: '.nav-item[data-page="accounts"]',
    title: () => t('添加账号'),
    body: () => t('先在这里添加你的模型接口地址与密钥，集中管理各账号的可用状态与额度。'),
  },
  {
    page: 'keys',
    selector: '.nav-item[data-page="keys"]',
    title: () => t('创建网关 Key'),
    body: () => t('未配置网关 Key 时模型接口默认拒绝请求。接入客户端前，请先在这里生成一把密钥。'),
  },
  {
    page: 'agent',
    selector: '.nav-item[data-page="agent"]',
    title: () => t('配置到 Agent'),
    body: () => t('自动识别本机安装的编程客户端，预览变更后一键写入网关配置，随时可恢复原配置。'),
  },
  {
    page: 'plugins',
    selector: '.nav-item[data-page="plugins"]',
    title: () => t('按需安装更多插件'),
    body: () => t('如果没有找到你正在使用的平台，可以在这里浏览并安装对应的扩展插件。'),
  },
]

const PAD = 4
const CARD_WIDTH = 324

function ArrowNext() {
  return (
    <svg
      width='13'
      height='13'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.85'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
    >
      <path d='M5 12h14' />
      <path d='m13 6 6 6-6 6' />
    </svg>
  )
}

export function OnboardingTour() {
  const onboarding = useOnboarding()
  const narrow = useMediaQuery('(max-width: 767px)')
  const [rect, setRect] = React.useState<TargetRect | null>(null)
  const [cardHeight, setCardHeight] = React.useState(168)
  const [dialogBlocking, setDialogBlocking] = React.useState(false)
  const cardRef = React.useRef<HTMLDivElement | null>(null)

  const open = onboarding.stage === 'tour'
  const stepIndex = onboarding.tourIndex
  const stop = TOUR_STEPS[stepIndex] ?? TOUR_STEPS[0]
  const isLast = stepIndex >= TOUR_STEPS.length - 1

  const measure = React.useCallback(() => {
    if (!open || !stop) return
    const hasOpenDialog = Boolean(document.querySelector('[data-slot="dialog-content"], [data-slot="alert-dialog-content"]'))
    setDialogBlocking(prev => (prev === hasOpenDialog ? prev : hasOpenDialog))
    if (hasOpenDialog) return

    const el = document.querySelector<HTMLElement>(stop.selector)
    if (!el || el.offsetWidth === 0 || el.offsetHeight === 0) {
      setRect(prev => (prev === null ? prev : null))
      return
    }
    const r = el.getBoundingClientRect()
    setRect(prev => {
      const next = {
        top: Math.round(r.top),
        left: Math.round(r.left),
        width: Math.round(r.width),
        height: Math.round(r.height),
      }
      if (
        prev &&
        prev.top === next.top &&
        prev.left === next.left &&
        prev.width === next.width &&
        prev.height === next.height
      ) {
        return prev
      }
      return next
    })
    if (cardRef.current) {
      const h = Math.round(cardRef.current.offsetHeight)
      if (h > 0) setCardHeight(prev => (prev === h ? prev : h))
    }
  }, [open, stop])

  React.useLayoutEffect(() => {
    if (!open || !stop) return
    const targetEl = document.querySelector<HTMLElement>(stop.selector)
    if (targetEl?.closest('.nav')) {
      targetEl.scrollIntoView({ block: 'nearest', inline: 'nearest' })
    }
    measure()
    let rafId = 0
    const loop = () => {
      measure()
      rafId = window.requestAnimationFrame(loop)
    }
    rafId = window.requestAnimationFrame(loop)
    return () => {
      window.cancelAnimationFrame(rafId)
    }
  }, [open, stepIndex, stop, measure])

  React.useEffect(() => {
    if (!open || dialogBlocking) return
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        closeFeatureTour()
      } else if (e.key === 'ArrowRight') {
        e.preventDefault()
        if (isLast) closeFeatureTour()
        else setFeatureTourStep(stepIndex + 1)
      } else if (e.key === 'ArrowLeft' && stepIndex > 0) {
        e.preventDefault()
        setFeatureTourStep(stepIndex - 1)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [open, dialogBlocking, stepIndex, isLast])

  if (!open || !stop || dialogBlocking) return null
  if (!narrow && !rect) return null

  const vw = typeof window !== 'undefined' ? window.innerWidth : 1280
  const vh = typeof window !== 'undefined' ? window.innerHeight : 800
  const minTop = document.body.classList.contains('has-titlebar') ? 44 : 16

  let cardTop = Math.max(minTop, Math.round((vh - cardHeight) / 2))
  let cardLeft = Math.max(12, Math.round((vw - Math.min(CARD_WIDTH, vw - 24)) / 2))
  let arrowSide: 'left' | 'none' = 'none'
  let arrowOffset = 18

  if (rect && !narrow) {
    cardLeft = Math.min(rect.left + rect.width + PAD + 14, vw - CARD_WIDTH - 16)
    const idealTop = rect.top - 10
    cardTop = Math.max(minTop, Math.min(idealTop, vh - cardHeight - 16))
    arrowSide = 'left'
    arrowOffset = Math.max(16, Math.min(rect.top + rect.height / 2 - cardTop - 5, cardHeight - 24))
  }

  const title = stop.title()
  const body = stop.body()

  return (
    <div className='ob-tour-layer' role='dialog' aria-modal='false' aria-label={title}>
      {rect && !narrow ? (
        <div
          className='ob-tour-spotlight'
          style={{
            top: rect.top - PAD,
            left: rect.left - PAD,
            width: rect.width + PAD * 2,
            height: rect.height + PAD * 2,
          }}
        />
      ) : null}

      <div
        ref={cardRef}
        className='ob-tour-popover'
        style={{
          top: cardTop,
          left: cardLeft,
          width: Math.min(CARD_WIDTH, vw - 24),
        }}
      >
        {arrowSide === 'left' ? (
          <span className='ob-tour-arrow is-left' style={{ top: arrowOffset }} aria-hidden='true' />
        ) : null}

        <div className='flex items-center justify-between gap-2'>
          <div className='text-[13.5px] font-semibold text-foreground'>{title}</div>
          <span className='font-mono text-[11.5px] text-muted-foreground tabular-nums'>
            {stepIndex + 1} / {TOUR_STEPS.length}
          </span>
        </div>

        <p className='mt-2 mb-0 text-[12.5px] leading-relaxed text-subtle'>{body}</p>

        <div className='mt-3.5 flex items-center justify-between gap-2 border-t border-hairline pt-3'>
          <Button
            variant='ghost'
            size='xs'
            className='text-muted-foreground'
            onClick={closeFeatureTour}
          >
            {t('跳过提示')}
          </Button>

          <div className='flex items-center gap-1.5'>
            {stepIndex > 0 ? (
              <Button variant='outline' size='sm' onClick={() => setFeatureTourStep(stepIndex - 1)}>
                {t('上一步')}
              </Button>
            ) : null}
            <Button
              size='sm'
              onClick={() => {
                if (isLast) closeFeatureTour()
                else setFeatureTourStep(stepIndex + 1)
              }}
            >
              {isLast ? (
                t('完成')
              ) : (
                <>
                  {t('下一步')}
                  <ArrowNext />
                </>
              )}
            </Button>
          </div>
        </div>
      </div>
    </div>
  )
}
