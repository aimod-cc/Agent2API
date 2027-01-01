import { describe, expect, it } from 'vitest'
import { shouldShowColdSkeleton } from './accounts-loading-skeleton'

describe('账号列表冷骨架判定', () => {
  const base = {
    loaded: true,
    hasError: false,
    foregroundLoading: false,
    visibleRows: 3,
    total: 3,
  }

  it('首次进入（尚无快照）且无错误时显示冷骨架', () => {
    expect(shouldShowColdSkeleton({ ...base, loaded: false, visibleRows: 0, total: 0 })).toBe(true)
  })

  it('首次进入但已有错误时不显示冷骨架', () => {
    expect(shouldShowColdSkeleton({ ...base, loaded: false, hasError: true, visibleRows: 0, total: 0 })).toBe(false)
  })

  it('后台增量同步（非前台加载）不显示冷骨架', () => {
    // 分组全折叠 / 当前页瞬态无可见行：当前没有可见行，但后台刷新不应把整表闪成骨架
    expect(shouldShowColdSkeleton({ ...base, foregroundLoading: false, visibleRows: 0, total: 12 })).toBe(false)
  })

  it('前台加载且当前无可见行、总数大于 0 时显示冷骨架', () => {
    expect(shouldShowColdSkeleton({ ...base, foregroundLoading: true, visibleRows: 0, total: 12 })).toBe(true)
  })

  it('前台加载但已有可见行时不显示冷骨架', () => {
    expect(shouldShowColdSkeleton({ ...base, foregroundLoading: true, visibleRows: 2, total: 12 })).toBe(false)
  })

  it('无可见行且总数为 0 时不显示冷骨架', () => {
    expect(shouldShowColdSkeleton({ ...base, foregroundLoading: true, visibleRows: 0, total: 0 })).toBe(false)
  })
})
