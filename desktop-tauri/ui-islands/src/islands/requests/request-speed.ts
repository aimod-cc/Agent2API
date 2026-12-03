import { t } from '../../i18n'

export type SpeedInput = {
  durationMs?: unknown
  firstResponseMs?: unknown
  completionTokens?: unknown
  reasoningTokens?: unknown
  isStream?: boolean | null
  decodeTokens?: unknown
  decodeMs?: unknown
  origin?: string
}

export type SpeedTone = 'good' | 'info' | 'warn' | 'bad' | ''

export type SpeedReason =
  | 'exact'
  | 'estimated_local'
  | 'legacy'
  | 'non_stream'
  | 'unmeasurable'
  | 'no_data'

export type StreamState = 'stream' | 'non_stream' | 'unknown'

export type SpeedMeasurement = {
  rate: number | null
  text: string
  estimated: boolean
  reason: SpeedReason
  decodeTokens: number | null
  decodeMs: number | null
  reasoningTokens: number
  excludedReasoning: boolean
}

export const SPEED_HEADER_TIP = t(
  '传输方式（流式 / 非流式）与流式输出生成速度；非流式整包返回不计算吐字速度',
)

const MIN_DECODE_TOKENS = 20
const MIN_DECODE_MS = 200
const MAX_DECODE_TPS = 10_000
const HELD_SHARE = 4
const HELD_WINDOW_MS = 1_000
const LOCAL_EXACT_MIN_TOKENS = 40
const LOCAL_EXACT_MIN_MS = 400
const LOCAL_HELD_WINDOW_MS = 400
const LOCAL_BURST_MAX_TPS = 1_500
const LOCAL_E2E_MIN_TOKENS = 200
const LOCAL_E2E_MIN_MS = 1_000

function positiveNumber(value: unknown): number | null {
  const num = Number(value)
  return Number.isFinite(num) && num > 0 ? num : null
}

/** 统一判定请求传输方式，与后端统计 SQL 口径一致 */
export function resolveStreamState(entry: SpeedInput): StreamState {
  if (entry.isStream === true) return 'stream'
  if (entry.isStream === false) return 'non_stream'
  const first = positiveNumber(entry.firstResponseMs)
  const duration = positiveNumber(entry.durationMs)
  if (first !== null && duration !== null && duration > first) return 'stream'
  return 'unknown'
}

function formatRateNumber(rate: number): string {
  return rate >= 100 ? String(Math.round(rate)) : rate.toFixed(1)
}

function emptyMeasurement(reason: SpeedReason, reasoningTokens = 0): SpeedMeasurement {
  return {
    rate: null,
    text: '',
    estimated: false,
    reason,
    decodeTokens: null,
    decodeMs: null,
    reasoningTokens,
    excludedReasoning: false,
  }
}

export function measureRequestSpeed(entry: SpeedInput): SpeedMeasurement {
  const completion = positiveNumber(entry.completionTokens) ?? 0
  const reasoning = positiveNumber(entry.reasoningTokens) ?? 0

  // 1. 服务端已确认非流式（schema v39+）：直接不计算生成速度
  if (entry.isStream === false) {
    return emptyMeasurement('non_stream', reasoning)
  }

  // 2. 服务端已采样流式请求（schema v39+）：完全采信后端精准测速结果，不再用总耗时兜底
  if (entry.isStream === true) {
    const decodeTokens = positiveNumber(entry.decodeTokens)
    const decodeMs = positiveNumber(entry.decodeMs)
    if (decodeTokens === null || decodeMs === null) {
      return emptyMeasurement(completion > 0 ? 'unmeasurable' : 'no_data', reasoning)
    }
    const rate = decodeTokens / (decodeMs / 1000)
    if (!Number.isFinite(rate) || rate <= 0 || rate > MAX_DECODE_TPS) {
      return emptyMeasurement('unmeasurable', reasoning)
    }
    return {
      rate,
      text: `${formatRateNumber(rate)} tok/s`,
      estimated: false,
      reason: 'exact',
      decodeTokens,
      decodeMs,
      reasoningTokens: reasoning,
      excludedReasoning: reasoning > 0 && decodeTokens < completion,
    }
  }

  const duration = positiveNumber(entry.durationMs)
  if (completion <= 0 || duration === null) {
    return emptyMeasurement('no_data', reasoning)
  }
  const first = positiveNumber(entry.firstResponseMs)

  // 3. 本机直连（本地日志采集，带 ≈ 估算标记）
  if (entry.origin === 'local_direct') {
    if (first !== null && first < duration) {
      const genMs = duration - first
      const burst = genMs < LOCAL_HELD_WINDOW_MS && first > genMs * HELD_SHARE
      if (!burst && completion >= LOCAL_EXACT_MIN_TOKENS && genMs >= LOCAL_EXACT_MIN_MS) {
        const rate = completion / (genMs / 1000)
        if (
          Number.isFinite(rate)
          && rate > 0
          && !(genMs < HELD_WINDOW_MS && rate > LOCAL_BURST_MAX_TPS)
          && rate <= MAX_DECODE_TPS
        ) {
          return {
            rate,
            text: `≈ ${formatRateNumber(rate)} tok/s`,
            estimated: true,
            reason: 'estimated_local',
            decodeTokens: completion,
            decodeMs: genMs,
            reasoningTokens: reasoning,
            excludedReasoning: false,
          }
        }
      }
      return emptyMeasurement('unmeasurable', reasoning)
    }
    if (completion >= LOCAL_E2E_MIN_TOKENS && duration >= LOCAL_E2E_MIN_MS) {
      const rate = completion / (duration / 1000)
      if (Number.isFinite(rate) && rate > 0 && rate <= MAX_DECODE_TPS) {
        return {
          rate,
          text: `≈ ${formatRateNumber(rate)} tok/s`,
          estimated: true,
          reason: 'estimated_local',
          decodeTokens: completion,
          decodeMs: duration,
          reasoningTokens: reasoning,
          excludedReasoning: false,
        }
      }
    }
    return emptyMeasurement('unmeasurable', reasoning)
  }

  // 4. v39 之前的历史网关记录：去掉「不足总用时一半退回总用时」的失真规则，
  //    统一仅在有首响且满足最小输出、最小窗口与防突发条件时推算。
  if (first === null || first >= duration) {
    return emptyMeasurement('unmeasurable', reasoning)
  }
  const genMs = duration - first
  const burst = genMs < HELD_WINDOW_MS && first > genMs * HELD_SHARE
  if (burst || completion < MIN_DECODE_TOKENS || genMs < MIN_DECODE_MS) {
    return emptyMeasurement('unmeasurable', reasoning)
  }
  const rate = completion / (genMs / 1000)
  if (!Number.isFinite(rate) || rate <= 0 || rate > MAX_DECODE_TPS) {
    return emptyMeasurement('unmeasurable', reasoning)
  }
  return {
    rate,
    text: `${formatRateNumber(rate)} tok/s`,
    estimated: false,
    reason: 'legacy',
    decodeTokens: completion,
    decodeMs: genMs,
    reasoningTokens: reasoning,
    excludedReasoning: false,
  }
}

export function speedTone(rate: number | null): SpeedTone {
  if (rate === null) return ''
  if (rate >= 60) return 'good'
  if (rate >= 30) return 'info'
  if (rate >= 15) return 'warn'
  return 'bad'
}

export function speedDetailHint(
  info: SpeedMeasurement,
  formatDuration: (ms: unknown) => string,
  formatTokens: (value: unknown) => string,
): string {
  switch (info.reason) {
    case 'exact':
      if (info.excludedReasoning && info.reasoningTokens > 0) {
        return t('正文 {tokens} token ÷ 生成 {dur}（已剔除思考 {reasoning} token）', {
          tokens: formatTokens(info.decodeTokens),
          dur: formatDuration(info.decodeMs),
          reasoning: formatTokens(info.reasoningTokens),
        })
      }
      return t('输出 {tokens} token ÷ 生成 {dur}', {
        tokens: formatTokens(info.decodeTokens),
        dur: formatDuration(info.decodeMs),
      })
    case 'estimated_local':
      return t('本机直连按本地日志时间戳估算，仅供参考')
    case 'legacy':
      return t('历史记录按输出 {tokens} token ÷ 生成 {dur} 推算', {
        tokens: formatTokens(info.decodeTokens),
        dur: formatDuration(info.decodeMs),
      })
    case 'non_stream':
      return t('非流式请求，不计算生成速度')
    case 'unmeasurable':
      return t('样本过短、上游突发返回或含隐藏思考，暂不计算生成速度')
    default:
      return SPEED_HEADER_TIP
  }
}

export function speedCellTooltip(
  info: SpeedMeasurement,
  formatDuration: (ms: unknown) => string,
  formatTokens: (value: unknown) => string,
): string {
  const hint = speedDetailHint(info, formatDuration, formatTokens)
  if (!info.text) return hint
  const label = info.estimated ? t('估算速度') : t('生成速度')
  return `${label}：${info.text}\n${hint}`
}
