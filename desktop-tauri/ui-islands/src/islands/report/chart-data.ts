import {
  TIP_DOT_FALLBACK, axisMax, parseDay,
  type StatsDay, type StatsHour, type StatsSlice, type StatsUsage,
} from '../report-charts'
import { t } from '../../i18n'
import { amount, measured } from './usage-data'

export type ChartMetric = 'tokens' | 'requests'
export type ModelSlice = { name: string; tokens: number; fill: string }
export type DailyTrendRow = {
  date: string; total: number; requests: number; usage: StatsUsage
  models: ModelSlice[]; segments: ModelSlice[]
  [key: `slot${number}`]: number
}
export type CacheTrendRow = {
  hour: string; rate: number | null; totalTokens: number | null; hitTokens: number; inputTokens: number
  tokensPerSec: number | null; speedDecodeTokens: number; speedDecodeMs: number; speedSamples: number
  hasSpeedField: boolean
  used: boolean; models: ModelSlice[]; usage: StatsUsage
}
export type ModelLegendRow = { name: string; fill: string }

export function modelSlices(list: StatsSlice[] | undefined, colors: Map<string, string>, metric: ChartMetric = 'tokens'): ModelSlice[] {
  const rows = new Map<string, ModelSlice>()
  for (const item of Array.isArray(list) ? list : []) {
    const name = String(item?.label ?? item?.model ?? '').trim() || t('未知模型')
    const tokens = amount(item?.[metric])
    if (!tokens) continue
    const previous = rows.get(name)
    if (previous) previous.tokens += tokens
    else rows.set(name, { name, tokens, fill: colors.get(name) || TIP_DOT_FALLBACK })
  }
  return [...rows.values()].sort((left, right) => right.tokens - left.tokens || left.name.localeCompare(right.name))
}

/** 堆叠柱状图单日可见层数上限：长跨度每根柱子极窄，超过前 5 层合并入「其他」可显著降低 SVG 节点数。 */
const LONG_SPAN_DAYS = 45
const LONG_SPAN_MAX_STACKS = 5
const SHORT_SPAN_MAX_STACKS = 8

function compactBarSegments(segments: ModelSlice[], maxVisible: number): ModelSlice[] {
  if (segments.length <= maxVisible) return segments
  const head = segments.slice(0, maxVisible)
  const restTokens = segments.slice(maxVisible).reduce((sum, item) => sum + item.tokens, 0)
  if (restTokens <= 0) return head
  const otherLabel = t('其他')
  const existing = head.find(item => item.name === otherLabel)
  if (existing) {
    existing.tokens += restTokens
    return head
  }
  return [...head, { name: otherLabel, tokens: restTokens, fill: TIP_DOT_FALLBACK }]
}

export function dailyTrendData(series: StatsDay[], colors: Map<string, string>, unknownLabel = t('未知模型'), metric: ChartMetric = 'tokens'): DailyTrendRow[] {
  const maxVisible = series.length > LONG_SPAN_DAYS ? LONG_SPAN_MAX_STACKS : SHORT_SPAN_MAX_STACKS
  return series.map(day => {
    const total = amount(day[metric])
    const models = modelSlices(day.models, colors, metric)
    const sum = models.reduce((value, model) => value + model.tokens, 0)
    const segments = models.map(model => ({ ...model }))
    if (sum < total) {
      const unknown = segments.find(model => model.name === unknownLabel)
      if (unknown) unknown.tokens += total - sum
      else segments.push({ name: unknownLabel, tokens: total - sum, fill: colors.get(unknownLabel) || TIP_DOT_FALLBACK })
    } else if (sum > total) {
      // 明细与合计不一致时仍以合计画柱，提示框保留原始分项读数。
      segments.splice(0, segments.length, { name: metric === 'tokens' ? t('总 Token') : t('总请求数'), tokens: total, fill: TIP_DOT_FALLBACK })
    }
    segments.sort((left, right) => right.tokens - left.tokens || left.name.localeCompare(right.name))
    const positiveSegments = compactBarSegments(segments.filter(model => model.tokens > 0), maxVisible)
    const row: DailyTrendRow = {
      date: String(day.date || ''), total, requests: amount(day.requests), models,
      usage: { ...day, totalTokens: amount(day.tokens) },
      segments: positiveSegments,
    }
    row.segments.forEach((model, index) => { row[`slot${index}`] = model.tokens })
    return row
  })
}

export function dailyModelLegend(rows: DailyTrendRow[], colors: Map<string, string>): ModelLegendRow[] {
  const used = new Map<string, string>()
  for (const row of rows) {
    const source = row.models.length ? row.models : row.segments
    for (const model of source) used.set(model.name, model.fill)
  }
  const legend: ModelLegendRow[] = []
  for (const [name, fill] of colors) {
    if (!used.has(name)) continue
    legend.push({ name, fill })
    used.delete(name)
  }
  for (const [name, fill] of used) legend.push({ name, fill })
  return legend
}

export function cacheTrendData(series: StatsHour[], colors: Map<string, string>): CacheTrendRow[] {
  return series.map(hour => {
    const hitTokens = amount(hour.hitTokens)
    const inputTokens = amount(hour.inputTokens)
    const used = inputTokens > 0
    const rawSpeed = measured(hour.tokensPerSec)
    const speedDecodeTokens = amount(hour.speedDecodeTokens)
    const speedDecodeMs = amount(hour.speedDecodeMs)
    const speedSamples = amount(hour.speedSamples)
    const tokensPerSec = rawSpeed !== null && rawSpeed > 0
      ? rawSpeed
      : speedDecodeTokens > 0 && speedDecodeMs > 0
        ? Math.round((speedDecodeTokens * 1000 / speedDecodeMs) * 10) / 10
        : null
    const hasSpeedField = hour.tokensPerSec !== undefined || hour.speedSamples !== undefined
    return {
      hour: String(hour.hour || ''), rate: used ? amount(hour.rate) : null,
      totalTokens: used ? amount(hour.totalTokens) : null, hitTokens, inputTokens,
      tokensPerSec, speedDecodeTokens, speedDecodeMs, speedSamples, hasSpeedField, used,
      models: modelSlices(hour.models, colors),
      usage: {
        ...hour, promptTokens: inputTokens, cacheReadTokens: hitTokens,
        completionTokens: measured(hour.completionTokens),
        cacheRate: inputTokens ? hitTokens / inputTokens : null,
      },
    }
  })
}

export function chartAxis(peak: number, minimum = 0) {
  const max = Math.max(minimum, axisMax(peak > 0 ? peak : minimum || 1))
  return { max, ticks: Array.from({ length: 5 }, (_, index) => max * index / 4) }
}

export function dateTick(value: string): string {
  const day = parseDay(value)
  return `${day.getMonth() + 1}/${day.getDate()}`
}
