import { describe, expect, it } from 'vitest'
import { hasActiveWindowCountdown, usageWindows } from './accounts-usage-windows-data'

describe('hasActiveWindowCountdown', () => {
  const observedAt = 1_800_000_000_000

  it('隐藏满额且重置时间仍贴近完整 7 天周期的滑动占位倒计时', () => {
    const rows = usageWindows({
      windows: [
        {
          key: 'secondary',
          window: 'weekly',
          remainingPercent: 100,
          windowSeconds: 604800,
          resetsAt: observedAt + 604_790_000,
        },
      ],
    }, observedAt)
    expect(rows).toHaveLength(1)
    expect(hasActiveWindowCountdown(rows[0], observedAt)).toBe(false)
  })

  it('展示满额但已明显开始倒计时的周限额（用量不足 1% 仍报 100%）', () => {
    const rows = usageWindows({
      windows: [
        {
          key: 'secondary',
          window: 'weekly',
          remainingPercent: 100,
          windowSeconds: 604800,
          resetsAt: observedAt + 600_000_000,
        },
      ],
    }, observedAt)
    expect(rows).toHaveLength(1)
    expect(hasActiveWindowCountdown(rows[0], observedAt)).toBe(true)
  })

  it('展示满额且后端已显式标记 countdownActive 的窗口', () => {
    const rows = usageWindows({
      windows: [
        {
          key: 'secondary',
          window: 'weekly',
          remainingPercent: 100,
          windowSeconds: 604800,
          resetsAt: observedAt + 604_795_000,
          countdownActive: true,
        },
      ],
    }, observedAt)
    expect(rows).toHaveLength(1)
    expect(hasActiveWindowCountdown(rows[0], observedAt)).toBe(true)
  })

  it('未满额窗口照常展示倒计时', () => {
    const rows = usageWindows({
      windows: [
        {
          key: 'secondary',
          window: 'weekly',
          remainingPercent: 99,
          windowSeconds: 604800,
          resetsAt: observedAt + 604_795_000,
        },
      ],
    }, observedAt)
    expect(rows).toHaveLength(1)
    expect(hasActiveWindowCountdown(rows[0], observedAt)).toBe(true)
  })
})
