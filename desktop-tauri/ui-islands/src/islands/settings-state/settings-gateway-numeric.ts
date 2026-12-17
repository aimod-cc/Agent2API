import {
  CAPTCHA_POOL_FIELDS,
  IMAGE_COMPRESS_ENABLED_KEY,
  IMAGE_COMPRESS_FIELDS,
  NO_RETRY_CODES_KEY,
  QUEUE_FIELDS,
  RETRY_CODE_MAX,
  RETRY_CODE_MIN,
  RETRY_FIELDS,
  RETRY_MAX_CODES,
  ROUTE_STICKY_OPTIONS,
  ROUTE_STRATEGIES,
  TIMEOUT_FIELDS,
  errorMessage,
  normalizeNumbers,
  parseInteger,
  shared,
  toast,
  type NumberField,
} from '../settings-model'
import { t } from '../../i18n'
import type { BusyScope, NumericState, RoutingState, SettingsSnapshot, StreamKeepaliveState } from './settings-types'
import { consumeBootstrapSection, markBootstrapSectionConsumed } from './settings-bootstrap'
import { beginBusy, endBusy, getBusyScope, getSnapshot, publish, repaint } from './settings-store'

/* ─── 数字型设置面板的通用壳（请求重试 / 请求超时共用）── */

/**
 * 一个「后端存一份全量值 + 页面上若干数字输入框」的面板壳：加载回填、逐框保存、
 * 失败回滚、后端不可用时整块禁用。两处交互**逐字相同**（都是「多字段 + 允许部分更新
 * + 返回全量值」那类端点），各写一份必然漂。数据保留不并入 —— 它有二次确认与清理数据的
 * 副作用，语义不同。
 *
 * `syncExtras(data | null)`：本壳只管数字；同一面板里别的控件（重试面板的「指定错误码
 * 直接换号」名单）由各自的代码实现，在数据到达 / 不可用时被回调一次。
 */
type NumericPanel = {
  scope: 'retry' | 'timeouts' | 'queue' | 'imageCompress' | 'captchaPool'
  fields: NumberField[]
  consoleLabel: string
  /** 取数 / 写回：桥不在时给 undefined（各调用点按「读不到」处理） */
  get: () => Promise<unknown> | undefined
  save: (patch: Record<string, number>) => Promise<unknown> | undefined
  /** 读 / 写快照里的生效值（null = 不可用） */
  read: () => NumericState
  write: (state: NumericState) => void
  syncExtras?: (data: unknown) => void
}

/** 按响应重铺面板：只采纳范围内的整数，缺字段沿用上一轮；一项都没有则整块不可用 */
function renderNumericPanel(panel: NumericPanel, data: unknown): void {
  if (data === undefined) return
  const values = normalizeNumbers(panel.fields, data, panel.read().values)
  panel.write({ status: values === null ? 'unavailable' : 'ready', values })
  panel.syncExtras?.(values === null ? null : data)
}

async function loadNumericPanel(panel: NumericPanel): Promise<void> {
  try {
    renderNumericPanel(panel, await panel.get())
  } catch (error) {
    console.warn(`${panel.consoleLabel}失败:`, errorMessage(error))
    renderNumericPanel(panel, null)
  }
}

/** 单个输入框的提交流程：校验 → 提交，失败回滚（与保留期同款，少一道确认） */
async function saveNumericField(panel: NumericPanel, field: NumberField, raw: string): Promise<void> {
  if (getBusyScope()) return

  const parsed = parseInteger(raw, field.min, field.max, field.label)
  if (!parsed.ok) { toast(parsed.message, 'err'); return }

  const known = panel.read().values?.[field.key]
  // 值与后端一致就不发请求：数字框里换个写法（如 05）也会触发 change
  if (Number.isInteger(known) && parsed.value === known) return

  beginBusy(panel.scope)
  // 乐观写入待保存的值（理由同 commitRetention）
  const current = panel.read().values
  if (current) panel.write({ status: 'ready', values: { ...current, [field.key]: parsed.value } })
  try {
    const saved = await panel.save({ [field.key]: parsed.value })
    // PUT 契约返回生效后的全量值，正常情况下用响应刷新即可，不必再跑一趟 GET
    renderNumericPanel(panel, saved)
    const applied = panel.read().values?.[field.key]
    const shown = Number.isInteger(applied) ? applied : parsed.value
    toast(t('✅ 已保存：{label} {value}', { label: field.label, value: String(shown) }))
  } catch (error) {
    // 400 的 message（点名哪个字段、超出多少）比自造一句更指向具体问题
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadNumericPanel(panel) // 回滚到后端的真实值
  } finally {
    endBusy()
  }
}

/* ─── 排队等待 ─────────────────────────────── */

const queuePanel: NumericPanel = {
  scope: 'queue',
  fields: QUEUE_FIELDS,
  consoleLabel: '读取排队等待设置',
  get: () => shared().workbuddyDesktop?.getQueue(),
  save: patch => shared().workbuddyDesktop?.saveQueue(patch),
  read: () => getSnapshot().queue,
  write: state => publish({ queue: state }),
}

export function renderQueue(data?: unknown): void {
  renderNumericPanel(queuePanel, data)
}

export async function loadQueue(): Promise<void> {
  try {
    renderNumericPanel(queuePanel, await consumeBootstrapSection('queue', () => queuePanel.get()))
  } catch (error) {
    console.warn(`${queuePanel.consoleLabel}失败:`, errorMessage(error))
    renderNumericPanel(queuePanel, null)
  }
}

export async function saveQueueField(field: NumberField, raw: string): Promise<void> {
  await saveNumericField(queuePanel, field, raw)
}

/* ─── 会话图片压缩（开关 + 三项参数）────────────── */

/** 从响应里读开关（非对象 / 字段不是字面 true 都算关，与后端「只认字面 true」一致） */
function imageCompressEnabledFlag(data: unknown): boolean {
  if (!data || typeof data !== 'object') return false
  return (data as Record<string, unknown>)[IMAGE_COMPRESS_ENABLED_KEY] === true
}

/**
 * 图片压缩面板：三项数字复用数字面板的取数 / 写入 / 回滚流程；开关另走一条
 * 只改一个布尔值的保存路径（与 developerRoleCompat 同款）。两者共用同一条
 * `/api/image-compress` 端点，响应里同时带开关与三项参数。
 */
const imageCompressPanel: NumericPanel = {
  scope: 'imageCompress',
  fields: IMAGE_COMPRESS_FIELDS,
  consoleLabel: '读取会话图片压缩设置',
  get: () => shared().workbuddyDesktop?.getImageCompress(),
  save: patch => shared().workbuddyDesktop?.saveImageCompress(patch),
  read: () => ({ status: getSnapshot().imageCompress.status, values: getSnapshot().imageCompress.values }),
  write: state => publish({
    imageCompress: { ...getSnapshot().imageCompress, status: state.status, values: state.values },
  }),
  // 同一份响应里还带开关；数字面板不认布尔值，这里顺手回写
  syncExtras: data => {
    publish({ imageCompress: { ...getSnapshot().imageCompress, enabled: imageCompressEnabledFlag(data) } })
  },
}

export function renderImageCompress(data?: unknown): void {
  renderNumericPanel(imageCompressPanel, data)
}

export async function loadImageCompress(): Promise<void> {
  try {
    renderNumericPanel(imageCompressPanel, await consumeBootstrapSection('imageCompress', () => imageCompressPanel.get()))
  } catch (error) {
    console.warn(`${imageCompressPanel.consoleLabel}失败:`, errorMessage(error))
    renderNumericPanel(imageCompressPanel, null)
  }
}

export async function saveImageCompressField(field: NumberField, raw: string): Promise<void> {
  await saveNumericField(imageCompressPanel, field, raw)
}

/** 开关的保存路径（只改一个布尔值；失败回滚到后端真实值） */
export async function saveImageCompressEnabled(next: boolean): Promise<void> {
  if (getBusyScope()) { repaint(); return }
  beginBusy('imageCompress')
  publish({ imageCompress: { ...getSnapshot().imageCompress, enabled: next } })
  try {
    const saved = await shared().workbuddyDesktop?.saveImageCompress({ [IMAGE_COMPRESS_ENABLED_KEY]: next })
    renderImageCompress(saved)
    toast(next ? t('✅ 会话图片压缩已开启') : t('已关闭会话图片压缩'))
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadImageCompress() // 回滚到后端的真实值
  } finally {
    endBusy()
  }
}

/* ─── 验证码令牌池 ─────────────────────────── */

const captchaPoolPanel: NumericPanel = {
  scope: 'captchaPool',
  fields: CAPTCHA_POOL_FIELDS,
  consoleLabel: '读取验证码令牌池设置',
  get: () => shared().workbuddyDesktop?.getCaptchaPool(),
  save: patch => shared().workbuddyDesktop?.saveCaptchaPool(patch),
  read: () => getSnapshot().captchaPool,
  write: state => publish({ captchaPool: state }),
}

export function renderCaptchaPool(data?: unknown): void {
  renderNumericPanel(captchaPoolPanel, data)
}

export async function loadCaptchaPool(): Promise<void> {
  await loadNumericPanel(captchaPoolPanel)
}

export async function saveCaptchaPoolField(field: NumberField, raw: string): Promise<void> {
  await saveNumericField(captchaPoolPanel, field, raw)
}

/* ─── 账号路由（策略 + 会话粘性）───────────── */

/** 后端给的路由配置里我们关心的两个键（与 /api/routing 的长键名逐字对应） */
const ROUTING_STRATEGY_KEY = 'routingStrategy'
const ROUTING_STICKY_KEY = 'routingSticky'
const ROUTING_FAILOVER_BACKOFF_KEY = 'routingFailoverBackoff'
const ROUTING_SINK_KEY = 'routingSink'
const ROUTING_BREAKER_ENABLED_KEY = 'routingBreakerEnabled'

/** 路由配置的合法取值表（逐字来自 settings-model 的档位表，校验与兜底共用） */
const ROUTING_VALID: Record<string, ReadonlySet<string>> = {
  [ROUTING_STRATEGY_KEY]: new Set(ROUTE_STRATEGIES.map(item => item.value)),
  [ROUTING_STICKY_KEY]: new Set(ROUTE_STICKY_OPTIONS.map(item => item.value)),
}

/** 路由响应 → 快照值：只认合法档位，读不到 / 非法时按该键的默认档兜底 */
function routingValuesFrom(data: unknown): {
  strategy: string
  sticky: string
  failoverBackoff: boolean
  sink: boolean
  breakerEnabled: boolean
} {
  const record = (data && typeof data === 'object' ? data : {}) as Record<string, unknown>
  const pick = (key: string, fallback: string): string => {
    const raw = record[key]
    return typeof raw === 'string' && ROUTING_VALID[key].has(raw) ? raw : fallback
  }
  // 三个布尔开关：只认字面 true / false（后端返回的一定是布尔），缺字段时回落后端默认值
  const pickBool = (key: string, fallback: boolean): boolean => {
    const raw = record[key]
    return typeof raw === 'boolean' ? raw : fallback
  }
  return {
    strategy: pick(ROUTING_STRATEGY_KEY, 'order'),
    sticky: pick(ROUTING_STICKY_KEY, 'auto'),
    failoverBackoff: pickBool(ROUTING_FAILOVER_BACKOFF_KEY, true),
    sink: pickBool(ROUTING_SINK_KEY, true),
    breakerEnabled: pickBool(ROUTING_BREAKER_ENABLED_KEY, false),
  }
}

export async function loadRouting(): Promise<void> {
  try {
    const data = await shared().workbuddyDesktop?.getRoutingConfig()
    if (data === undefined) { publish({ routing: { ...getSnapshot().routing, status: 'unavailable' } }); return }
    publish({ routing: { status: 'ready', ...routingValuesFrom(data) } })
  } catch (error) {
    console.warn('读取路由设置失败:', errorMessage(error))
    publish({ routing: { ...getSnapshot().routing, status: 'unavailable' } })
  }
}

/**
 * 保存两档之一：PUT 契约返回生效后的全量值（与超时 / 重试同一模式），直接按响应刷新。
 * 后端只认长键名；未知档位在界面上就发不出来（SegmentedControl 的取值来自档位表）。
 */
export async function saveRoutingField(patch: {
  routingStrategy?: string
  routingSticky?: string
  routingFailoverBackoff?: boolean
  routingSink?: boolean
  routingBreakerEnabled?: boolean
}): Promise<void> {
  if (getBusyScope()) return
  const bridge = shared().workbuddyDesktop
  if (!bridge?.setRoutingConfig) {
    toast(t('桌面运行时不可用，暂时无法保存'), 'err')
    return
  }
  beginBusy('routing')
  try {
    const saved = await bridge.setRoutingConfig(patch)
    if (saved !== undefined) {
      publish({ routing: { status: 'ready', ...routingValuesFrom(saved) } })
    } else {
      // 老壳不回响应体：回读一次拿真实生效值（loadRouting 会给出 ready / unavailable）
      await loadRouting()
    }
    toast(t('✅ 路由设置已保存'))
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadRouting() // 回滚到后端的真实值
  } finally {
    endBusy()
  }
}

/* ─── 请求重试 ─────────────────────────────── */

const retryPanel: NumericPanel = {
  scope: 'retry',
  fields: RETRY_FIELDS,
  consoleLabel: '读取请求重试设置',
  get: () => shared().workbuddyDesktop?.getRetry(),
  save: patch => shared().workbuddyDesktop?.saveRetry(patch),
  read: () => getSnapshot().retry,
  write: state => publish({ retry: state }),
  syncExtras: data => {
    // 「指定错误码直接换号」的名单：只收 100–599 的整数项（后端已排序去重，这里不再排序
    // —— 顺序就是后端给的）。键缺失（旧后端）时沿用上一轮的值，不误判成「清空」；
    // data 为 null（整块不可用）时清掉并锁住输入框。
    if (data === null) { publish({ retryCodes: null }); return }
    const raw = (data as Record<string, unknown>)[NO_RETRY_CODES_KEY]
    if (!Array.isArray(raw)) return
    const list = raw as unknown[]
    publish({
      retryCodes: list.filter((code): code is number =>
        typeof code === 'number' && Number.isInteger(code)
        && code >= RETRY_CODE_MIN && code <= RETRY_CODE_MAX),
    })
  },
}

export function renderRetry(data?: unknown): void {
  renderNumericPanel(retryPanel, data)
}

export async function loadRetry(): Promise<void> {
  await loadNumericPanel(retryPanel)
}

export async function saveRetryField(field: NumberField, raw: string): Promise<void> {
  await saveNumericField(retryPanel, field, raw)
}

/** 增删后的统一提交：乐观更新本地值 → PUT → 用响应里的生效值重画 */
async function saveRetryCodes(codes: number[]): Promise<void> {
  if (getBusyScope()) return
  publish({ retryCodes: codes })
  beginBusy('codes')
  try {
    const saved = await shared().workbuddyDesktop?.saveRetry({ [NO_RETRY_CODES_KEY]: codes })
    // PUT 契约返回生效后的全量值（含三个数字项），交给面板统一回填，
    // 顺带把徽章重画成后端确认的形态（排序去重后的结果）
    renderNumericPanel(retryPanel, saved)
    toast(t('✅ 已保存：指定错误码直接换号'))
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadNumericPanel(retryPanel) // 回滚到后端的真实值
  } finally {
    endBusy()
  }
}

/** 校验并添加一枚：整数、100–599、去重、限量（口径与后端 400 文案同源） */
export async function addRetryCode(raw: string): Promise<void> {
  const codes = getSnapshot().retryCodes
  if (codes === null) return
  const text = String(raw ?? '').trim()
  if (!text) return
  if (!/^\d+$/.test(text) || Number(text) < RETRY_CODE_MIN || Number(text) > RETRY_CODE_MAX) {
    toast(t('状态码必须是 {min}–{max} 的整数（收到: {text}）', {
      min: RETRY_CODE_MIN, max: RETRY_CODE_MAX, text,
    }), 'err')
    return
  }
  const code = Number(text)
  if (codes.includes(code)) { toast(t('状态码 {code} 已在名单里', { code })); return }
  if (codes.length >= RETRY_MAX_CODES) {
    toast(t('名单最多 {max} 个状态码', { max: RETRY_MAX_CODES }), 'err')
    return
  }
  await saveRetryCodes([...codes, code])
}

/** 删除一枚（点徽章上的 ✕） */
export async function removeRetryCode(code: number): Promise<void> {
  const codes = getSnapshot().retryCodes
  if (!codes || !codes.includes(code)) return
  await saveRetryCodes(codes.filter(item => item !== code))
}

/** 输入框为空时退格删最后一枚（与 GitHub Topics 一致） */
export async function dropLastRetryCode(): Promise<void> {
  const codes = getSnapshot().retryCodes
  if (!codes?.length) return
  await saveRetryCodes(codes.slice(0, -1))
}

/* ─── 请求超时 ─────────────────────────────── */

const timeoutsPanel: NumericPanel = {
  scope: 'timeouts',
  fields: TIMEOUT_FIELDS,
  consoleLabel: '读取请求超时设置',
  get: () => shared().workbuddyDesktop?.getTimeouts(),
  save: patch => shared().workbuddyDesktop?.saveTimeouts(patch),
  read: () => getSnapshot().timeouts,
  write: state => publish({ timeouts: state }),
}

export async function loadTimeouts(): Promise<void> {
  try {
    renderNumericPanel(timeoutsPanel, await consumeBootstrapSection('timeouts', () => timeoutsPanel.get()))
  } catch (error) {
    console.warn(`${timeoutsPanel.consoleLabel}失败:`, errorMessage(error))
    renderNumericPanel(timeoutsPanel, null)
  }
}

export async function saveTimeoutField(field: NumberField, raw: string): Promise<void> {
  await saveNumericField(timeoutsPanel, field, raw)
}

/* ─── 下游流式心跳保活（/api/stream-keepalive）── */

let streamKeepaliveSeq = 0

function applyStreamKeepalive(data: unknown, keepSaveError = false): boolean {
  const saveError = keepSaveError ? getSnapshot().streamKeepalive.saveError : ''
  if (!data || typeof data !== 'object') {
    publish({ streamKeepalive: { ...getSnapshot().streamKeepalive, status: 'unavailable', saveError } })
    return false
  }
  const source = data as { enabled?: unknown; seconds?: unknown; minSeconds?: unknown; maxSeconds?: unknown }
  const seconds = Number(source.seconds) || 15
  publish({
    streamKeepalive: {
      status: 'ready',
      enabled: source.enabled !== false,
      seconds,
      min: Number(source.minSeconds) || 1,
      max: Number(source.maxSeconds) || 300,
      saveError,
    },
  })
  return true
}

export function clearStreamKeepaliveError(): void {
  if (!getSnapshot().streamKeepalive.saveError) return
  publish({ streamKeepalive: { ...getSnapshot().streamKeepalive, saveError: '' } })
}

export async function loadStreamKeepalive(): Promise<void> {
  const seq = ++streamKeepaliveSeq
  try {
    const data = await consumeBootstrapSection('streamKeepalive', () => shared().workbuddyDesktop?.getStreamKeepalive())
    if (seq === streamKeepaliveSeq) applyStreamKeepalive(data, true)
  } catch (error) {
    console.warn('读取流式心跳保活设置失败:', errorMessage(error))
    if (seq === streamKeepaliveSeq) {
      publish({ streamKeepalive: { ...getSnapshot().streamKeepalive, status: 'unavailable' } })
    }
  }
}

export async function reloadStreamKeepalive(): Promise<void> {
  if (getBusyScope()) { repaint(); return }
  markBootstrapSectionConsumed('streamKeepalive')
  const seq = ++streamKeepaliveSeq
  beginBusy('streamKeepalive')
  try {
    const data = await shared().workbuddyDesktop?.getStreamKeepalive()
    if (seq === streamKeepaliveSeq) applyStreamKeepalive(data, false)
  } catch (error) {
    console.warn('重新读取流式心跳保活设置失败:', errorMessage(error))
    if (seq === streamKeepaliveSeq) {
      publish({ streamKeepalive: { ...getSnapshot().streamKeepalive, status: 'unavailable', saveError: '' } })
    }
  } finally {
    endBusy()
  }
}

export async function saveStreamKeepalive(patch: { enabled?: boolean; seconds?: number }): Promise<void> {
  if (getBusyScope() || getSnapshot().streamKeepalive.status !== 'ready') { repaint(); return }
  const seq = ++streamKeepaliveSeq
  beginBusy('streamKeepalive')
  publish({ streamKeepalive: { ...getSnapshot().streamKeepalive, saveError: '' } })
  try {
    const data = await shared().workbuddyDesktop?.saveStreamKeepalive(patch)
    if (seq !== streamKeepaliveSeq) return
    if (!applyStreamKeepalive(data, false)) {
      throw new Error(t('保存失败，请重试'))
    }
    if ((data as { saved?: unknown } | null)?.saved === false) {
      toast(t('设置已生效，但写入磁盘失败，重启后会恢复原值'), 'warn')
    }
  } catch {
    if (seq !== streamKeepaliveSeq) return
    const msg = t('保存失败，请重试')
    publish({ streamKeepalive: { ...getSnapshot().streamKeepalive, saveError: msg } })
    try {
      const data = await shared().workbuddyDesktop?.getStreamKeepalive()
      if (seq === streamKeepaliveSeq) applyStreamKeepalive(data, true)
    } catch {
      if (seq === streamKeepaliveSeq) {
        publish({ streamKeepalive: { ...getSnapshot().streamKeepalive, status: 'unavailable', saveError: msg } })
      }
    }
  } finally {
    endBusy()
  }
}


export async function refreshRetry(): Promise<void> {
  await loadRetry()
  toast(t('重试设置已刷新'))
}

export async function refreshTimeouts(): Promise<void> {
  markBootstrapSectionConsumed('timeouts')
  await loadTimeouts()
  toast(t('超时设置已刷新'))
}

export async function refreshQueue(): Promise<void> {
  markBootstrapSectionConsumed('queue')
  await loadQueue()
  toast(t('排队等待设置已刷新'))
}

export async function refreshImageCompress(): Promise<void> {
  markBootstrapSectionConsumed('imageCompress')
  await loadImageCompress()
  toast(t('会话图片压缩设置已刷新'))
}

export async function refreshCaptchaPool(): Promise<void> {
  await loadCaptchaPool()
  toast(t('验证码令牌池设置已刷新'))
}

export async function refreshRouting(): Promise<void> {
  await loadRouting()
  toast(t('路由设置已刷新'))
}
