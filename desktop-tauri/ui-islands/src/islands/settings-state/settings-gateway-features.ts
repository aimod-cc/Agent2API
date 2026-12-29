import {
  errorMessage,
  normalizeDebugMode,
  shared,
  toast,
  type ClineHeadersData,
  type DebugModeLevel,
  type ModelsDevState,
} from '../settings-model'
import { privacyStateFrom, type PrivacyPatch, type PrivacyPreviewResult } from '../settings-privacy-model'
import { sanitizeStateFrom, type SanitizePatch } from '../settings-sanitize-model'
import { t } from '../../i18n'
import type { ModelsDevPanelState } from './settings-types'
import { consumeBootstrapSection, markBootstrapSectionConsumed } from './settings-bootstrap'
import { beginBusy, endBusy, getBusyScope, getSnapshot, publish, repaint } from './settings-store'

/* ─── 调试模式 / 指纹脱敏 ── */

let debugRevision = 0

export function renderDebug(data?: unknown): void {
  if (data === undefined) return
  const record = data && typeof data === 'object' && !Array.isArray(data)
    ? data as Record<string, unknown> : null
  const mode = record
    ? (normalizeDebugMode(record.mode) ?? normalizeDebugMode(record.debugMode))
    : null
  if (!record || mode === null) {
    publish({ debug: { ...getSnapshot().debug, status: 'unavailable' } })
    return
  }
  const previous = getSnapshot().debug
  const hasCount = record.count !== undefined && record.count !== null
  const hasLimit = record.limit !== undefined && record.limit !== null
  const count = hasCount ? Number(record.count) : Number.NaN
  const limit = hasLimit ? Number(record.limit) : Number.NaN
  publish({
    debug: {
      status: 'ready',
      mode,
      on: mode !== 'off',
      count: hasCount ? (Number.isInteger(count) ? count : null) : previous.count,
      limit: hasLimit ? (Number.isInteger(limit) ? limit : null) : previous.limit,
    },
  })
}

async function readDebug(useBootstrap = false, lightweight = false): Promise<void> {
  const revision = ++debugRevision
  try {
    const fetchDebug = () => (lightweight
      ? shared().workbuddyDesktop?.getDebug({ lightweight: true })
      : shared().workbuddyDesktop?.getDebug())
    const data = useBootstrap
      ? await consumeBootstrapSection('debug', fetchDebug)
      : await fetchDebug()
    if (revision === debugRevision) renderDebug(data ?? null)
  } catch (error) {
    if (revision !== debugRevision) return
    console.warn('读取调试模式设置失败:', errorMessage(error))
    if (!lightweight || getSnapshot().debug.status !== 'ready') {
      renderDebug(null)
    }
  }
}

export async function loadDebug(options?: { lightweight?: boolean }): Promise<void> {
  if (getBusyScope() !== 'debug') await readDebug(true, options?.lightweight === true)
}

export async function saveDebug(next: DebugModeLevel | boolean): Promise<void> {
  if (getBusyScope() || getSnapshot().debug.status !== 'ready') { repaint(); return }
  const nextMode: DebugModeLevel = typeof next === 'boolean' ? (next ? 'all' : 'off') : next
  // 保存开始后，先前的读取结果不能覆盖新状态。
  const previous = getSnapshot().debug
  if (previous.mode === nextMode) return
  debugRevision += 1
  beginBusy('debug')
  publish({ debug: { ...previous, mode: nextMode, on: nextMode !== 'off' } })
  try {
    const bridge = shared().workbuddyDesktop
    if (!bridge?.saveDebug) throw new Error(t('主进程桥不可用'))
    const saved = await bridge.saveDebug(nextMode)
    renderDebug(saved ?? null)
    if (getSnapshot().debug.status !== 'ready' || getSnapshot().debug.mode !== nextMode) {
      throw new Error(t('未能读取调试模式设置，请稍后重试'))
    }
    toast(
      nextMode === 'all'
        ? t('✅ 调试模式已设为「全部」')
        : nextMode === 'errors_only'
          ? t('✅ 调试模式已设为「仅错误」')
          : t('✅ 调试模式已关闭'),
    )
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    publish({ debug: previous })
    await readDebug()
  } finally {
    endBusy()
  }
}

export function renderSanitize(data?: unknown): void {
  if (data === undefined) return
  publish({ sanitize: sanitizeStateFrom(data, getSnapshot().sanitize) })
}

export async function loadSanitize(): Promise<void> {
  try {
    renderSanitize(await consumeBootstrapSection('sanitize', () => shared().workbuddyDesktop?.getSanitize()))
  } catch (error) {
    console.warn('读取关键词替换设置失败:', errorMessage(error))
    renderSanitize(null)
  }
}

export async function saveSanitize(next: boolean): Promise<void> {
  await saveSanitizeConfig({ sanitizeBlacklistFingerprints: next }, next
    ? t('✅ 关键词替换已开启') : t('已关闭关键词替换'))
}

export async function saveSanitizeConfig(patch: SanitizePatch, message?: string): Promise<boolean> {
  if (getBusyScope()) { repaint(); return false }
  beginBusy('sanitize')
  try {
    const api = shared().workbuddyDesktop
    if (!api?.saveSanitize) throw new Error(t('主进程桥不可用'))
    const request = !getSnapshot().sanitize.editable && typeof patch.sanitizeBlacklistFingerprints === 'boolean'
      ? patch.sanitizeBlacklistFingerprints : patch
    const data = await api.saveSanitize(request)
    const state = sanitizeStateFrom(data, getSnapshot().sanitize)
    if (state.status !== 'ready') throw new Error(t('未能读取保存后的关键词替换设置'))
    publish({ sanitize: state })
    toast(
      state.saved
        ? message ?? t('✅ 关键词替换设置已保存')
        : t('关键词替换设置仅本次运行生效，写入数据库失败，请检查配置目录'),
      state.saved ? 'ok' : 'err',
    )
    return true
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    return false
  } finally {
    endBusy()
  }
}

/* ─── 隐私脱敏 ── */

export function renderPrivacy(data?: unknown): void {
  if (data === undefined) return
  publish({ privacy: privacyStateFrom(data, getSnapshot().privacy) })
}

export async function loadPrivacy(): Promise<void> {
  try {
    renderPrivacy(await consumeBootstrapSection('privacy', () => shared().workbuddyDesktop?.getPrivacy?.()))
  } catch (error) {
    console.warn('读取隐私脱敏设置失败:', errorMessage(error))
    renderPrivacy(null)
  }
}

export async function refreshPrivacy(): Promise<void> {
  markBootstrapSectionConsumed('privacy')
  await loadPrivacy()
  toast(t('隐私脱敏设置已刷新'))
}

export async function savePrivacyConfig(
  patch: PrivacyPatch,
  message?: string,
): Promise<{ ok: boolean; error?: string }> {
  if (getBusyScope()) { repaint(); return { ok: false } }
  beginBusy('privacy')
  try {
    const api = shared().workbuddyDesktop
    if (!api?.savePrivacy) throw new Error(t('主进程桥不可用'))
    const data = await api.savePrivacy(patch as Record<string, unknown>)
    const state = privacyStateFrom(data, getSnapshot().privacy)
    if (state.status !== 'ready') throw new Error(t('未能读取保存后的隐私脱敏设置'))
    publish({ privacy: state })
    toast(
      state.saved
        ? message ?? t('✅ 隐私脱敏设置已保存')
        : t('隐私脱敏设置仅本次运行生效，写入数据库失败，请检查配置目录'),
      state.saved ? 'ok' : 'err',
    )
    return { ok: true }
  } catch (error) {
    const detail = errorMessage(error)
    toast(t('保存失败：{message}', { message: detail }), 'err')
    return { ok: false, error: detail }
  } finally {
    endBusy()
  }
}

export async function testPrivacyPreview(
  text: string,
  draftConfig: PrivacyPatch,
): Promise<PrivacyPreviewResult> {
  const api = shared().workbuddyDesktop
  if (!api?.testPrivacy) throw new Error(t('主进程桥不可用'))
  const res = await api.testPrivacy({
    text,
    config: draftConfig as Record<string, unknown>,
  })
  if (!res || typeof res !== 'object') {
    throw new Error(t('模拟测试返回无效结果'))
  }
  return res as PrivacyPreviewResult
}

/* ─── 开发者角色兼容（developer 角色消息归一为 system）── */

export function renderDeveloperRoleCompat(data?: unknown): void {
  if (data === undefined) return
  if (!data || typeof data !== 'object') {
    publish({ developerRoleCompat: { status: 'unavailable', on: false } })
    return
  }
  const record = data as Record<string, unknown>
  publish({ developerRoleCompat: { status: 'ready', on: record.developerRoleCompat === true } })
}

export async function loadDeveloperRoleCompat(): Promise<void> {
  try {
    renderDeveloperRoleCompat(await consumeBootstrapSection('developerRoleCompat', () => shared().workbuddyDesktop?.getDeveloperRoleCompat()))
  } catch (error) {
    console.warn('读取开发者角色兼容设置失败:', errorMessage(error))
    renderDeveloperRoleCompat(null)
  }
}

export async function saveDeveloperRoleCompat(next: boolean): Promise<void> {
  if (getBusyScope()) { repaint(); return }
  beginBusy('developerRoleCompat')
  publish({ developerRoleCompat: { status: 'ready', on: next } })
  try {
    const saved = await shared().workbuddyDesktop?.saveDeveloperRoleCompat(next)
    renderDeveloperRoleCompat(saved)
    toast(next ? t('✅ 开发者角色兼容已开启') : t('已关闭开发者角色兼容'))
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadDeveloperRoleCompat() // 回滚到后端的真实值
  } finally {
    endBusy()
  }
}

/* ─── 第三方模型回答完自动折叠过程（给 Responses 助手消息补阶段标记）── */

export function renderReasoningCollapse(data?: unknown): void {
  if (data === undefined) return
  if (!data || typeof data !== 'object') {
    publish({ reasoningCollapse: { status: 'unavailable', on: false } })
    return
  }
  const record = data as Record<string, unknown>
  publish({ reasoningCollapse: { status: 'ready', on: record.thirdPartyReasoningCollapse === true } })
}

export async function loadReasoningCollapse(): Promise<void> {
  try {
    renderReasoningCollapse(await consumeBootstrapSection('reasoningCollapse', () => shared().workbuddyDesktop?.getReasoningCollapse()))
  } catch (error) {
    console.warn('读取第三方模型回答完自动折叠过程设置失败:', errorMessage(error))
    renderReasoningCollapse(null)
  }
}

export async function saveReasoningCollapse(next: boolean): Promise<void> {
  if (getBusyScope()) { repaint(); return }
  beginBusy('reasoningCollapse')
  publish({ reasoningCollapse: { status: 'ready', on: next } })
  try {
    const saved = await shared().workbuddyDesktop?.saveReasoningCollapse(next)
    renderReasoningCollapse(saved)
    toast(next ? t('✅ 第三方模型回答完自动折叠过程已开启') : t('已关闭第三方模型回答完自动折叠过程'))
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadReasoningCollapse() // 回滚到后端的真实值
  } finally {
    endBusy()
  }
}

/* ─── Cline 伪装头（转发头的逐键覆盖）── */

/** 非字符串值一律丢弃（后端只会给字符串，这里是给「形状不对的响应」兜底） */
function asStringTable(value: unknown): Record<string, string> {
  if (!value || typeof value !== 'object') return {}
  const out: Record<string, string> = {}
  for (const [key, text] of Object.entries(value as Record<string, unknown>)) {
    if (typeof text === 'string') out[key] = text
  }
  return out
}

export function renderClineHeaders(data?: unknown): void {
  if (data === undefined) return
  if (!data || typeof data !== 'object') {
    publish({ clineHeaders: { status: 'unavailable', defaults: {}, overrides: {}, effective: {} } })
    return
  }
  const record = data as ClineHeadersData
  publish({
    clineHeaders: {
      status: 'ready',
      defaults: asStringTable(record.defaults),
      overrides: asStringTable(record.overrides),
      effective: asStringTable(record.effective),
    },
  })
}

export async function loadClineHeaders(): Promise<void> {
  try {
    renderClineHeaders(await shared().workbuddyDesktop?.getClineHeaders())
  } catch (error) {
    console.warn('读取 Cline 伪装头失败:', errorMessage(error))
    renderClineHeaders(null)
  }
}

export async function refreshClineHeaders(): Promise<void> {
  await loadClineHeaders()
  toast(t('Cline 伪装头已刷新'))
}

/**
 * 整体替换覆盖表（与后端 PUT 同语义）：伪装头面板把编辑后的整张表提交 ——
 * 默认行「值改回了默认」就不进表、值留空 = 该头不发、删掉的行 = 回落默认。
 * 空表 = 全部回落默认（「恢复默认」按钮就是存一份空表）。
 */
export async function saveClineHeaders(overrides: Record<string, string>): Promise<void> {
  if (getBusyScope()) { repaint(); return }
  beginBusy('clineHeaders')
  try {
    const saved = await shared().workbuddyDesktop?.saveClineHeaders(overrides)
    renderClineHeaders(saved)
    toast(t('✅ Cline 伪装头已保存'))
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadClineHeaders() // 回滚到后端的真实值
  } finally {
    endBusy()
  }
}

/* ─── 网关面跨域访问（/v1/* 的 CORS，默认关）── */

export function renderCors(data?: unknown): void {
  if (data === undefined) return
  if (!data || typeof data !== 'object') {
    publish({ cors: { status: 'unavailable', on: false } })
    return
  }
  const record = data as Record<string, unknown>
  publish({ cors: { status: 'ready', on: record.corsEnabled === true } })
}

export async function loadCors(): Promise<void> {
  try {
    renderCors(await consumeBootstrapSection('cors', () => shared().workbuddyDesktop?.getCors()))
  } catch (error) {
    console.warn('读取网关跨域访问设置失败:', errorMessage(error))
    renderCors(null)
  }
}

export async function saveCors(next: boolean): Promise<void> {
  if (getBusyScope()) { repaint(); return }
  beginBusy('cors')
  publish({ cors: { status: 'ready', on: next } })
  try {
    const saved = await shared().workbuddyDesktop?.saveCors(next)
    renderCors(saved)
    toast(next ? t('网关跨域访问已开启') : t('已关闭网关跨域访问'))
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadCors() // 回滚到后端的真实值
  } finally {
    endBusy()
  }
}

/* ─── 额度快照只读接口（GET /v1/quota，默认关）── */

export function renderQuotaApi(data?: unknown): void {
  if (data === undefined) return
  if (!data || typeof data !== 'object') {
    publish({ quotaApi: { status: 'unavailable', on: false } })
    return
  }
  const record = data as Record<string, unknown>
  publish({ quotaApi: { status: 'ready', on: record.quotaApiEnabled === true } })
}

export async function loadQuotaApi(): Promise<void> {
  try {
    renderQuotaApi(await consumeBootstrapSection('quotaApi', () => shared().workbuddyDesktop?.getQuotaApi()))
  } catch (error) {
    console.warn('读取额度快照只读接口设置失败:', errorMessage(error))
    renderQuotaApi(null)
  }
}

export async function saveQuotaApi(next: boolean): Promise<void> {
  if (getBusyScope()) { repaint(); return }
  beginBusy('quotaApi')
  publish({ quotaApi: { status: 'ready', on: next } })
  try {
    const saved = await shared().workbuddyDesktop?.saveQuotaApi(next)
    renderQuotaApi(saved)
    toast(next ? t('额度快照只读接口已开启') : t('已关闭额度快照只读接口'))
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadQuotaApi()
  } finally {
    endBusy()
  }
}


/* ─── models.dev 模型元数据（能力位与逐模型思考档位）── */

/** 把后端的响应折成面板状态（两处调用共用：读设置与刷新后的回读） */
function modelsDevState(state: ModelsDevState | null | undefined): ModelsDevPanelState {
  if (!state || typeof state !== 'object') {
    return { status: 'unavailable', enabled: true, source: '', updatedAt: 0, count: 0 }
  }
  return {
    status: 'ready',
    // 缺字段时按「开」处理：这个开关默认开（后端同理），显示成关会让用户以为
    // 自己没开过，而去拨一个本来已经生效的开关
    enabled: state.modelsDevEnabled !== false,
    source: typeof state.source === 'string' ? state.source : '',
    updatedAt: Number(state.updatedAt) || 0,
    count: Number(state.count) || 0,
  }
}

export async function loadModelsDev(): Promise<void> {
  try {
    const state = await consumeBootstrapSection('modelsMetadata', () => shared().workbuddyDesktop?.getModelsDev?.())
    publish({ modelsDev: modelsDevState(state) })
  } catch (error) {
    publish({ modelsDev: { ...getSnapshot().modelsDev, status: 'unavailable' } })
    console.warn('读取 models.dev 元数据设置失败:', errorMessage(error))
  }
}

export async function saveModelsDev(next: boolean): Promise<void> {
  if (getBusyScope()) { repaint(); return }
  beginBusy('modelsDev')
  publish({ modelsDev: { ...getSnapshot().modelsDev, enabled: next } })
  try {
    const state = await shared().workbuddyDesktop?.saveModelsDev?.(next)
    publish({ modelsDev: modelsDevState(state) })
    toast(next ? t('✅ models.dev 模型元数据已开启') : t('已关闭 models.dev 联网刷新'))
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadModelsDev() // 回滚到后端的真实值
  } finally {
    endBusy()
  }
}

/**
 * 「立即刷新」：真去拉一次 models.dev（不是重读设置）。
 *
 * 与别处的刷新按钮语义不同 —— 那些按钮重读的是**本机配置**，这一个打的是
 * **公网**，结果行按各家目录刷新那套三档文案讲清楚（成功 / 本次没刷 / 失败）。
 */
export async function refreshModelsDev(): Promise<void> {
  if (getBusyScope()) { repaint(); return }
  beginBusy('modelsDevRefresh')
  try {
    const payload = await shared().workbuddyDesktop?.refreshModelsDev?.()
    publish({ modelsDev: modelsDevState(payload?.status) })
    const result = payload?.result
    const status = String(result?.status || '')
    if (status === 'refreshed') {
      toast(t('models.dev 元数据已更新（{count} 条）', { count: Number(result?.count) || 0 }))
      void (window as unknown as { wbProviders?: { refreshCustom?: () => Promise<unknown> } }).wbProviders?.refreshCustom?.()
    } else if (status === 'failed') {
      toast(t('刷新失败：{message}', { message: String(result?.message || '') }), 'err')
    } else {
      // skipped：未到间隔 / 设置里关着 —— 原因由后端给，原样透出
      toast(String(result?.message || t('本次无需刷新')))
    }
  } catch (error) {
    toast(t('刷新失败：{message}', { message: errorMessage(error) }), 'err')
    await loadModelsDev()
  } finally {
    endBusy()
  }
}


export async function refreshDebug(): Promise<void> {
  markBootstrapSectionConsumed('debug')
  await loadDebug()
  toast(t('调试模式设置已刷新'))
}

export async function refreshSanitize(): Promise<void> {
  markBootstrapSectionConsumed('sanitize')
  await loadSanitize()
  toast(t('关键词替换设置已刷新'))
}

export async function refreshDeveloperRoleCompat(): Promise<void> {
  markBootstrapSectionConsumed('developerRoleCompat')
  await loadDeveloperRoleCompat()
  toast(t('开发者角色兼容设置已刷新'))
}

export async function refreshReasoningCollapse(): Promise<void> {
  markBootstrapSectionConsumed('reasoningCollapse')
  await loadReasoningCollapse()
  toast(t('第三方模型回答完自动折叠过程设置已刷新'))
}

export async function refreshCors(): Promise<void> {
  markBootstrapSectionConsumed('cors')
  await loadCors()
  toast(t('网关跨域访问设置已刷新'))
}

export async function refreshQuotaApi(): Promise<void> {
  markBootstrapSectionConsumed('quotaApi')
  await loadQuotaApi()
  toast(t('额度快照只读接口设置已刷新'))
}
