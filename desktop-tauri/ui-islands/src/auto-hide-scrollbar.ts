/**
 * 全局自动隐藏滚动条控制（类 macOS 浮现体验）：
 * - 静止时滚动条滑块完全透明隐藏，不占用额外视觉注意力、也不引起内容晃动；
 * - 任意可滚动容器发生滚动时立即平滑淡入，停止滚动约 0.9 秒后平滑淡出；
 * - 鼠标移近可滚动容器右侧/底侧滚动条边缘时同样浮现，方便直接按住拖动；
 * - 拖动滚动条期间保持常亮，松手后恢复自动隐藏；窗口切入后台时清零所有定时器。
 */

const IDLE_HIDE_MS = 900
const FADE_OUT_MS = 380
const EDGE_ZONE_PX = 16
const MAX_ANCESTOR_WALK = 20
const TABLE_SCROLL_SELECTOR = '.acct-scroll, .models-table-wrap, #req-list, #log-list, [data-slot="table-container"]'
const FREEZE_SCROLL_SELECTOR = '.acct-scroll, .models-table-wrap'

type ScrollEntry = {
  scrolling: boolean
  edge: boolean
  dragging: boolean
  idleTimer: number | null
  fadeTimer: number | null
}

const entries = new WeakMap<HTMLElement, ScrollEntry>()
const activeElements = new Set<HTMLElement>()
const edgeElements = new Set<HTMLElement>()
let initialized = false
let pointerRaf = 0
let lastPointer: { x: number; y: number; target: EventTarget | null } | null = null

function getEntry(el: HTMLElement): ScrollEntry {
  let entry = entries.get(el)
  if (!entry) {
    entry = { scrolling: false, edge: false, dragging: false, idleTimer: null, fadeTimer: null }
    entries.set(el, entry)
  }
  return entry
}

function clearTimers(entry: ScrollEntry): void {
  if (entry.idleTimer !== null) {
    window.clearTimeout(entry.idleTimer)
    entry.idleTimer = null
  }
  if (entry.fadeTimer !== null) {
    window.clearTimeout(entry.fadeTimer)
    entry.fadeTimer = null
  }
}

function showScrollbar(el: HTMLElement, entry: ScrollEntry): void {
  if (entry.fadeTimer !== null) {
    window.clearTimeout(entry.fadeTimer)
    entry.fadeTimer = null
  }
  activeElements.add(el)
  if (el.dataset.sbState !== 'visible') {
    el.dataset.sbState = 'visible'
  }
}

function scheduleFadeOut(el: HTMLElement, entry: ScrollEntry): void {
  if (entry.scrolling || entry.edge || entry.dragging) return
  if (el.dataset.sbState !== 'visible') return
  el.dataset.sbState = 'fading'
  if (entry.fadeTimer !== null) window.clearTimeout(entry.fadeTimer)
  entry.fadeTimer = window.setTimeout(() => {
    entry.fadeTimer = null
    if (!entry.scrolling && !entry.edge && !entry.dragging) {
      delete el.dataset.sbState
      activeElements.delete(el)
    }
  }, FADE_OUT_MS)
}

function isScrollableOverflow(value: string): boolean {
  return value === 'auto' || value === 'scroll' || value === 'overlay'
}

function hitScrollbarEdge(el: HTMLElement, clientX: number, clientY: number): boolean {
  const canY = el.scrollHeight > el.clientHeight + 1
  const canX = el.scrollWidth > el.clientWidth + 1
  if (!canY && !canX) return false

  const rect = el.getBoundingClientRect()
  if (rect.width <= 0 || rect.height <= 0) return false

  const nearRight = canY
    && clientX >= rect.right - EDGE_ZONE_PX
    && clientX <= rect.right + 2
    && clientY >= rect.top
    && clientY <= rect.bottom

  const nearBottom = canX
    && clientY >= rect.bottom - EDGE_ZONE_PX
    && clientY <= rect.bottom + 2
    && clientX >= rect.left
    && clientX <= rect.right

  if (!nearRight && !nearBottom) return false

  const style = window.getComputedStyle(el)
  if (nearRight && isScrollableOverflow(style.overflowY)) return true
  if (nearBottom && isScrollableOverflow(style.overflowX)) return true
  return false
}

function updateEdgeHover(target: EventTarget | null, clientX: number, clientY: number): void {
  const nextEdges = new Set<HTMLElement>()
  let node: HTMLElement | null = target instanceof HTMLElement
    ? target
    : target instanceof Node
      ? target.parentElement
      : null

  for (let depth = 0; node && depth < MAX_ANCESTOR_WALK; depth++) {
    if (hitScrollbarEdge(node, clientX, clientY)) {
      nextEdges.add(node)
    }
    if (node === document.body) break
    node = node.parentElement
  }

  for (const prev of [...edgeElements]) {
    if (!nextEdges.has(prev)) {
      edgeElements.delete(prev)
      const entry = entries.get(prev)
      if (entry) {
        entry.edge = false
        scheduleFadeOut(prev, entry)
      }
    }
  }

  for (const el of nextEdges) {
    edgeElements.add(el)
    const entry = getEntry(el)
    entry.edge = true
    showScrollbar(el, entry)
  }
}

function resetAll(): void {
  if (pointerRaf) {
    window.cancelAnimationFrame(pointerRaf)
    pointerRaf = 0
  }
  lastPointer = null
  edgeElements.clear()
  for (const el of [...activeElements]) {
    const entry = entries.get(el)
    if (entry) {
      clearTimers(entry)
      entry.scrolling = false
      entry.edge = false
      entry.dragging = false
    }
    delete el.dataset.sbState
  }
  activeElements.clear()
}

let freezeResizeObserver: ResizeObserver | null = null
const observedFreezeEls = new WeakSet<HTMLElement>()

function syncFreezeScrollState(el: HTMLElement): void {
  if (!el.matches(FREEZE_SCROLL_SELECTOR)) return
  if (freezeResizeObserver && !observedFreezeEls.has(el)) {
    observedFreezeEls.add(el)
    freezeResizeObserver.observe(el)
  }
  const hasYScroll = el.scrollHeight > el.clientHeight + 1
  // Chromium 下 scrollbar-gutter: stable 在无纵向滚动条时会把预留槽计入横向可滚区域，
  // 导致最大 scrollLeft 为 scrollWidth - (offsetWidth - borderX) 而非 scrollWidth - clientWidth。
  const cs = !hasYScroll ? window.getComputedStyle(el) : null
  const borderX = cs ? (parseFloat(cs.borderLeftWidth) || 0) + (parseFloat(cs.borderRightWidth) || 0) : 0
  const effectiveViewportW = !hasYScroll && el.offsetWidth > borderX
    ? Math.max(el.clientWidth, el.offsetWidth - borderX)
    : el.clientWidth
  const maxScrollLeft = Math.max(0, el.scrollWidth - effectiveViewportW)
  const canScrollX = maxScrollLeft > 1
  const hasRight = canScrollX && (el.scrollLeft < maxScrollLeft - 1)
  if (hasRight) {
    if (el.dataset.hasScrollRight !== '1') el.dataset.hasScrollRight = '1'
  } else if (el.dataset.hasScrollRight) {
    delete el.dataset.hasScrollRight
  }
}

function syncAllFreezeScrollStates(): void {
  for (const node of document.querySelectorAll<HTMLElement>(FREEZE_SCROLL_SELECTOR)) {
    syncFreezeScrollState(node)
  }
}

export function initAutoHideScrollbars(): void {
  if (initialized || typeof window === 'undefined' || typeof document === 'undefined') return
  initialized = true

  document.addEventListener('scroll', (event) => {
    const target = event.target === document
      ? document.scrollingElement
      : event.target
    if (!(target instanceof HTMLElement)) return
    syncFreezeScrollState(target)
    if (target.scrollHeight <= target.clientHeight + 1 && target.scrollWidth <= target.clientWidth + 1) {
      return
    }
    const entry = getEntry(target)
    entry.scrolling = true
    showScrollbar(target, entry)
    if (entry.idleTimer !== null) window.clearTimeout(entry.idleTimer)
    entry.idleTimer = window.setTimeout(() => {
      entry.idleTimer = null
      entry.scrolling = false
      scheduleFadeOut(target, entry)
    }, IDLE_HIDE_MS)
  }, { capture: true, passive: true })

  // Windows 鼠标 Shift + 滚轮横向滚动表格（类 Excel 横滑体验）
  document.addEventListener('wheel', (event) => {
    if (!event.shiftKey || event.ctrlKey || event.metaKey || event.altKey) return
    if (Math.abs(event.deltaY) <= Math.abs(event.deltaX)) return
    const origin = event.target instanceof Element ? event.target : null
    const container = origin?.closest<HTMLElement>(TABLE_SCROLL_SELECTOR)
    if (!container || container.scrollWidth <= container.clientWidth + 1) return
    const before = container.scrollLeft
    container.scrollLeft += event.deltaY
    if (container.scrollLeft !== before || event.deltaY !== 0) {
      event.preventDefault()
      syncFreezeScrollState(container)
    }
  }, { passive: false })

  let freezeRaf = 0
  const scheduleFreezeSync = () => {
    if (freezeRaf) return
    freezeRaf = window.requestAnimationFrame(() => {
      freezeRaf = 0
      syncAllFreezeScrollStates()
    })
  }
  window.addEventListener('resize', scheduleFreezeSync, { passive: true })
  if (typeof ResizeObserver === 'function') {
    freezeResizeObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        if (entry.target instanceof HTMLElement) syncFreezeScrollState(entry.target)
      }
    })
  }
  if (typeof MutationObserver === 'function') {
    new MutationObserver(scheduleFreezeSync).observe(document.documentElement, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['style', 'class'],
    })
  }
  scheduleFreezeSync()

  document.addEventListener('pointermove', (event) => {
    if (event.pointerType === 'touch') return
    lastPointer = { x: event.clientX, y: event.clientY, target: event.target }
    if (pointerRaf) return
    pointerRaf = window.requestAnimationFrame(() => {
      pointerRaf = 0
      const latest = lastPointer
      if (latest) updateEdgeHover(latest.target, latest.x, latest.y)
    })
  }, { passive: true })

  document.addEventListener('pointerdown', (event) => {
    if (event.pointerType === 'touch') return
    updateEdgeHover(event.target, event.clientX, event.clientY)
    for (const el of edgeElements) {
      const entry = getEntry(el)
      entry.dragging = true
      showScrollbar(el, entry)
    }
  }, { passive: true })

  const releaseDrag = () => {
    for (const el of [...activeElements]) {
      const entry = entries.get(el)
      if (!entry || !entry.dragging) continue
      entry.dragging = false
      scheduleFadeOut(el, entry)
    }
  }

  window.addEventListener('pointerup', releaseDrag, { passive: true })
  window.addEventListener('pointercancel', releaseDrag, { passive: true })

  document.addEventListener('pointerleave', () => {
    for (const el of [...edgeElements]) {
      edgeElements.delete(el)
      const entry = entries.get(el)
      if (entry) {
        entry.edge = false
        scheduleFadeOut(el, entry)
      }
    }
  }, { passive: true })

  window.addEventListener('blur', releaseDrag, { passive: true })
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) resetAll()
  })
}

initAutoHideScrollbars()
