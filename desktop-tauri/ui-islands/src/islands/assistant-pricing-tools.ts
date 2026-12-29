import type { AssistantTool, ToolPlan } from './assistant-tools'
import { updateCachedDisplay, type ModelPrice, type ModelPricingInfo, type ModelPricingSettings } from './model-pricing'
import { checkToolSignal } from '../../../ui-shared/assistant-tool-execution'
import type { AssistantModelView } from '../../../ui-shared/assistant-read-models'

type Translate = (key: string, params?: Record<string, string | number>) => string

export type AssistantPricingDeps = {
  getPricing: () => Promise<ModelPricingSettings>
  savePricing: (payload: Record<string, unknown>) => Promise<ModelPricingSettings>
  readModels: () => Promise<AssistantModelView>
  refreshApp: () => void
}

const DEFAULT_PAGE_LIMIT = 50
const MAX_PAGE_LIMIT = 100

function str(value: unknown, max = 256): string {
  return typeof value === 'string' ? value.trim().slice(0, max) : ''
}

function finiteNonNeg(value: unknown, label: string, t: Translate): number | undefined {
  if (value === undefined || value === null || value === '') return undefined
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0) {
    throw new Error(t('{label} 必须是非负数字', { label }))
  }
  return value
}

function formatPriceCell(value: unknown, currency: string, t: Translate): string {
  if (value === undefined || value === null || value === '') return '—'
  if (typeof value === 'number' && value === 0) return t('0（免费）')
  const symbol = currency === 'cny' ? '¥' : '$'
  return `${symbol}${value} / 1M`
}

function matchKeyword(target: string, keyword: string): boolean {
  return !keyword || target.toLowerCase().includes(keyword)
}

function matchProvider(keyOrProvider: string, wanted: string): boolean {
  if (!wanted) return true
  const lower = keyOrProvider.toLowerCase()
  const w = wanted.toLowerCase()
  if (lower.includes('/')) {
    const providerPart = lower.split('/')[0]
    return providerPart === w || providerPart.includes(w)
  }
  return lower === w || lower.includes(w)
}

export function createAssistantPricingTools(deps: AssistantPricingDeps, t: Translate): AssistantTool[] {
  const listModelPrices: AssistantTool = {
    id: 'list_model_prices',
    label: t('查询模型单价'),
    kind: 'read',
    desc: '查询当前模型计价设置与模型单价（每百万 Token）。支持按 provider / keyword 过滤，onlyCustom=true 只返回自定义单价与同款参考规则（含 provider/*、*/model 通配规则）。回答「某个模型多少钱 / 哪些模型配了自定义价」前先查询。',
    params: {
      type: 'object',
      properties: {
        provider: { type: 'string', description: '提供商 ID 或名称片段；不填 = 全部' },
        keyword: { type: 'string', description: '按模型 ID、键名或提供商过滤；不填 = 不过滤' },
        onlyCustom: { type: 'boolean', description: 'true = 仅返回自定义单价与同款参考规则' },
        offset: { type: 'number', description: '分页起点（从 0 开始）' },
        limit: { type: 'number', description: `每页条数（默认 ${DEFAULT_PAGE_LIMIT}，上限 ${MAX_PAGE_LIMIT}）` },
      },
    },
    run: async (args, context) => {
      checkToolSignal(context)
      const wantedProvider = str(args.provider, 128)
      const keyword = str(args.keyword, 128).toLowerCase()
      const onlyCustom = args.onlyCustom === true
      const offset = Math.max(0, Math.round(typeof args.offset === 'number' && Number.isFinite(args.offset) ? args.offset : 0))
      const rawLimit = typeof args.limit === 'number' && Number.isFinite(args.limit) ? Math.round(args.limit) : DEFAULT_PAGE_LIMIT
      const limit = Math.min(MAX_PAGE_LIMIT, Math.max(1, rawLimit))

      const [settings, modelView] = await Promise.all([
        deps.getPricing(),
        onlyCustom ? Promise.resolve(null) : deps.readModels().catch(() => null),
      ])

      const customRules: Array<Record<string, unknown>> = []
      const seenKeys = new Set<string>()
      const modelPrices = settings?.modelPrices || {}
      const modelSameAs = settings?.modelSameAs || {}

      for (const key of Object.keys({ ...modelPrices, ...modelSameAs }).sort()) {
        if (seenKeys.has(key)) continue
        seenKeys.add(key)
        if (wantedProvider && !matchProvider(key, wantedProvider)) continue
        if (!matchKeyword(key, keyword)) continue
        customRules.push({
          key,
          ...(modelPrices[key] ? { price: modelPrices[key] } : {}),
          ...(modelSameAs[key] ? { sameAs: modelSameAs[key] } : {}),
        })
      }

      if (onlyCustom || !modelView) {
        const sliced = customRules.slice(offset, offset + limit)
        const hasMore = offset + sliced.length < customRules.length
        return {
          text: JSON.stringify({
            displayCurrency: settings?.currency || 'usd',
            fxRate: settings?.fx?.rate ?? null,
            customRules: sliced,
            total: customRules.length,
            offset,
            hasMore,
            ...(hasMore ? { nextOffset: offset + sliced.length } : {}),
            ...(modelView === null && !onlyCustom ? { note: '未能读取模型列表，仅返回自定义计价规则' } : {}),
          }),
          summary: t('返回 {n} 条模型计价', { n: sliced.length }),
        }
      }

      const items: Array<Record<string, unknown>> = []
      for (const row of modelView.models || []) {
        const provider = str(row.provider, 128)
        const providerLabel = str(row.providerLabel, 128)
        const modelId = str(row.id, 128)
        if (!provider || !modelId) continue
        if (wantedProvider && !matchProvider(provider, wantedProvider) && !matchProvider(providerLabel, wantedProvider)) continue
        if (!matchKeyword(`${provider}/${modelId} ${providerLabel}`, keyword)) continue
        const pricing = (row as Record<string, unknown>).pricing as ModelPricingInfo | undefined
        items.push({
          provider,
          providerLabel: providerLabel || provider,
          id: modelId,
          key: `${provider}/${modelId}`,
          priced: Boolean(pricing?.priced),
          source: pricing?.source ?? null,
          sameAs: pricing?.sameAs ?? null,
          currency: pricing?.currency ?? null,
          base: pricing?.base ?? null,
          effective: pricing?.effective ?? null,
        })
      }

      const sliced = items.slice(offset, offset + limit)
      const hasMore = offset + sliced.length < items.length
      return {
        text: JSON.stringify({
          displayCurrency: settings?.currency || 'usd',
          fxRate: settings?.fx?.rate ?? null,
          customRules,
          models: sliced,
          total: items.length,
          offset,
          hasMore,
          ...(hasMore ? { nextOffset: offset + sliced.length } : {}),
        }),
        summary: t('返回 {n} 条模型计价', { n: sliced.length }),
      }
    },
  }

  const setModelPrice: AssistantTool = {
    id: 'set_model_price',
    label: t('设置模型单价'),
    kind: 'write',
    desc: '设置模型的自定义单价（每百万 Token）、配置参考同款模型，或恢复为内置目录价。provider 与 id 均必填（支持 provider/* 或 */model 通配，但不能同时为 *）。mode="custom" 时允许 input/output 设 0 表示免费；mode="same_as" 时传 sameAs；mode="reset" 清除自定义单价并恢复内置价。',
    params: {
      type: 'object',
      properties: {
        provider: { type: 'string', description: '提供商 ID（如 openai、custom-xxx，或 * 表示全部提供商）' },
        id: { type: 'string', description: '模型 ID（或 * 表示该提供商下全部模型）' },
        mode: { type: 'string', enum: ['custom', 'same_as', 'reset'], description: 'custom = 自定义单价（默认），same_as = 参考同款模型，reset = 恢复内置目录价' },
        input: { type: 'number', description: '输入单价（每百万 Token，允许 0 表示免费）' },
        output: { type: 'number', description: '输出单价（每百万 Token，允许 0 表示免费）' },
        cacheRead: { type: 'number', description: '缓存读取单价（每百万 Token，可选）' },
        cacheWrite: { type: 'number', description: '缓存写入单价（每百万 Token，可选）' },
        cacheWrite1h: { type: 'number', description: '1 小时缓存写入单价（每百万 Token，可选）' },
        currency: { type: 'string', enum: ['usd', 'cny'], description: '单价币种：usd（默认）或 cny' },
        sameAs: { type: 'string', description: 'mode=same_as 时必填，要参考的模型名称' },
      },
      required: ['provider', 'id'],
    },
    plan: (args): ToolPlan => {
      const provider = str(args.provider, 128)
      const id = str(args.id, 128)
      const key = `${provider}/${id}`
      const mode = args.mode === 'same_as' || args.mode === 'reset' ? args.mode : 'custom'
      const currency = typeof args.currency === 'string' && args.currency.trim().toLowerCase() === 'cny' ? 'cny' : 'usd'
      const rows: string[][] = [
        [t('计价目标'), key],
      ]
      if (mode === 'reset') {
        rows.push([t('操作'), t('恢复内置目录价')])
      } else if (mode === 'same_as') {
        rows.push([t('操作'), t('参考同款模型')])
        rows.push([t('参考模型'), str(args.sameAs, 128) || '—'])
      } else {
        rows.push([t('币种'), currency === 'cny' ? t('人民币 (CNY)') : t('美元 (USD)')])
        rows.push([t('输入单价'), formatPriceCell(args.input, currency, t)])
        rows.push([t('输出单价'), formatPriceCell(args.output, currency, t)])
        if (args.cacheRead !== undefined) rows.push([t('缓存读取单价'), formatPriceCell(args.cacheRead, currency, t)])
        if (args.cacheWrite !== undefined) rows.push([t('缓存写入单价'), formatPriceCell(args.cacheWrite, currency, t)])
        if (args.cacheWrite1h !== undefined) rows.push([t('1 小时缓存写入单价'), formatPriceCell(args.cacheWrite1h, currency, t)])
      }
      return {
        lead: mode === 'reset'
          ? t('将恢复 {key} 为内置目录价：', { key })
          : mode === 'same_as'
            ? t('将设置 {key} 的同款参考价：', { key })
            : t('将更新 {key} 的自定义单价：', { key }),
        table: { head: [t('项'), t('值')], rows },
        note: t('保存后立即生效，并对近期请求记录重新计算费用。'),
      }
    },
    run: async (args, context) => {
      checkToolSignal(context)
      const provider = str(args.provider, 128)
      const id = str(args.id, 128)
      if (!provider || !id) {
        throw new Error(t('缺少必填参数 provider 或 id'))
      }
      if (provider === '*' && id === '*') {
        throw new Error(t('provider 和 id 不能同时为 *'))
      }
      const key = `${provider}/${id}`
      const mode = args.mode === 'same_as' || args.mode === 'reset' ? args.mode : 'custom'
      let payload: Record<string, unknown>

      if (mode === 'reset') {
        payload = { action: 'setModelPrice', key, price: null, sameAs: null }
      } else if (mode === 'same_as') {
        const sameAs = str(args.sameAs, 128)
        if (!sameAs) throw new Error(t('参考同款模型时必须填写 sameAs'))
        payload = { action: 'setModelPrice', key, price: null, sameAs }
      } else {
        const input = finiteNonNeg(args.input, t('输入单价'), t)
        const output = finiteNonNeg(args.output, t('输出单价'), t)
        if (input === undefined && output === undefined) {
          throw new Error(t('自定义单价至少需要提供 input 或 output（允许 0 表示免费）'))
        }
        const cacheRead = finiteNonNeg(args.cacheRead, t('缓存读取单价'), t)
        const cacheWrite = finiteNonNeg(args.cacheWrite, t('缓存写入单价'), t)
        const cacheWrite1h = finiteNonNeg(args.cacheWrite1h, t('1 小时缓存写入单价'), t)
        const currency: 'usd' | 'cny' = typeof args.currency === 'string' && args.currency.trim().toLowerCase() === 'cny' ? 'cny' : 'usd'
        const price: ModelPrice = {
          input: input ?? 0,
          output: output ?? 0,
          cacheRead: cacheRead ?? 0,
          cacheWrite: cacheWrite ?? 0,
          cacheWrite1h: cacheWrite1h ?? 0,
          currency,
        }
        payload = { action: 'setModelPrice', key, price, sameAs: null }
      }

      const view = await deps.savePricing(payload)
      updateCachedDisplay({ currency: view.currency, exchangeRate: view.fx?.rate, fx: view.fx })
      deps.refreshApp()

      const summary = mode === 'reset'
        ? t('已恢复 {key} 为内置价', { key })
        : mode === 'same_as'
          ? t('已设置 {key} 参考 {ref}', { key, ref: str(args.sameAs, 128) })
          : t('已更新 {key} 单价', { key })

      return {
        text: JSON.stringify({
          ok: true,
          key,
          mode,
          price: view.modelPrices?.[key] ?? null,
          sameAs: view.modelSameAs?.[key] ?? null,
          displayCurrency: view.currency,
        }),
        summary,
      }
    },
  }

  return [listModelPrices, setModelPrice]
}

export function assistantPricingMeta(t: Translate): Array<{ id: string; label: string; desc: string }> {
  return [
    { id: 'list_model_prices', label: t('查询模型单价'), desc: t('查看模型当前生效单价、自定义覆盖与计价币种。') },
    { id: 'set_model_price', label: t('设置模型单价'), desc: t('配置模型的输入/输出/缓存自定义单价、同款参考或恢复内置价。') },
  ]
}
