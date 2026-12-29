import * as React from 'react'
import { cn } from '@ui'

function StrokeIcon({
  size = 14,
  className,
  children,
}: {
  size?: number
  className?: string
  children: React.ReactNode
}) {
  return (
    <svg
      width={size}
      height={size}
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.85'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className={cn('block shrink-0', className)}
    >
      {children}
    </svg>
  )
}

export function PlusIcon({ size = 14 }: { size?: number }) {
  return (
    <StrokeIcon size={size}>
      <path d='M12 5v14M5 12h14' />
    </StrokeIcon>
  )
}

export function SearchIcon({ size = 13.5 }: { size?: number }) {
  return (
    <StrokeIcon size={size}>
      <circle cx='11' cy='11' r='7' />
      <path d='m20 20-3.5-3.5' />
    </StrokeIcon>
  )
}

export function EyeIcon({ size = 13.5 }: { size?: number }) {
  return (
    <StrokeIcon size={size}>
      <path d='M2.5 12s3.5-6.5 9.5-6.5S21.5 12 21.5 12s-3.5 6.5-9.5 6.5S2.5 12 2.5 12Z' />
      <circle cx='12' cy='12' r='2.8' />
    </StrokeIcon>
  )
}

export function EyeOffIcon({ size = 13.5 }: { size?: number }) {
  return (
    <StrokeIcon size={size}>
      <path d='M10.6 5.7A9.4 9.4 0 0 1 12 5.5c6 0 9.5 6.5 9.5 6.5a15.3 15.3 0 0 1-3.1 4' />
      <path d='M14.1 14.1a2.8 2.8 0 0 1-4.2-4.2' />
      <path d='M6.6 6.6A15.4 15.4 0 0 0 2.5 12s3.5 6.5 9.5 6.5a9.4 9.4 0 0 0 4.8-1.3' />
      <path d='m3 3 18 18' />
    </StrokeIcon>
  )
}

export function CopyIcon({ size = 13.5 }: { size?: number }) {
  return (
    <StrokeIcon size={size}>
      <rect x='9' y='9' width='12' height='12' rx='2' />
      <path d='M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1' />
    </StrokeIcon>
  )
}

export function CheckIcon({ size = 13.5 }: { size?: number }) {
  return (
    <StrokeIcon size={size} className='stroke-[2.2]'>
      <path d='M20 6 9 17l-5-5' />
    </StrokeIcon>
  )
}

export function TrashIcon({ size = 13.5 }: { size?: number }) {
  return (
    <StrokeIcon size={size}>
      <path d='M3 6h18' />
      <path d='M8 6V4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2' />
      <path d='M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6' />
      <path d='M10 11v6M14 11v6' />
    </StrokeIcon>
  )
}

export function InfoIcon({ size = 12.5 }: { size?: number }) {
  return (
    <StrokeIcon size={size}>
      <circle cx='12' cy='12' r='9' />
      <path d='M12 11v5M12 8h.01' />
    </StrokeIcon>
  )
}

export function ExternalLinkIcon({ size = 13.5 }: { size?: number }) {
  return (
    <StrokeIcon size={size}>
      <path d='M15 3h6v6' />
      <path d='M10 14 21 3' />
      <path d='M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6' />
    </StrokeIcon>
  )
}

export function ChevronDownIcon({ size = 14, className }: { size?: number; className?: string }) {
  return (
    <StrokeIcon size={size} className={className}>
      <path d='m6 9 6 6 6-6' />
    </StrokeIcon>
  )
}

export function SparkleIcon({ size = 12.5 }: { size?: number }) {
  return (
    <StrokeIcon size={size}>
      <path d='m12 3 1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9L12 3Z' />
    </StrokeIcon>
  )
}

export function XIcon({ size = 12 }: { size?: number }) {
  return (
    <StrokeIcon size={size}>
      <path d='M18 6 6 18M6 6l12 12' />
    </StrokeIcon>
  )
}

export function FilterIcon({ size = 13 }: { size?: number }) {
  return (
    <StrokeIcon size={size}>
      <path d='M3.5 5.5h17l-6.5 7.6v5.2l-4 1.6v-6.8z' />
    </StrokeIcon>
  )
}
