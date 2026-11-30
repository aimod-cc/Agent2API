export type ParallelSpreadMode = 'queue_order' | 'prefer_cross_provider' | 'cross_provider_only'
export type ParallelTriggerMode = 'immediate' | 'hedged'

export type ParallelOverride = {
  concurrency: number
  refillAttempts: number
  triggerMode: ParallelTriggerMode
  hedgeDelaySeconds: number
}

export type ParallelSettings = {
  enabled: boolean
  concurrency: number
  refillAttempts: number
  refillIntervalSeconds: number
  spreadMode: ParallelSpreadMode
  triggerMode: ParallelTriggerMode
  hedgeDelaySeconds: number
  bypassWhenStickyHit: boolean
  enabledTargets: string[]
  overrides: Record<string, ParallelOverride>
}

export type ParallelCandidate = {
  id: string
  name: string
  providerId: string
  providerLabel: string
}

export type ParallelTarget = {
  id: string
  kind: 'model' | 'group'
  groupId?: string
  label: string
  modelId: string
  providerCount: number
  accountCount: number
  candidates: ParallelCandidate[]
  missing?: boolean
}

export type ParallelPolicyView = {
  settings: ParallelSettings
  defaults: ParallelSettings
  revision: string
  configured: boolean
  targets: ParallelTarget[]
  modelLastUsed?: Record<string, number>
}

export type ParallelPolicyApi = {
  load(): Promise<ParallelPolicyView>
  save(payload: { settings: ParallelSettings; revision: string }): Promise<ParallelPolicyView>
}

export type ParallelTranslate = (key: string, params?: Record<string, string | number>) => string

export const PARALLEL_POLICY_CHANGED = 'wb:routing-parallel-changed'

export type ParallelSimScenario = 'slow-first' | 'rate-limit-refill' | 'all-failed'

export type ParallelSimLane = {
  id: string
  batchLabel: string
  accountName: string
  providerLabel: string
  startSec: number
  endSec: number
  status: 'winner' | 'cancelled' | 'rate-limit' | 'error'
  statusText: string
  detail: string
}

export type ParallelSimResult = {
  active: boolean
  tone: 'ok' | 'warn' | 'muted'
  headline: string
  summary: string
  initialCount: number
  maxAttempts: number
  costLabel: string
  maxTimelineSec: number
  lanes: ParallelSimLane[]
}

export function parallelTargetLookupKey(key: string): string {
  const trimmed = key.trim()
  if (trimmed.startsWith('model:')) return `model:${trimmed.slice(6).trim().toLowerCase()}`
  return trimmed
}

export function modelTargetId(model: string): string {
  return `model:${model.trim()}`
}

export function groupTargetId(groupId: string): string {
  return `group:${groupId.trim()}`
}

export function isTargetEnabled(settings: ParallelSettings, targetId: string): boolean {
  const lookup = parallelTargetLookupKey(targetId)
  return settings.enabledTargets.some(item => parallelTargetLookupKey(item) === lookup)
}

export function findTargetOverride(
  settings: ParallelSettings,
  targetId: string,
): ParallelOverride | undefined {
  const lookup = parallelTargetLookupKey(targetId)
  for (const [key, value] of Object.entries(settings.overrides || {})) {
    if (parallelTargetLookupKey(key) === lookup) return value
  }
  return undefined
}

export function effectiveParallelFor(settings: ParallelSettings, targetId: string) {
  const enabled = settings.enabled && isTargetEnabled(settings, targetId)
  const override = findTargetOverride(settings, targetId)
  return {
    enabled,
    listed: isTargetEnabled(settings, targetId),
    isOverride: Boolean(override),
    concurrency: override ? override.concurrency : settings.concurrency,
    refillAttempts: override ? override.refillAttempts : settings.refillAttempts,
    triggerMode: override ? override.triggerMode : settings.triggerMode,
    hedgeDelaySeconds: override ? override.hedgeDelaySeconds : settings.hedgeDelaySeconds,
  }
}

export function summarizeTargetParallel(
  settings: ParallelSettings,
  targetId: string,
  t: ParallelTranslate,
): string {
  if (!settings.enabled || !isTargetEnabled(settings, targetId)) return t('未开启')
  const eff = effectiveParallelFor(settings, targetId)
  const prefix = eff.triggerMode === 'hedged'
    ? t('{sec}s 后补发至 ', { sec: eff.hedgeDelaySeconds })
    : ''
  const refill = eff.refillAttempts > 0
    ? t(' · 补位 {n} 次', { n: eff.refillAttempts })
    : t(' · 不补位')
  return `${prefix}${t('{n} 路', { n: eff.concurrency })}${refill}`
}

export function withTargetOverride(
  settings: ParallelSettings,
  targetId: string,
  enabled: boolean,
  override: ParallelOverride | null,
): ParallelSettings {
  const lookup = parallelTargetLookupKey(targetId)
  const nextTargets = settings.enabledTargets.filter(item => parallelTargetLookupKey(item) !== lookup)
  if (enabled) nextTargets.push(targetId)

  const nextOverrides: Record<string, ParallelOverride> = {}
  for (const [key, value] of Object.entries(settings.overrides || {})) {
    if (parallelTargetLookupKey(key) !== lookup) nextOverrides[key] = value
  }
  if (enabled && override) nextOverrides[targetId] = override

  return {
    ...settings,
    enabledTargets: nextTargets,
    overrides: nextOverrides,
  }
}

export function parallelPolicyValidation(settings: ParallelSettings, t: ParallelTranslate): string {
  if (!Number.isInteger(settings.concurrency) || settings.concurrency < 2 || settings.concurrency > 10) {
    return t('同时发起路数需在 2 到 10 之间')
  }
  if (!Number.isInteger(settings.refillAttempts) || settings.refillAttempts < 0 || settings.refillAttempts > 20) {
    return t('失败补位次数需在 0 到 20 之间')
  }
  if (!Number.isInteger(settings.refillIntervalSeconds) || settings.refillIntervalSeconds < 0 || settings.refillIntervalSeconds > 30) {
    return t('补位间隔需在 0 到 30 秒之间')
  }
  if (!Number.isInteger(settings.hedgeDelaySeconds) || settings.hedgeDelaySeconds < 1 || settings.hedgeDelaySeconds > 30) {
    return t('首字等待阈值需在 1 到 30 秒之间')
  }
  return ''
}

export function selectOrderedPreviewCandidates(
  candidates: ParallelCandidate[],
  spreadMode: ParallelSpreadMode,
): ParallelCandidate[] {
  if (spreadMode === 'queue_order') return candidates
  const firstPerProvider: ParallelCandidate[] = []
  const extras: ParallelCandidate[] = []
  const seen = new Set<string>()
  for (const item of candidates) {
    if (!seen.has(item.providerId)) {
      seen.add(item.providerId)
      firstPerProvider.push(item)
    } else {
      extras.push(item)
    }
  }
  if (spreadMode === 'cross_provider_only') return firstPerProvider
  return [...firstPerProvider, ...extras]
}

export function simulateParallel(
  settings: ParallelSettings,
  target: ParallelTarget | undefined,
  scenario: ParallelSimScenario,
  t: ParallelTranslate,
): ParallelSimResult {
  if (!target) {
    return {
      active: false,
      tone: 'muted',
      headline: t('暂无可推演的模型或路由组'),
      summary: t('添加可用账号并启用模型后，这里会按真实路由顺序推演并发过程。'),
      initialCount: 1,
      maxAttempts: 1,
      costLabel: t('1x（串行）'),
      maxTimelineSec: 4,
      lanes: [],
    }
  }

  const eff = effectiveParallelFor(settings, target.id)
  const fallbackCandidates: ParallelCandidate[] = target.candidates.length
    ? target.candidates
    : [{ id: 'demo-1', name: t('默认候选'), providerId: 'default', providerLabel: t('默认提供商') }]
  const pool = selectOrderedPreviewCandidates(fallbackCandidates, settings.spreadMode)

  if (!settings.enabled) {
    return {
      active: false,
      tone: 'muted',
      headline: t('总开关已关闭 · 走常规串行'),
      summary: t('开启上方总开关后，名单内的模型才会使用并发请求。'),
      initialCount: 1,
      maxAttempts: 1,
      costLabel: t('1x（串行）'),
      maxTimelineSec: 4,
      lanes: [
        {
          id: 'serial-off',
          batchLabel: t('单路请求'),
          accountName: pool[0].name,
          providerLabel: pool[0].providerLabel,
          startSec: 0,
          endSec: 2.0,
          status: 'winner',
          statusText: t('成功'),
          detail: t('常规单路发送，失败后按错误处理规则串行换号。'),
        },
      ],
    }
  }

  if (!eff.listed) {
    return {
      active: false,
      tone: 'muted',
      headline: t('{name} 未开启并发 · 走常规串行', { name: target.label }),
      summary: t('在左侧生效范围中开启该项，即可查看并发推演效果。'),
      initialCount: 1,
      maxAttempts: 1,
      costLabel: t('1x（串行）'),
      maxTimelineSec: 4,
      lanes: [
        {
          id: 'serial-unlisted',
          batchLabel: t('单路请求'),
          accountName: pool[0].name,
          providerLabel: pool[0].providerLabel,
          startSec: 0,
          endSec: 2.0,
          status: 'winner',
          statusText: t('成功'),
          detail: t('未加入生效范围，继续按常规串行路由执行。'),
        },
      ],
    }
  }

  if (target.accountCount < 2 || pool.length < 2) {
    return {
      active: false,
      tone: 'warn',
      headline: t('可用候选不足 2 个 · 自动退回单路'),
      summary: settings.spreadMode === 'cross_provider_only'
        ? t('当前“仅不同提供商”规则下只有 1 家可用提供商，系统会自动单路发送，不会重复请求同一提供商。')
        : t('该项当前可用账号不足 2 个，无法发起多路并发。'),
      initialCount: 1,
      maxAttempts: 1,
      costLabel: t('1x（自动回退）'),
      maxTimelineSec: 4,
      lanes: [
        {
          id: 'single-1',
          batchLabel: t('单路请求'),
          accountName: pool[0].name,
          providerLabel: pool[0].providerLabel,
          startSec: 0,
          endSec: 1.8,
          status: 'winner',
          statusText: t('成功'),
          detail: t('候选不足时安全退回单路，不报错、不重复发。'),
        },
      ],
    }
  }

  const initialCount = Math.min(eff.concurrency, pool.length)
  const maxAttempts = initialCount + eff.refillAttempts
  const isHedged = eff.triggerMode === 'hedged'
  const delay = isHedged ? eff.hedgeDelaySeconds : 0
  const costLabel = isHedged
    ? t('常规 1x · 超时后 ≤ {n}x', { n: initialCount })
    : t('单次首发 {n}x', { n: initialCount })

  if (scenario === 'slow-first') {
    const winTime = isHedged ? Number((delay + 0.9).toFixed(1)) : 0.9
    const lanes: ParallelSimLane[] = pool.slice(0, initialCount).map((acc, idx) => {
      if (idx === 1) {
        return {
          id: `lane-${idx}`,
          batchLabel: isHedged ? t('超时补发') : t('首发 #{n}', { n: 2 }),
          accountName: acc.name,
          providerLabel: acc.providerLabel,
          startSec: isHedged ? delay : 0,
          endSec: winTime,
          status: 'winner',
          statusText: t('胜出 · {sec}s', { sec: winTime }),
          detail: t('最先返回有效首字，立即锁定输出并交付给客户端。'),
        }
      }
      return {
        id: `lane-${idx}`,
        batchLabel: idx === 0 ? t('首发 #{n}', { n: 1 }) : isHedged ? t('超时补发') : t('首发 #{n}', { n: idx + 1 }),
        accountName: acc.name,
        providerLabel: acc.providerLabel,
        startSec: idx === 0 ? 0 : (isHedged ? delay : 0),
        endSec: winTime,
        status: 'cancelled',
        statusText: t('已取消'),
        detail: idx === 0
          ? t('响应偏慢，收到胜出通知后立即中止连接；不计入失败统计。')
          : t('其余在途路同步中止；不计入失败统计。'),
      }
    })
    return {
      active: true,
      tone: 'ok',
      headline: t('{name} 率先响应 · 耗时 {sec}s', { name: pool[1].name, sec: winTime }),
      summary: isHedged
        ? t('首路超过 {delay}s 无响应后自动补发 {more} 路，补发路更快返回，立即取消其余在途请求。', { delay, more: initialCount - 1 })
        : t('同时发出 {n} 路，第 2 路先返回首字，已立即取消其余 {rest} 路在途请求。', { n: initialCount, rest: initialCount - 1 }),
      initialCount,
      maxAttempts,
      costLabel,
      maxTimelineSec: Math.max(4, Math.ceil(winTime + 1.2)),
      lanes,
    }
  }

  if (scenario === 'rate-limit-refill') {
    const failSec = 0.6
    const refillStart = Number((failSec + settings.refillIntervalSeconds).toFixed(1))
    const canRefill = eff.refillAttempts > 0 && pool.length > initialCount
    const lanes: ParallelSimLane[] = [
      {
        id: 'rl-0',
        batchLabel: t('首发 #{n}', { n: 1 }),
        accountName: pool[0].name,
        providerLabel: pool[0].providerLabel,
        startSec: 0,
        endSec: failSec,
        status: 'rate-limit',
        statusText: t('429 限流'),
        detail: canRefill
          ? settings.refillIntervalSeconds > 0
            ? t('返回 429，等待 {sec}s 后触发补位。', { sec: settings.refillIntervalSeconds })
            : t('返回 429，立即触发补位，不影响其他在途路。')
          : t('返回 429，当前未开启补位或无多余候选。'),
      },
    ]
    const refillWinTime = canRefill
      ? Number((refillStart + 0.8).toFixed(1))
      : Number((isHedged ? delay + 1.1 : 1.4).toFixed(1))

    for (let idx = 1; idx < initialCount; idx++) {
      const acc = pool[idx]
      const start = isHedged ? Math.min(delay, failSec) : 0
      const winsWithoutRefill = !canRefill && idx === 1
      lanes.push({
        id: `rl-${idx}`,
        batchLabel: isHedged ? t('补发') : t('首发 #{n}', { n: idx + 1 }),
        accountName: acc.name,
        providerLabel: acc.providerLabel,
        startSec: start,
        endSec: refillWinTime,
        status: winsWithoutRefill ? 'winner' : 'cancelled',
        statusText: winsWithoutRefill ? t('胜出 · {sec}s', { sec: refillWinTime }) : t('已取消'),
        detail: winsWithoutRefill
          ? t('未补位情况下由同批另一路成功返回。')
          : t('在补位路率先成功后立即中止，不计失败。'),
      })
    }

    if (canRefill) {
      const refillAcc = pool[initialCount]
      lanes.push({
        id: 'rl-refill',
        batchLabel: t('补位 #{n}', { n: 1 }),
        accountName: refillAcc.name,
        providerLabel: refillAcc.providerLabel,
        startSec: refillStart,
        endSec: refillWinTime,
        status: 'winner',
        statusText: t('补位胜出 · {sec}s', { sec: refillWinTime }),
        detail: t('顶替 429 失败槽位并发出，率先成功返回结果。'),
      })
    }

    return {
      active: true,
      tone: 'ok',
      headline: canRefill
        ? t('补位路 {name} 胜出 · 耗时 {sec}s', { name: pool[initialCount].name, sec: refillWinTime })
        : t('{name} 胜出 · 耗时 {sec}s', { name: pool[1].name, sec: refillWinTime }),
      summary: canRefill
        ? t('首发第 1 路遇到 429 后自动补位下一个候选，整个过程对客户端完全无感。')
        : t('首发第 1 路遇到 429，因无补位名额，由同批并发的其余路完成兜底。'),
      initialCount,
      maxAttempts,
      costLabel,
      maxTimelineSec: Math.max(4, Math.ceil(refillWinTime + 1.2)),
      lanes,
    }
  }

  const usedCount = Math.min(maxAttempts, pool.length)
  const lanes: ParallelSimLane[] = pool.slice(0, usedCount).map((acc, idx) => {
    const isInitial = idx < initialCount
    const startSec = isInitial
      ? (isHedged && idx > 0 ? delay : 0)
      : Number((0.9 + (idx - initialCount) * (0.6 + settings.refillIntervalSeconds)).toFixed(1))
    const endSec = Number((startSec + 0.8 + (idx % 2) * 0.3).toFixed(1))
    const isRate = idx % 2 === 0
    return {
      id: `fail-${idx}`,
      batchLabel: isInitial ? t('首发 #{n}', { n: idx + 1 }) : t('补位 #{n}', { n: idx - initialCount + 1 }),
      accountName: acc.name,
      providerLabel: acc.providerLabel,
      startSec,
      endSec,
      status: isRate ? 'rate-limit' : 'error',
      statusText: isRate ? t('429 限流') : t('503 上游异常'),
      detail: t('真实上游失败，记录到尝试明细供回放排查。'),
    }
  })
  const maxEnd = Math.max(...lanes.map(l => l.endSec), 3)
  return {
    active: true,
    tone: 'warn',
    headline: t('尝试 {n} 路后全部失败 · 返回真实上游错误', { n: usedCount }),
    summary: t('所有候选与补位机会耗尽后，返回最具代表性的真实上游报错（不返回取消异常），方便排查。'),
    initialCount,
    maxAttempts,
    costLabel,
    maxTimelineSec: Math.max(4, Math.ceil(maxEnd + 0.8)),
    lanes,
  }
}
