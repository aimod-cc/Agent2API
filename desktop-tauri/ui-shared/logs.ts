import { isUsageVerificationRequiredCode, usageFailureDetail, usageFailureLabel, usageFailureMessage, usageRouteText, usageStopText, type UsageQueryDiagnostics } from './usage-query-state'

export type LogView = 'important' | 'all' | 'debug'
export type LogEntry = {
  id?: number
  ts?: number
  level?: string
  category?: string
  message?: string
  data?: Record<string, unknown> | null
}
export type LogGroup = {
  id: number
  firstTs: number
  lastTs: number
  count: number
  entry: LogEntry
  entries: LogEntry[]
}
export type LogPage = {
  entries?: LogEntry[]
  groups?: LogGroup[]
  total?: number
  matched?: number
  grouped?: number
  offset?: number
  limit?: number
  lastId?: number
  byLevel?: Record<string, number>
  categories?: Record<string, string>
  debugEnabled?: boolean
}
export type LogQuery = {
  view?: LogView
  aggregate?: boolean
  offset?: number
  limit?: number
  untilId?: number
  sinceId?: number
  level?: string
  category?: string
  keyword?: string
  start?: number
  end?: number
  startDate?: string
  endDate?: string
}

type Translate = (text: string, params?: Record<string, string | number>) => string

export function logQueryString(query: LogQuery): string {
  const params = new URLSearchParams()
  for (const [key, value] of Object.entries(query)) {
    if (value !== undefined && value !== '') params.set(key, typeof value === 'boolean' ? (value ? '1' : '0') : String(value))
  }
  return params.toString()
}

export function logGroups(page: LogPage | null | undefined): LogGroup[] {
  if (Array.isArray(page?.groups)) return page.groups
  return (page?.entries || []).map((entry, index) => ({
    id: entry.id ?? index, firstTs: entry.ts ?? 0, lastTs: entry.ts ?? 0,
    count: 1, entry, entries: [entry],
  }))
}

export function logText(entry: LogEntry, key: string): string {
  const value = entry.data?.[key]
  return typeof value === 'string' || typeof value === 'number' ? String(value) : ''
}

export function logLevel(level: string | undefined, t: Translate): string {
  switch (level) {
    case 'debug': return t('调试')
    case 'warn': return t('警告')
    case 'error': return t('错误')
    default: return t('信息')
  }
}

export function logCategory(category: string | undefined, t: Translate): string {
  switch (category) {
    case 'server': return t('服务')
    case 'auth': return t('登录')
    case 'account': return t('账号')
    case 'model': return t('模型')
    case 'upstream': return t('上游')
    case 'config': return t('配置')
    case 'checkin': return t('自动签到')
    case 'maintenance': return t('系统维护')
    case 'update': return t('软件版本检查')
    case 'desensitize': return t('脱敏')
    case 'plugin': return t('插件')
    default: return category || '—'
  }
}

function logComponent(component: string, t: Translate): string {
  switch (component) {
    case 'Server': return t('服务')
    case 'Init': return t('初始化')
    case 'Logs': return t('日志')
    case 'HTTP': return t('网络请求')
    case 'Storage': return t('存储')
    case 'Config': return t('配置')
    case 'Security': return t('安全')
    case 'Login':
    case 'Auth': return t('登录')
    case 'Accounts': return t('账号')
    case 'Usage': return t('用量查询')
    case 'Models':
    case 'Model': return t('模型')
    case 'Upstream': return t('上游')
    case 'Billing': return t('计费')
    case 'Activity': return t('活动')
    case 'Desensitize': return t('脱敏')
    case 'Checkin': return t('自动签到')
    case 'Maintenance': return t('系统维护')
    case 'Update': return t('软件版本检查')
    case 'Plugin': return t('插件')
    case 'LocalDirect': return t('本机采集')
    default: return component
  }
}

export function logSource(entry: LogEntry, t: Translate): string {
  return logText(entry, 'pluginName') || logText(entry, 'providerLabel') || logText(entry, 'provider')
    || logComponent(logText(entry, 'component'), t) || logCategory(entry.category, t)
}

function pluginShutdownState(entry: LogEntry): 'normal' | 'remote_unknown' | 'failed' {
  if (entry.level === 'warn' || entry.level === 'error') return 'failed'
  if (entry.data?.localExited !== true) return 'failed'
  return (logNumber(entry, 'remoteUnknown') ?? 0) > 0 ? 'remote_unknown' : 'normal'
}

export function isWasmDiagnostic(entry: LogEntry): boolean {
  return entry.category === 'plugin' && Boolean(logText(entry, 'moduleDigest'))
}

export function logWasmAction(entry: LogEntry, t: Translate): string {
  if (!isWasmDiagnostic(entry)) return ''
  switch (logText(entry, 'action')) {
    case 'usage.query': return t('余额查询')
    case 'conversation':
    case 'chat': return t('对话请求')
    case 'token.ensure': return t('获取可用凭证')
    case 'token.refresh': return t('凭证续期')
    case 'token.expiring': return t('检查凭证有效期')
    case 'models.list': return t('获取模型列表')
    case 'models.refresh': return t('刷新模型列表')
    case 'checkin.claim': return t('自动签到')
    case 'claim': return t('福利领取')
    case 'claim.status': return t('查询福利状态')
    case 'images.generate': return t('图片生成')
    case 'images.edit': return t('图片编辑')
    case 'tasks.run': return t('后台任务')
    case 'tasks.list': return t('获取任务列表')
    case 'account.normalize': return t('账号导入')
    case 'account.view': return t('获取账号信息')
    case 'account.identity': return t('识别账号')
    case 'login.start': return t('发起登录')
    case 'login.poll': return t('查询登录状态')
    case 'login.callback': return t('登录授权')
    case 'login.cancel': return t('取消登录')
    case 'admin.action': return t('账号管理操作')
    case 'init': return t('插件初始化')
    default: return ''
  }
}

export function logWasmPhase(entry: LogEntry, t: Translate): string {
  if (!isWasmDiagnostic(entry)) return ''
  switch (logText(entry, 'phase')) {
    case 'queued': return t('等待执行')
    case 'preparing': return t('调用准备')
    case 'instantiating': return t('初始化插件')
    case 'allocating': return t('分配内存')
    case 'executing': return t('插件执行')
    case 'decoding': return t('解析结果')
    default: return ''
  }
}

function wasmReasonLabel(reason: string, t: Translate): string {
  switch (reason) {
    case 'proxy_unavailable': return t('账号代理不可用')
    case 'capacity': return t('插件并发繁忙')
    case 'resource': return t('插件资源超限')
    case 'fuel_window': return t('单次处理窗口计算额度耗尽')
    case 'fuel_total': return t('单次调用计算额度耗尽')
    case 'stack': return t('插件执行栈溢出')
    case 'memory': return t('插件内存超限')
    case 'input': return t('请求体积超过上限')
    case 'table': return t('插件表容量超限')
    case 'host_memory': return t('共享内存预算超限')
    case 'timeout': return t('调用等待超时')
    case 'cancelled': return t('调用已取消')
    case 'unavailable': return t('插件已关闭')
    case 'trap': return t('插件内部异常中断')
    case 'protocol': return t('插件返回消息格式异常')
    case 'forbidden': return t('权限或上下文校验未通过')
    case 'bad_params': return t('调用参数无效')
    case 'not_found': return t('目标账号或资源不存在')
    case 'host_error': return t('调用前置检查未通过')
    default: return ''
  }
}

function wasmFallbackReason(entry: LogEntry, t: Translate): string {
  const phase = logWasmPhase(entry, t)
  const reason = wasmReasonLabel(logText(entry, 'reason'), t)
  if (phase && reason) return t('{phase}阶段：{reason}', { phase, reason })
  if (reason) return reason
  if (phase) return t('{phase}阶段未完成', { phase })
  return ''
}

export function logSummary(entry: LogEntry, t: Translate): string {
  if (!isWasmDiagnostic(entry) && logText(entry, 'action') === 'usage.query') {
    const code = logText(entry, 'code')
    if (isUsageVerificationRequiredCode(code)) return t('账号待验证')
    if (code === 'antigravity_eligibility') return t('账号资格受限')
    if (code === 'antigravity_scope_relogin') return t('账号需重新登录')
    const diagnostics = entry.data?.diagnostics as UsageQueryDiagnostics | undefined
    const reason = usageFailureLabel(diagnostics?.reason, t)
    if (logText(entry, 'detail') && reason && code.startsWith('usage_network_')) {
      return t('余额查询失败：{reason}', { reason })
    }
    if (code === 'usage_queue_timeout') return t('余额查询排队超时')
    if (code === 'usage_timeout') return t('余额查询超时')
  }
  if (logText(entry, 'action') === 'plugin.startup.summary') {
    const ready = logNumber(entry, 'readyCount') ?? 0
    const failed = logNumber(entry, 'failedCount') ?? 0
    const blocked = logNumber(entry, 'blockedCount') ?? 0
    if (!failed && !blocked) return t('插件启动完成，{n} 个已就绪', { n: ready })
    return t('插件启动存在异常')
  }
  if (logText(entry, 'action') === 'plugin.startup') {
    switch (logText(entry, 'phase')) {
      case 'ready': return t('插件已就绪')
      case 'failed': return t('插件启动失败')
      case 'timeout': return t('插件启动超时')
      case 'blocked': return t('插件暂不可用，等待运行环境恢复')
      default: return t('插件未能就绪')
    }
  }
  switch (logText(entry, 'action')) {
    case 'plugin.failure': return t('插件暂时无法使用')
    case 'plugin.exit': return t('插件进程已退出')
    case 'plugin.recovered': return t('插件已恢复运行')
    case 'plugin.shutdown': {
      const state = pluginShutdownState(entry)
      if (state === 'normal') return t('插件已停止')
      if (state === 'remote_unknown') return t('插件已停止，远端状态未确认')
      return t('插件未能正常停止')
    }
  }
  const summary = logText(entry, 'summary') || (entry.message || '').replace(/^(?:\[[^\]]+\]\s*)+/, '')
  switch (summary) {
    case '计费接口请求': return t('计费接口请求')
    case '上游接口请求': return t('上游接口请求')
    case '出站参数归一': return t('出站参数归一')
    case '补充系统消息': return t('补充系统消息')
    case '余额查询完成': return t('余额查询完成')
    case '余额查询未配置': return t('余额查询未配置')
    case '当前账号暂无可查额度': return t('当前账号暂无可查额度')
    case '账号待验证': return t('账号待验证')
    case '账号资格受限': return t('账号资格受限')
    case '账号需重新登录': return t('账号需重新登录')
    case '余额查询等待账号设置': return t('余额查询等待账号设置')
    case '余额查询失败': return t('余额查询失败')
    case 'Wasm 插件计算额度耗尽（处理窗口）': return t('Wasm 插件计算额度耗尽（处理窗口）')
    case 'Wasm 插件计算额度耗尽（单次总额）': return t('Wasm 插件计算额度耗尽（单次总额）')
    case 'Wasm 插件执行栈溢出': return t('Wasm 插件执行栈溢出')
    case 'Wasm 插件内存超限': return t('Wasm 插件内存超限')
    case 'Wasm 插件请求超过输入上限': return t('Wasm 插件请求超过输入上限')
    case 'Wasm 插件表容量超限': return t('Wasm 插件表容量超限')
    case 'Wasm 插件共享内存预算超限': return t('Wasm 插件共享内存预算超限')
    case 'Wasm 插件并发繁忙': return t('Wasm 插件并发繁忙')
    case 'Wasm 插件资源超限': return t('Wasm 插件资源超限')
    case 'Wasm 插件执行异常中断': return t('Wasm 插件执行异常中断')
    case 'Wasm 插件协议响应异常': return t('Wasm 插件协议响应异常')
    case 'Wasm 插件账号代理不可用': return t('Wasm 插件账号代理不可用')
    case 'Wasm 插件调用被拒绝': return t('Wasm 插件调用被拒绝')
    case 'Wasm 插件调用参数无效': return t('Wasm 插件调用参数无效')
    case 'Wasm 插件目标资源不存在': return t('Wasm 插件目标资源不存在')
    case 'Wasm 插件调用超时': return t('Wasm 插件调用超时')
    case 'Wasm 插件调用已取消': return t('Wasm 插件调用已取消')
    case 'Wasm 插件调用已关闭': return t('Wasm 插件调用已关闭')
    case 'Wasm 插件执行未完成': return t('Wasm 插件执行未完成')
    case 'Wasm 插件沙盒资源统计': return t('Wasm 插件沙盒资源统计')
    default: return summary || '—'
  }
}

export function logNumber(entry: LogEntry, key: string): number | undefined {
  const value = entry.data?.[key]
  if (typeof value !== 'number' && (typeof value !== 'string' || !value.trim())) return undefined
  const number = Number(value)
  return Number.isFinite(number) && number >= 0 ? number : undefined
}

export function formatLogDuration(ms: number | undefined, t: Translate): string {
  if (ms === undefined) return ''
  if (ms < 1000) return t('{n} 毫秒', { n: Math.round(ms) })
  if (ms < 60_000) return t('{n} 秒', { n: Number((ms / 1000).toFixed(1)) })
  const seconds = Math.round(ms / 1000)
  return t('{minutes} 分 {seconds} 秒', { minutes: Math.floor(seconds / 60), seconds: seconds % 60 })
}

function compactLogReason(text: string): string {
  return text.replace(/\s+/g, ' ').trim()
}

function usageContextReason(entry: LogEntry, t: Translate): string {
  const detail = compactLogReason(logText(entry, 'detail'))
  const code = logText(entry, 'code')
  const diagnostics = entry.data?.diagnostics as UsageQueryDiagnostics | undefined
  const requests = Array.isArray(diagnostics?.requests) ? diagnostics.requests : []
  const failures = Array.isArray(diagnostics?.failures) ? diagnostics.failures : []
  const lastFailError = typeof failures.at(-1)?.error === 'string' ? compactLogReason(failures.at(-1)!.error!) : ''
  const lastReqDetail = typeof requests.at(-1)?.detail === 'string' ? compactLogReason(requests.at(-1)!.detail!) : ''
  const human = compactLogReason(usageFailureMessage({ error: detail || lastFailError, code, diagnostics }, t))
  const label = compactLogReason(usageFailureLabel(diagnostics?.reason, t))
  const stop = compactLogReason(usageStopText(diagnostics, t))
  const main = human || label || lastReqDetail
  const pieces = [main, stop].filter(Boolean)
  if (!pieces.length) return ''
  const summary = logSummary(entry, t)
  const combined = [...new Set(pieces)].filter(piece => piece !== summary)
  return combined.join(' · ')
}

export function logContext(entry: LogEntry, t: Translate): string {
  const parts = [logText(entry, 'accountName') || logText(entry, 'account'), logText(entry, 'model')]
  const from = logText(entry, 'from')
  const to = logText(entry, 'to')
  if (from || to) parts.push([from, to].filter(Boolean).join(' → '))
  const action = logText(entry, 'action')
  if (isWasmDiagnostic(entry)) {
    const wasmAction = logWasmAction(entry, t)
    if (wasmAction) parts.push(wasmAction)
  }
  if (action === 'plugin.startup.summary') {
    const ready = logNumber(entry, 'readyCount') ?? 0
    const failed = logNumber(entry, 'failedCount') ?? 0
    const blocked = logNumber(entry, 'blockedCount') ?? 0
    if (failed || blocked) parts.push(t('{n} 个已就绪', { n: ready }))
    if (failed) parts.push(t('{n} 个启动失败', { n: failed }))
    if (blocked) parts.push(t('{n} 个等待恢复', { n: blocked }))
  }
  const duration = formatLogDuration(logNumber(entry, 'durationMs'), t)
  if (duration) parts.push(t('用时 {duration}', { duration }))
  const status = logText(entry, 'status')
  if (status) parts.push(`HTTP ${status}`)
  if (isWasmDiagnostic(entry)) {
    const detail = compactLogReason(logText(entry, 'detail'))
    const summary = logSummary(entry, t)
    if (detail && detail !== summary) {
      parts.push(detail)
    } else if (logText(entry, 'reason')) {
      const fallback = wasmFallbackReason(entry, t)
      if (fallback && fallback !== summary) parts.push(fallback)
    }
  } else if (action === 'plugin.startup' && logText(entry, 'phase') !== 'ready') {
    const detail = compactLogReason(logText(entry, 'detail') || logText(entry, 'reason'))
    parts.push(detail || t('相关功能暂不可用，原因见详情'))
  } else if (action === 'plugin.failure' || action === 'plugin.exit') {
    const detail = compactLogReason(logText(entry, 'detail') || logText(entry, 'reason'))
    parts.push(detail || t('相关功能暂不可用，原因见详情'))
  } else if (action === 'usage.query') {
    const diagnostics = entry.data?.diagnostics as UsageQueryDiagnostics | undefined
    const attempts = diagnostics?.attempts
    if (typeof attempts === 'number' && attempts > 1) parts.push(t('尝试 {n} 次', { n: attempts }))
    const reason = usageContextReason(entry, t)
    if (reason) parts.push(reason)
  } else {
    const detail = compactLogReason(logText(entry, 'detail') || (entry.level !== 'debug' ? (logText(entry, 'reason') || logText(entry, 'error')) : ''))
    if (detail && entry.level !== 'debug' && !action.startsWith('plugin.') && detail !== logSummary(entry, t)) {
      parts.push(detail)
    }
  }
  return parts.filter(Boolean).join(' · ')
}

export function logDetailText(entry: LogEntry, t?: Translate): string {
  const detail = logText(entry, 'detail')
  const action = logText(entry, 'action')
  if (isWasmDiagnostic(entry)) {
    if (detail) return detail
    if (t && logText(entry, 'reason')) return wasmFallbackReason(entry, t)
    return ''
  }
  if (action === 'usage.query' && entry.data?.diagnostics && t) {
    const diagnostics = entry.data.diagnostics as UsageQueryDiagnostics
    const row = { error: detail, code: logText(entry, 'code'), diagnostics }
    const requests = Array.isArray(diagnostics.requests) ? diagnostics.requests : []
    const failures = Array.isArray(diagnostics.failures) ? diagnostics.failures : []
    const requestLines = requests.map(request => {
      const attempt = t('第 {n} 次尝试', { n: Number(request.attempt) || 1 })
      const route = usageRouteText(request.route, request.proxy, t)
      const status = [request.status ? `HTTP ${request.status}` : '',
        request.phase === 'failed' ? usageFailureLabel(request.reason, t) || t('请求失败')
          : request.phase === 'complete' ? request.status ? '' : t('完成') : t('未完成'),
      ].filter(Boolean).join(' · ')
      const elapsed = formatLogDuration(request.durationMs, t)
      return [attempt, [request.method, request.url].filter(Boolean).join(' '), route, status, elapsed,
        request.detail].filter(Boolean).join(' · ')
    })
    const failureLines = failures.map(failure => [
      t('第 {n} 次尝试', { n: Number(failure.attempt) || 1 }), failure.error,
      failure.code, formatLogDuration(failure.durationMs, t),
    ].filter(Boolean).join(' · '))
    return [detail ? usageFailureDetail(row, t) : usageStopText(diagnostics, t),
      ...requestLines, ...failureLines].filter(Boolean).join('\n')
  }
  if (!['plugin.failure', 'plugin.exit', 'plugin.shutdown', 'plugin.recovered'].includes(action)) return detail
  const message = (entry.message || '').replace(/^(?:(?:\[[^\]]+\]|Plugin)\s*)+/, '')
  return [...new Set([message, detail].filter(Boolean))].join('\n\n')
}

export function logAdvice(entry: LogEntry, t: Translate): string {
  if (isWasmDiagnostic(entry)) {
    switch (logText(entry, 'reason')) {
      case 'proxy_unavailable': return t('请检查该账号绑定的代理节点状态或本地代理软件是否正常运行。')
      case 'capacity': return t('当前插件并发请求较多，请稍后重试。')
      case 'timeout': return t('本次调用等待超时，请检查网络连接或稍后重试。')
      case 'input': return t('本次请求内容或图片体积过大，请新建会话或减少附件后重试。')
      case 'memory':
      case 'host_memory':
      case 'table':
      case 'fuel_window':
      case 'fuel_total':
      case 'stack':
      case 'resource':
        return t('本次调用触发插件安全资源上限，可尝试简化请求内容或更新插件版本后重试。')
      default: return ''
    }
  }
  const action = logText(entry, 'action')
  if (action === 'plugin.startup.summary') {
    return (logNumber(entry, 'failedCount') || logNumber(entry, 'blockedCount'))
      ? t('部分插件暂不可用。请在插件页查看异常插件的加载诊断。') : ''
  }
  if (action === 'plugin.startup') {
    switch (logText(entry, 'phase')) {
      case 'ready': return ''
      case 'timeout': return t('本次启动超过等待时限。请在插件页查看加载诊断，确认后重新加载。')
      case 'blocked': return t('共享运行环境尚未就绪，不代表这个插件本身损坏。请在插件页查看加载诊断。')
      default: return t('请在插件页查看加载诊断，确认原因后重新加载。')
    }
  }
  if (action === 'plugin.shutdown') {
    return pluginShutdownState(entry) === 'failed'
      ? t('请在插件页查看加载诊断，确认原因后重新加载。') : ''
  }
  if (['plugin.failure', 'plugin.exit'].includes(action)) {
    return t('请在插件页查看加载诊断，确认原因后重新加载。')
  }
  return ''
}

export function logPhase(phase: string, t: Translate): string {
  switch (phase) {
    case 'queued': return t('等待加载')
    case 'runtime': return t('准备运行环境')
    case 'starting': return t('启动进程')
    case 'loading': return t('加载插件')
    case 'waiting': return t('等待其他插件')
    case 'registering': return t('登记提供商')
    case 'ready': return t('已就绪')
    case 'failed': return t('启动失败')
    case 'timeout': return t('启动超时')
    case 'blocked': return t('等待恢复')
    default: return t('结果未确认')
  }
}

export function logSteps(entry: LogEntry, t: Translate): { label: string; duration: string }[] {
  const steps = entry.data?.steps
  if (!Array.isArray(steps)) return []
  return steps.flatMap(step => {
    if (!step || typeof step !== 'object' || typeof step.phase !== 'string'
      || typeof step.durationMs !== 'number' || !Number.isFinite(step.durationMs) || step.durationMs < 0) return []
    return [{ label: step.phase === 'loading' && steps.some(item => item?.phase === 'waiting')
      ? t('自身初始化') : logPhase(step.phase, t), duration: formatLogDuration(step.durationMs, t) }]
  })
}

export function logPlugins(entry: LogEntry, t: Translate): { id: string; name: string; status: string; phase: string }[] {
  const plugins = entry.data?.plugins
  if (!Array.isArray(plugins)) return []
  return plugins.flatMap(plugin => {
    if (!plugin || typeof plugin !== 'object' || typeof plugin.pluginId !== 'string' || typeof plugin.phase !== 'string') return []
    return [{ id: plugin.pluginId, name: typeof plugin.pluginName === 'string' && plugin.pluginName ? plugin.pluginName : t('未记录插件名称'),
      status: logPhase(plugin.phase, t), phase: plugin.phase }]
  }).sort((left, right) => Number(left.phase === 'ready') - Number(right.phase === 'ready'))
}

export function formatLogTime(ts: number | undefined, clockOnly = false): string {
  if (!ts) return '—'
  const date = new Date(ts)
  const pad = (n: number) => String(n).padStart(2, '0')
  const clock = `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`
  if (clockOnly) return clock
  const day = `${pad(date.getMonth() + 1)}-${pad(date.getDate())}`
  return date.getFullYear() === new Date().getFullYear() ? `${day} ${clock}` : `${date.getFullYear()}-${day} ${clock}`
}

export function groupTime(group: LogGroup): string {
  if (group.firstTs === group.lastTs) return formatLogTime(group.lastTs)
  const sameDay = new Date(group.firstTs).toDateString() === new Date(group.lastTs).toDateString()
  return `${formatLogTime(group.firstTs)}–${formatLogTime(group.lastTs, sameDay)}`
}

export function logRawText(entries: LogEntry[]): string {
  return entries.map(entry => JSON.stringify(entry)).join('\n')
}
