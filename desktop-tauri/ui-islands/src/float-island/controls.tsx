import * as React from 'react'

export interface IslandOption<T extends string> {
  value: T
  label: string
}

export function IslandTabs<T extends string>({
  value,
  options,
  onChange,
  compact = false,
  reorderable = false,
  onReorder,
}: {
  value: T
  options: IslandOption<T>[]
  onChange: (value: T) => void
  compact?: boolean
  reorderable?: boolean
  onReorder?: (nextOrder: T[]) => void
}) {
  const wrapRef = React.useRef<HTMLDivElement | null>(null)
  const btnRefs = React.useRef<(HTMLButtonElement | null)[]>([])
  const [thumb, setThumb] = React.useState<{ left: number; width: number } | null>(null)
  const [draggingValue, setDraggingValue] = React.useState<T | null>(null)
  const timerRef = React.useRef<number | null>(null)
  const suppressClickRef = React.useRef(false)
  const dragRef = React.useRef<T | null>(null)
  const optionsRef = React.useRef(options)
  optionsRef.current = options

  const measure = React.useCallback(() => {
    const idx = options.findIndex(o => o.value === value)
    const btn = btnRefs.current[idx]
    const wrap = wrapRef.current
    if (!btn || !wrap) return
    const bRect = btn.getBoundingClientRect()
    const wRect = wrap.getBoundingClientRect()
    setThumb({ left: bRect.left - wRect.left, width: bRect.width })
  }, [options, value])

  React.useLayoutEffect(() => { measure() }, [measure])

  React.useEffect(() => {
    if (!reorderable) return
    const onMove = (e: PointerEvent) => {
      const dragged = dragRef.current
      if (!dragged || !onReorder) return
      const curr = optionsRef.current
      const fromIdx = curr.findIndex(o => o.value === dragged)
      if (fromIdx < 0) return
      for (let i = 0; i < curr.length; i++) {
        if (i === fromIdx) continue
        const el = btnRefs.current[i]
        if (!el) continue
        const rect = el.getBoundingClientRect()
        const mid = rect.left + rect.width / 2
        if ((i < fromIdx && e.clientX < mid) || (i > fromIdx && e.clientX > mid)) {
          const next = curr.map(o => o.value)
          const [moved] = next.splice(fromIdx, 1)
          next.splice(i, 0, moved)
          onReorder(next)
          break
        }
      }
    }
    const onUp = () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current)
        timerRef.current = null
      }
      if (dragRef.current) {
        dragRef.current = null
        setDraggingValue(null)
        window.setTimeout(() => { suppressClickRef.current = false }, 0)
      }
    }
    window.addEventListener('pointermove', onMove)
    window.addEventListener('pointerup', onUp)
    window.addEventListener('pointercancel', onUp)
    return () => {
      window.removeEventListener('pointermove', onMove)
      window.removeEventListener('pointerup', onUp)
      window.removeEventListener('pointercancel', onUp)
    }
  }, [reorderable, onReorder])

  return (
    <div ref={wrapRef} className={`fi-seg ${compact ? 'is-compact' : ''}`}>
      {thumb && (
        <span className='fi-seg-thumb' style={{ transform: `translateX(${thumb.left}px)`, width: thumb.width }} />
      )}
      {options.map((opt, idx) => (
        <button
          key={opt.value}
          ref={el => { btnRefs.current[idx] = el }}
          type='button'
          className={`fi-seg-item ${opt.value === value ? 'is-active' : ''} ${draggingValue === opt.value ? 'is-dragging' : ''}`}
          onPointerDown={() => {
            if (!reorderable || !onReorder) return
            if (timerRef.current !== null) window.clearTimeout(timerRef.current)
            timerRef.current = window.setTimeout(() => {
              dragRef.current = opt.value
              suppressClickRef.current = true
              setDraggingValue(opt.value)
            }, 220)
          }}
          onClick={() => {
            if (suppressClickRef.current) return
            onChange(opt.value)
          }}
        >
          {opt.label}
        </button>
      ))}
    </div>
  )
}

export function IslandSelect<T extends string>({
  value,
  options,
  onChange,
}: {
  value: T
  options: IslandOption<T>[]
  onChange: (value: T) => void
}) {
  const [open, setOpen] = React.useState(false)
  const rootRef = React.useRef<HTMLDivElement | null>(null)

  React.useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) setOpen(false)
    }
    window.addEventListener('mousedown', onDown)
    return () => window.removeEventListener('mousedown', onDown)
  }, [open])

  const label = options.find(o => o.value === value)?.label ?? value

  return (
    <div ref={rootRef} className='fi-dd'>
      <button type='button' className='fi-dd-trigger' onClick={() => setOpen(v => !v)}>
        <span>{label}</span>
        <span>▾</span>
      </button>
      {open && (
        <div className='fi-dd-menu'>
          {options.map(opt => (
            <button
              key={opt.value}
              type='button'
              className={`fi-dd-option ${opt.value === value ? 'is-selected' : ''}`}
              onClick={() => { onChange(opt.value); setOpen(false) }}
            >
              <span>{opt.label}</span>
              {opt.value === value ? <span>✓</span> : null}
            </button>
          ))}
        </div>
      )}
    </div>
  )
}
