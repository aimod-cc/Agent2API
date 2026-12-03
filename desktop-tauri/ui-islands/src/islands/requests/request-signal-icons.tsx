import * as React from 'react'

export type SignalIconKind = 'retry' | 'privacy_mask' | 'privacy_warn' | 'sensitive'

/** 网关处理统一信号图标：表格分段条与顶部快筛按钮共用，保持 1:1 视觉识别 */
export function ProcessSignalIcon({
  kind,
  size = 11,
  className = '',
}: {
  kind: SignalIconKind
  size?: number
  className?: string
}) {
  const cls = `req-sig-ico${className ? ` ${className}` : ''}`
  if (kind === 'retry') {
    return (
      <svg
        width={size}
        height={size}
        viewBox='0 0 16 16'
        fill='none'
        stroke='currentColor'
        strokeWidth='1.75'
        strokeLinecap='round'
        strokeLinejoin='round'
        aria-hidden='true'
        className={cls}
      >
        <path d='M13.2 8a5.2 5.2 0 1 1-1.35-3.5' />
        <path d='M13.5 2.4v3h-3' />
      </svg>
    )
  }
  if (kind === 'privacy_warn') {
    return (
      <svg
        width={size}
        height={size}
        viewBox='0 0 16 16'
        fill='none'
        stroke='currentColor'
        strokeWidth='1.65'
        strokeLinecap='round'
        strokeLinejoin='round'
        aria-hidden='true'
        className={cls}
      >
        <path d='M8 1.9 13 3.9v3.8c0 3.2-2.1 5.4-5 6.4-2.9-1-5-3.2-5-6.4V3.9L8 1.9Z' />
        <path d='M8 5.5v2.9M8 10.7h.01' />
      </svg>
    )
  }
  if (kind === 'privacy_mask') {
    return (
      <svg
        width={size}
        height={size}
        viewBox='0 0 16 16'
        fill='none'
        stroke='currentColor'
        strokeWidth='1.65'
        strokeLinecap='round'
        strokeLinejoin='round'
        aria-hidden='true'
        className={cls}
      >
        <path d='M8 1.9 13 3.9v3.8c0 3.2-2.1 5.4-5 6.4-2.9-1-5-3.2-5-6.4V3.9L8 1.9Z' />
        <path d='M5.9 8.1 7.4 9.6l2.9-3.1' />
      </svg>
    )
  }
  return (
    <svg
      width={size}
      height={size}
      viewBox='0 0 16 16'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.7'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className={cls}
    >
      <path d='M2.5 5.5h10.4M10.4 3l2.6 2.5-2.6 2.5' />
      <path d='M13.5 10.5H3.1M5.6 8 3 10.5 5.6 13' />
    </svg>
  )
}

/** 朝上折线映射箭头：位于下行（下游原请求）左侧，由下向上指向上行（实际转发上游） */
export function UpwardMapArrowIcon() {
  return (
    <svg
      width='11'
      height='11'
      viewBox='0 0 12 12'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.45'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className='req-map-up-ico'
    >
      <path d='M9.6 8.8H5.4A1.6 1.6 0 0 1 3.8 7.2V2.6' />
      <path d='M1.7 4.7 3.8 2.4l2.1 2.3' />
    </svg>
  )
}
