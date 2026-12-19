import * as React from 'react'
import { consumeBootstrapSection } from './settings-state/settings-bootstrap'
import { t } from '../i18n'

export type ModelPriceTier = {
  above: number
  input: number
  output: number
  cacheRead?: number
  cacheWrite?: number
  cacheWrite1h?: number
}

export type ModelPrice = {
  input: number
  output: number
  cacheRead?: number
  cacheWrite?: number
  cacheWrite1h?: number
  tiers?: ModelPriceTier[]
  peak?: string
  currency?: 'usd' | 'cny'
}

export type RateWindow = {
  days?: number[]
  start: string
  end: string
  rate: number
}

export type ProviderPricingRule = {
  priceRate?: number | null
  rateWindows?: RateWindow[]
}

export type FxSnapshot = {
  rate: number
  updatedAt: number
  stale: boolean
  fallback: boolean
}

export type CostMode = 'auto' | 'price' | 'credit'

export type CreditRateSource = 'custom' | 'provider_wildcard' | 'model_wildcard'

export type ModelPricingSettings = {
  currency: 'usd' | 'cny'
  modelPrices: Record<string, ModelPrice>
  modelSameAs: Record<string, string>
  providerPricing: Record<string, ProviderPricingRule>
  modelCreditRates?: Record<string, number>
  modelCostModes?: Record<string, 'price' | 'credit'>
  fx: FxSnapshot
  referenceModels: string[]
}

export type ModelPricingInfo = {
  priced: boolean
  source: 'custom' | 'provider_wildcard' | 'model_wildcard' | 'official' | 'same_as' | null
  sameAs?: string | null
  priceRate?: number | null
  activeWindowRate?: number | null
  inPeak?: boolean
  peak?: string | null
  currency?: 'usd' | 'cny'
  base?: ModelPrice | null
  effective?: ModelPrice | null
  costMode?: CostMode
  creditRate?: number | null
  creditSource?: CreditRateSource | null
}

type BridgeWithPricing = {
  workbuddyDesktop?: {
    getModelPricing?: () => Promise<ModelPricingSettings>
    saveModelPricing?: (payload: Record<string, unknown>) => Promise<ModelPricingSettings>
    refreshFxRate?: () => Promise<{ fx: FxSnapshot }>
  }
}

const STORAGE_KEY = 'workbuddy-pricing-display-v1'
const PRICING_EVENT = 'wb-pricing-changed'

export type PricingDisplay = {
  currency: 'usd' | 'cny'
  exchangeRate: number
  fx: FxSnapshot
}

type DisplayState = PricingDisplay

let cachedDisplay: DisplayState = readStoredDisplay()

function readStoredDisplay(): DisplayState {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<DisplayState>
      const currency = parsed.currency === 'cny' ? 'cny' : 'usd'
      const rate = Number(parsed.exchangeRate)
      const exchangeRate = Number.isFinite(rate) && rate > 0 ? rate : 7.2
      return {
        currency,
        exchangeRate,
        fx: parsed.fx && typeof parsed.fx.rate === 'number'
          ? parsed.fx
          : { rate: exchangeRate, updatedAt: 0, stale: true, fallback: true },
      }
    }
  } catch { /* ignore */ }
  return {
    currency: 'usd',
    exchangeRate: 7.2,
    fx: { rate: 7.2, updatedAt: 0, stale: true, fallback: true },
  }
}

export function updateCachedDisplay(next: Partial<DisplayState>): void {
  const rate = Number(next.exchangeRate ?? next.fx?.rate ?? cachedDisplay.exchangeRate)
  cachedDisplay = {
    currency: next.currency === 'cny' ? 'cny' : next.currency === 'usd' ? 'usd' : cachedDisplay.currency,
    exchangeRate: Number.isFinite(rate) && rate > 0 ? rate : cachedDisplay.exchangeRate,
    fx: next.fx ?? cachedDisplay.fx,
  }
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(cachedDisplay))
  } catch { /* ignore */ }
  window.dispatchEvent(new CustomEvent(PRICING_EVENT))
}

export function getDisplayPricing(): DisplayState {
  return cachedDisplay
}

export function usePricingDisplay(): DisplayState {
  const [state, setState] = React.useState<DisplayState>(() => cachedDisplay)
  React.useEffect(() => {
    const onChange = () => setState({ ...cachedDisplay })
    window.addEventListener(PRICING_EVENT, onChange)
    return () => window.removeEventListener(PRICING_EVENT, onChange)
  }, [])
  return state
}

export async function switchDisplayCurrency(currency: 'usd' | 'cny'): Promise<void> {
  updateCachedDisplay({ currency })
  const bridge = (window as unknown as BridgeWithPricing).workbuddyDesktop
  if (!bridge?.saveModelPricing) return
  try {
    const view = await bridge.saveModelPricing({ action: 'setCurrency', currency })
    updateCachedDisplay({
      currency: view.currency,
      exchangeRate: view.fx?.rate,
      fx: view.fx,
    })
  } catch { /* keep local preference if offline */ }
}

export async function refreshExchangeRate(): Promise<FxSnapshot | null> {
  const bridge = (window as unknown as BridgeWithPricing).workbuddyDesktop
  if (!bridge?.refreshFxRate) return null
  const result = await bridge.refreshFxRate()
  if (result?.fx) {
    updateCachedDisplay({ exchangeRate: result.fx.rate, fx: result.fx })
    return result.fx
  }
  return null
}

export async function loadPricingSettings(): Promise<ModelPricingSettings | null> {
  const bridge = (window as unknown as BridgeWithPricing).workbuddyDesktop
  if (!bridge?.getModelPricing) return null
  const view = await consumeBootstrapSection('modelPricing', () => bridge.getModelPricing!())
  if (!view) return null
  updateCachedDisplay({
    currency: view.currency,
    exchangeRate: view.fx?.rate,
    fx: view.fx,
  })
  return view
}

export function formatCost(amountUsd: number, currency: 'usd' | 'cny', rate: number): string {
  if (!Number.isFinite(amountUsd) || amountUsd < 0) return '—'
  const useCny = currency === 'cny' && rate > 0
  const amount = useCny ? amountUsd * rate : amountUsd
  const sign = useCny ? '¥' : '$'
  if (amount === 0) return `${sign}0`
  if (amount >= 100) return `${sign}${amount.toFixed(0)}`
  if (amount >= 1) return `${sign}${amount.toFixed(2)}`
  if (amount >= 0.01) return `${sign}${amount.toFixed(3)}`
  return `${sign}${amount.toFixed(4)}`
}

export function formatUnitPrice(
  amount: number | undefined | null,
  currency: 'usd' | 'cny',
  rate: number,
  sourceCurrency: 'usd' | 'cny' = 'usd',
): string {
  if (amount === null || amount === undefined || !Number.isFinite(amount) || amount < 0) {
    return '—'
  }
  const src: 'usd' | 'cny' = sourceCurrency === 'cny' ? 'cny' : 'usd'
  const dst: 'usd' | 'cny' = currency === 'cny' ? 'cny' : 'usd'
  const sign = dst === 'cny' ? '¥' : '$'
  let converted = amount
  if (src !== dst) {
    if (!(rate > 0)) return '—'
    converted = dst === 'cny' ? amount * rate : amount / rate
  }
  if (converted === 0) return `${sign}0`
  if (src === dst) {
    if (converted >= 0.01) return `${sign}${Number(converted.toFixed(3))}`
    return `${sign}${Number(converted.toFixed(4))}`
  }
  if (converted >= 0.05) return `${sign}${Number(converted.toFixed(2))}`
  if (converted >= 0.005) return `${sign}${Number(converted.toFixed(3))}`
  return `${sign}${Number(converted.toFixed(4))}`
}

export function isExplicitFreePrice(pricing: ModelPricingInfo | null | undefined): boolean {
  const eff = pricing?.effective || pricing?.base
  if (!pricing?.priced || !eff) return false
  const isCustom = pricing.source === 'custom'
    || pricing.source === 'provider_wildcard'
    || pricing.source === 'model_wildcard'
  return isCustom && eff.input === 0 && eff.output === 0
}

export function pricingSourceLabel(source: ModelPricingInfo['source']): string {
  switch (source) {
    case 'custom': return t('自定义')
    case 'provider_wildcard': return t('提供商默认价')
    case 'model_wildcard': return t('全局覆盖')
    case 'official': return t('官方基准')
    case 'same_as': return t('同款参考')
    default: return t('未定价')
  }
}

export function costModeOf(pricing: ModelPricingInfo | null | undefined): CostMode {
  if (pricing?.costMode === 'price' || pricing?.costMode === 'credit') {
    return pricing.costMode
  }
  return 'auto'
}

export function parseUpstreamCreditRate(credits: unknown): number | null {
  const match = /x\s*([\d.]+)/i.exec(String(credits || ''))
  if (!match) return null
  const value = Number(match[1])
  return Number.isFinite(value) && value >= 0 ? value : null
}

export function formatCreditMultiplier(rate: number): string {
  if (!Number.isFinite(rate) || rate < 0) return '—'
  if (rate === 0) return t('限免')
  return `${Number(rate.toFixed(3))}×`
}

export type EffectiveCreditInfo = {
  rate: number | null
  text: string | null
  isFree: boolean
  isCustom: boolean
  source: CreditRateSource | 'upstream' | null
}

export function effectiveCreditRateOf(
  pricing: ModelPricingInfo | null | undefined,
  upstreamCredits: unknown,
): EffectiveCreditInfo {
  if (typeof pricing?.creditRate === 'number' && Number.isFinite(pricing.creditRate) && pricing.creditRate >= 0) {
    const rate = pricing.creditRate
    return {
      rate,
      text: formatCreditMultiplier(rate),
      isFree: rate === 0,
      isCustom: true,
      source: pricing.creditSource || 'custom',
    }
  }
  const rawUpstream = String(upstreamCredits || '').trim()
  if (rawUpstream) {
    const parsed = parseUpstreamCreditRate(rawUpstream)
    if (parsed !== null) {
      return {
        rate: parsed,
        text: formatCreditMultiplier(parsed),
        isFree: parsed === 0,
        isCustom: false,
        source: 'upstream',
      }
    }
    return {
      rate: null,
      text: rawUpstream,
      isFree: false,
      isCustom: false,
      source: 'upstream',
    }
  }
  return { rate: null, text: null, isFree: false, isCustom: false, source: null }
}

export function creditSourceLabel(source: CreditRateSource | 'upstream' | null | undefined): string {
  switch (source) {
    case 'custom': return t('自定义积分')
    case 'provider_wildcard': return t('提供商默认积分')
    case 'model_wildcard': return t('全局积分覆盖')
    case 'upstream': return t('上游积分')
    default: return t('未设积分')
  }
}

export function validateCreditRateInput(raw: string): { ok: true; value: number | null } | { ok: false; error: string } {
  const trimmed = raw.trim()
  if (!trimmed) return { ok: true, value: null }
  const parsed = Number(trimmed)
  if (!Number.isFinite(parsed) || parsed < 0 || parsed > 1000) {
    return { ok: false, error: t('积分倍率必须在 0 到 1000 之间') }
  }
  if (Math.abs(parsed * 1000 - Math.round(parsed * 1000)) > 1e-6) {
    return { ok: false, error: t('积分倍率最多支持三位小数') }
  }
  return { ok: true, value: Math.round(parsed * 1000) / 1000 }
}
