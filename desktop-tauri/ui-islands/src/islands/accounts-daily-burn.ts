import type { AccountRecord } from './accounts-shared'

export type DailyBurnSampleKind = 'first' | 'burn' | 'gain' | 'reset' | 'unchanged'

export type DailyBurnSample = {
  at: number
  kind: DailyBurnSampleKind
  delta?: number
  balance: number
}

export type DailyBurnSummary = {
  status: 'normal' | 'sampling'
  used: number
  added: number
  resets: number
  unit: string
  firstAt: number
  firstBalance: number
  currentAt: number
  currentBalance: number
  samples: DailyBurnSample[]
}

export type GroupDailyBurnSummary = {
  used: number
  counted: number
  sampling: number
  total: number
  unit: string
  lowEstimate: boolean
}

const burnMap = new Map<string, DailyBurnSummary>()
const burnRawMap = new Map<string, string>()
let lastServerRev = 0
let revision = 0

export function dailyBurnRevision(): number {
  return revision
}

export function dailyBurnOf(accountId: string): DailyBurnSummary | undefined {
  return burnMap.get(accountId)
}

function finiteNumber(value: unknown, fallback = 0): number {
  const num = Number(value)
  return Number.isFinite(num) ? num : fallback
}

function parseSample(raw: unknown): DailyBurnSample | null {
  if (!raw || typeof raw !== 'object') return null
  const item = raw as Record<string, unknown>
  const at = finiteNumber(item.at, 0)
  const balance = finiteNumber(item.balance, Number.NaN)
  const kind = String(item.kind || '') as DailyBurnSampleKind
  if (at <= 0 || !Number.isFinite(balance)) return null
  if (kind !== 'first' && kind !== 'burn' && kind !== 'gain' && kind !== 'reset' && kind !== 'unchanged') {
    return null
  }
  const delta = item.delta === undefined || item.delta === null ? undefined : finiteNumber(item.delta, Number.NaN)
  return {
    at,
    kind,
    balance,
    delta: delta !== undefined && Number.isFinite(delta) ? delta : undefined,
  }
}

function parseSummary(raw: unknown): DailyBurnSummary | null {
  if (!raw || typeof raw !== 'object') return null
  const item = raw as Record<string, unknown>
  const status = item.status === 'sampling' ? 'sampling' : item.status === 'normal' ? 'normal' : null
  if (!status) return null
  const samples = Array.isArray(item.samples)
    ? item.samples.map(parseSample).filter((row): row is DailyBurnSample => row !== null)
    : []
  return {
    status,
    used: Math.max(0, finiteNumber(item.used, 0)),
    added: Math.max(0, finiteNumber(item.added, 0)),
    resets: Math.max(0, Math.round(finiteNumber(item.resets, 0))),
    unit: String(item.unit || '').trim(),
    firstAt: finiteNumber(item.firstAt, 0),
    firstBalance: finiteNumber(item.firstBalance, 0),
    currentAt: finiteNumber(item.currentAt, 0),
    currentBalance: finiteNumber(item.currentBalance, 0),
    samples,
  }
}

export function applyDailyBurnSnapshot(
  snapshot: {
    dailyBurn?: Record<string, unknown>
    dailyBurnRev?: unknown
    partial?: boolean
  } | null | undefined,
): boolean {
  const payload = snapshot?.dailyBurn
  if (!payload || typeof payload !== 'object' || Array.isArray(payload)) return false
  const serverRev = Number(snapshot?.dailyBurnRev) || 0
  if (!snapshot?.partial && serverRev > 0 && serverRev === lastServerRev && burnMap.size > 0) {
    return false
  }
  if (serverRev > 0) lastServerRev = serverRev

  const freshKeys = new Set<string>()
  let changed = false

  for (const [id, raw] of Object.entries(payload)) {
    const parsed = parseSummary(raw)
    if (!parsed) continue
    freshKeys.add(id)
    const serialized = JSON.stringify(parsed)
    if (burnRawMap.get(id) !== serialized) {
      burnMap.set(id, parsed)
      burnRawMap.set(id, serialized)
      changed = true
    }
  }

  if (!snapshot?.partial) {
    for (const id of [...burnMap.keys()]) {
      if (freshKeys.has(id)) continue
      burnMap.delete(id)
      burnRawMap.delete(id)
      changed = true
    }
  }

  if (changed) revision++
  return changed
}

export function pruneDailyBurn(validIds: Set<string>): boolean {
  let touched = false
  for (const id of [...burnMap.keys()]) {
    if (validIds.has(id)) continue
    burnMap.delete(id)
    burnRawMap.delete(id)
    touched = true
  }
  if (touched) revision++
  return touched
}

export function groupDailyBurnOf(members: readonly AccountRecord[]): GroupDailyBurnSummary | null {
  let used = 0
  let counted = 0
  let sampling = 0
  let lowEstimate = false
  let unit = ''

  for (const account of members) {
    const item = burnMap.get(account.id)
    if (!item) continue
    if (item.status === 'sampling') {
      sampling++
      if (!unit && item.unit) unit = item.unit
      continue
    }
    if (unit && item.unit && unit !== item.unit) continue
    if (!unit && item.unit) unit = item.unit
    used += item.used
    if (item.resets > 0) lowEstimate = true
    counted++
  }

  if (counted === 0 && sampling === 0) return null
  return {
    used: Number(used.toFixed(2)),
    counted,
    sampling,
    total: members.length,
    unit,
    lowEstimate,
  }
}

export function compareByDailyBurnDesc(left: AccountRecord, right: AccountRecord): number {
  const a = burnMap.get(left.id)
  const b = burnMap.get(right.id)
  const av = a?.status === 'normal' ? a.used : a?.status === 'sampling' ? -0.5 : -1
  const bv = b?.status === 'normal' ? b.used : b?.status === 'sampling' ? -0.5 : -1
  return bv - av
}
