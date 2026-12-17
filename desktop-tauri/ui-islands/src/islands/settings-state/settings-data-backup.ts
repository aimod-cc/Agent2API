import { accountImportNotice } from '../../../../ui-shared/account-import-result'
import {
  REQUEST_LOG_ENABLED_KEY,
  RETENTION_FIELDS,
  errorMessage,
  formatBytes,
  normalizeNumbers,
  parseInteger,
  shared,
  toast,
} from '../settings-model'
import { retentionSavedMessage, retentionShrinkHead, type RetentionField } from '../settings-retention-model'
import { t } from '../../i18n'
import type { DbRestoreProgress } from './settings-types'
import { consumeBootstrapSection, markBootstrapSectionConsumed } from './settings-bootstrap'
import { beginBusy, endBusy, getBusyScope, getSnapshot, publish, reloadAllSettings, repaint } from './settings-store'

/* ─── 账号导入 / 导出 ──────────────────────── */

/**
 * 导出。忙碌守卫与旧实现的 guard() 同形：点下去的那个按钮禁用并换文案（视图按
 * busy === 'export' 派生），另一个按钮保持可点但会被守卫挡下（旧实现也是这样）。
 */
export async function exportAccounts(): Promise<void> {
  if (getBusyScope()) return
  publish({ ioFailure: null })
  beginBusy('export')
  try {
    const result = await shared().workbuddyDesktop?.exportAccounts()
    if (result?.canceled) { toast(t('已取消导出')); return }
    const count = Number(result?.count) || 0
    const providers = Number(result?.customProviders) || 0
    if (!count && !providers) { toast(t('没有可导出的账号'), 'err'); return }
    // v2 导出文件附带自定义提供商定义：账号为 0 但有定义时同样值得导
    const providerNote = providers ? t('、{n} 个自定义提供商', { n: providers }) : ''
    const fileNote = result?.file ? t(' 到 {file}', { file: result.file }) : ''
    toast(t('✅ 已导出 {count} 个账号{note}{file}', { count, note: providerNote, file: fileNote }))
  } catch (error) {
    toast(t('操作失败：{message}', { message: errorMessage(error) }), 'err')
  } finally {
    endBusy()
  }
}

/** 导入：合并策略在后端，这里只负责把结果摊成人话（失败明细收进快照，由视图渲染） */
export async function importAccounts(): Promise<void> {
  if (getBusyScope()) return
  publish({ ioFailure: null })
  beginBusy('import')
  try {
    const result = await shared().workbuddyDesktop?.importAccounts()
    if (result?.canceled) { toast(t('已取消导入')); return }

    const added = Number(result?.added) || 0
    const updated = Number(result?.updated) || 0
    const skipped = Number(result?.skipped) || 0
    const failed = Number(result?.failed) || 0
    const errors = Array.isArray(result?.errors) ? result.errors : []
    const custom = result?.customProviders ?? {}
    const customAdded = Number(custom.added) || 0
    const customUpdated = Number(custom.updated) || 0

    const extras: string[] = []
    if (skipped) extras.push(t('跳过 {n} 个', { n: skipped }))
    if (failed) extras.push(t('失败 {n} 个', { n: failed }))
    const suffix = extras.length ? t('，{items}', { items: extras.join(t('、')) }) : ''
    const providerNote = (customAdded || customUpdated)
      ? t('，自定义提供商新增 {added} 个、更新 {updated} 个', { added: customAdded, updated: customUpdated })
      : ''
    const summary = t('新增 {added} 个、更新 {updated} 个{suffix}{note}', {
      added, updated, suffix, note: providerNote,
    })

    const notice = accountImportNotice(result)
    const message = failed || notice?.warning
      ? t('导入完成：{summary}', { summary })
      : t('✅ 导入完成：{summary}', { summary })
    toast(notice ? `${message}\n${t(notice.text)}` : message, failed ? 'err' : notice?.warning ? 'warn' : 'ok')
    if (failed) {
      // 失败明细只列前 3 条，与账号页批量操作的展示密度保持一致；
      // 跳过项带 skipped 标记，不混入失败明细；定义警告注明归属
      const failureItems = errors.filter(item => !item?.skipped)
      const detail = failureItems.slice(0, 3)
        .map(item => {
          const label = item?.customProvider
            ? t('自定义提供商 {id}', { id: item?.id || t('(无 id)') })
            : (item?.id ?? t('未知账号'))
          const message = item?.message ?? t('未知原因')
          return t('{label}（{message}）', { label, message })
        })
        .join(t('；'))
      publish({ ioFailure: { failed, detail, more: failureItems.length > 3 } })
    }

    // 账号被改动（新增/更新）后让主界面立刻反映：账号列表、导航计数等；
    // 自定义提供商定义有变化时同样要刷（分组名、模型清单都会变）
    if (added || updated || customAdded || customUpdated) await shared().wbApp?.refresh?.()
  } catch (error) {
    toast(t('操作失败：{message}', { message: errorMessage(error) }), 'err')
  } finally {
    endBusy()
  }
}

/* ─── 整库备份 / 恢复（替换语义，见 db::backup 的模块头） ──────────────── */

/** 拨动「包含日志与调试报文」复选框（默认勾上；取消后只备业务数据） */
export function toggleDbIncludeLogs(on: boolean): void {
  publish({ dbIncludeLogs: on })
}

/**
 * 整库备份：桌面端由后端直写到壳选的路径（文件不过壳中转），网页端由浏览器
 * 下载附件（见 web_shim.rs），两侧返回值同形。导出没有「空库不导」分支。
 */
export function confirmDbExport(): void {
  if (getBusyScope() || getSnapshot().dbRestore?.active) return
  publish({ dbExportConfirm: true })
}

export function cancelDbExport(): void {
  publish({ dbExportConfirm: false })
}

export async function exportDatabase(password: string): Promise<void> {
  if (getBusyScope() || getSnapshot().dbRestore?.active) return
  publish({ dbExportConfirm: false })
  beginBusy('dbExport')
  try {
    const api = shared().workbuddyDesktop
    if (!api?.exportDatabase) {
      toast(t('当前环境不支持整库备份'), 'err')
      return
    }
    const result = await api.exportDatabase(getSnapshot().dbIncludeLogs, password)
    if (result?.canceled) { toast(t('已取消导出')); return }
    const size = Number(result?.bytes) || 0
    const tables = Array.isArray(result?.tables) ? result.tables.length : 0
    toast(t('✅ 已加密备份 {n} 张表（{size}），包含恢复密钥：{file}', {
      n: tables,
      size: formatBytes(size),
      file: result?.file || '',
    }))
  } catch (error) {
    toast(t('操作失败：{message}', { message: errorMessage(error) }), 'err')
  } finally {
    endBusy()
  }
}

/** 点「恢复」：先弹确认框（整库恢复是替换语义，二次确认后才开始） */
export function confirmDbRestore(): void {
  if (getBusyScope() || getSnapshot().dbRestore?.active) return
  publish({ dbBackupConfirm: { includeLogs: getSnapshot().dbIncludeLogs } })
}

/** 确认框出口（与 resolveRetentionConfirm 同形）：确认后才执行恢复 */
export function resolveDbBackupConfirm(accepted: boolean, password = ''): void {
  publish({ dbBackupConfirm: null })
  if (accepted) void proceedDbRestore(password)
}

/**
 * 整库恢复本体。
 *
 * ── 为什么整段包在一个「不可关闭的进度弹窗」里 ──────────────
 * 恢复是**替换语义**：主库被整体覆盖。它一旦开始就不能停 —— 中途退出会留下
 * 一个既不是旧库也不是新库的现场（暂存库执行到一半、主库覆盖到一半）。所以：
 *   · 弹窗**没有关闭按钮**，Esc / 点遮罩 / 点空白都不关（`onOpenChange` 忽略）；
 *   · 进度由后端给（`GET /api/backup/progress`，见 `db::backup` 的说明），
 *     前端每 500ms 拉一次 —— 这样即使用户中途刷新页面，重进设置页也能接上
 *     同一次恢复（弹窗按快照重建，而不是靠事件流）。
 *
 * ── 结果也显示在这个弹窗里 ──────────────────────────────────
 * 成功给「恢复了 N 张表」+ 安全备份文件名；失败给原因。密钥指纹不匹配的警告
 * 同时写进 `dbWarning`（面板里常驻），因为用户关掉弹窗之后仍需要看到它。
 */
async function proceedDbRestore(password: string): Promise<void> {
  if (getBusyScope()) return
  const api = shared().workbuddyDesktop
  if (!api?.importDatabase) {
    toast(t('当前环境不支持整库恢复'), 'err')
    return
  }
  beginBusy('dbImport')
  // 结果区只反映最近一次操作：上一次恢复留下的密钥警告先清掉（与 ioFailure 同一约定）
  //
  // ── 为什么这里不先把弹窗挂上 ──────────────────────────────
  // `importDatabase()` 是「弹系统文件框 → 选完 → 后端开始恢复」的一体调用，
  // 中间那段可能停很久（用户在文件框里翻目录）。如果这时就把弹窗挂出来，
  // 用户会看到一个「正在读取备份文件…」的进度条 —— 而他连文件都还没选。
  // 所以弹窗由**后端进度**驱动：轮询第一次看到 `active: true` 才显示。
  publish({ dbWarning: null })
  // 本次尝试的起点：后端 `startedAt` 一定晚于它。用来把「上一次恢复留下的
  // 已完成快照」和「这一次的结果」区分开（文件对话框可能要开很久，这期间
  // 后端读到的仍是上一次的 Done）。
  const attemptStartedAt = Date.now()
  const stop = watchRestoreProgress(attemptStartedAt)
  try {
    const result = await api.importDatabase(password)
    // 取消（桌面壳的文件框 / 网页端的文件选择器都回 {canceled:true}）：
    // 不是失败也不是「恢复了 0 张表」，静默收场即可
    if (result?.canceled) {
      stop()
      publish({ dbRestore: null })
      toast(t('已取消恢复'))
      return
    }
    const tables = Array.isArray(result?.tables) ? result.tables.length : 0
    // 密钥指纹不匹配的警告（账号将无法解密）：后端把文案给全了，这里只负责让它
    // 在面板里**常驻**显示 —— 光靠弹窗里那一段，用户关掉之后只会对着空账号列表
    // 发懵，不知道「为什么账号都没了」
    const warning = typeof result?.warning === 'string' ? result.warning.trim() : ''
    if (warning) publish({ dbWarning: warning })
    stop()
    // 弹窗留在「完成」态，等用户点「知道了」—— 结果要让人看完再走
    publish({
      dbRestore: {
        active: false,
        done: true,
        failed: false,
        phase: t('恢复完成'),
        percent: 100,
        error: '',
        tables,
        safetyBackup: typeof result?.safetyBackup === 'string' ? result.safetyBackup : '',
        warning,
        reencryptedSecrets: Number(result?.reencryptedSecrets) || 0,
        localKeysPreserved: result?.localKeysPreserved === true,
        startedAt: getSnapshot().dbRestore?.startedAt ?? Date.now(),
        finishedAt: Date.now(),
      },
    })
    // 重拉整页（含启动/托盘设置、保留期、提示词、存储概况等全部面板）。
    //
    // ── 这里的失败**不能**当成恢复失败 ────────────────────────
    // 恢复的最后一件事是清空面板短效令牌（`access::clear_access_tokens`），
    // 所以紧接着的 `reloadAllSettings()` 很可能拿到 401 —— 那是「要重新登录」，不是「恢复
    // 没成功」。早先这段在 try 里，令牌一清就把一次成功的恢复报成红色失败。
    // 现在两件事分开：恢复结果以上面的 publish 为准，刷新的失败只静默。
    try {
      await reloadAllSettings()
      await shared().wbApp?.refresh?.()
    } catch {
      /* 刷新失败不影响恢复结果；用户下一次操作会自然重拉 */
    }
  } catch (error) {
    const message = errorMessage(error)
    if (getSnapshot().dbRestore?.done) {
      stop()
      return
    }
    // ── 先别急着报失败 ────────────────────────────────────────
    // 恢复是一次长调用：壳侧的 HTTP 预算、浏览器的 fetch 都可能先于后端收尾
    // 而断开（实测 61 秒撞上 60 秒预算）。那时后端照旧在跑，主库正被替换 ——
    // 报一条「恢复失败」既不是事实，也会诱使用户再点一次恢复，把同一个替换
    // 叠第二次。所以断开后去问一次后端进度：**还在跑就不收口**，把后续交给
    // 仍在跑的那个轮询（它会等到后端自己写下 Done / Failed）。
    if (await restoreStillRunning(api)) {
      publish({
        dbRestore: {
          ...EMPTY_RESTORE,
          ...getSnapshot().dbRestore,
          active: true,
          done: false,
          failed: false,
          phase: t('恢复仍在进行中…'),
          startedAt: getSnapshot().dbRestore?.startedAt || Date.now(),
        },
      })
      toast(t('请求已断开，但恢复仍在后台进行 —— 请等待进度弹窗给出结果'))
      return
    }
    stop()
    publish({
      dbRestore: {
        active: false,
        done: false,
        failed: true,
        phase: t('恢复失败'),
        percent: 100,
        error: message,
        tables: 0,
        safetyBackup: '',
        warning: '',
        reencryptedSecrets: 0,
        localKeysPreserved: false,
        startedAt: getSnapshot().dbRestore?.startedAt ?? Date.now(),
        finishedAt: Date.now(),
      },
    })
  } finally {
    endBusy()
  }
}

/** 后端此刻是否仍在恢复（查不到进度就按「没有」处理，让失败照常上报） */
async function restoreStillRunning(api: ReturnType<typeof shared>['workbuddyDesktop']): Promise<boolean> {
  try {
    const data = await api?.getBackupProgress?.()
    return data?.active === true
  } catch {
    return false
  }
}

/** 进度快照的初值（`dbRestore` 为 null 表示「没有恢复在跑」） */
const EMPTY_RESTORE: DbRestoreProgress = {
  active: false,
  done: false,
  failed: false,
  phase: '',
  percent: 0,
  error: '',
  tables: 0,
  safetyBackup: '',
  warning: '',
  reencryptedSecrets: 0,
  localKeysPreserved: false,
  startedAt: 0,
  finishedAt: 0,
}

/** 进度轮询间隔：500ms。恢复各阶段的耗时以秒计，再快只是白打接口 */
const RESTORE_POLL_MS = 500

/**
 * 轮询的总时长上限：40 分钟。
 *
 * 比壳侧的请求预算（`commands.rs` 的 `BACKUP_TRANSFER_TIMEOUT_MS`，30 分钟）
 * 多留 10 分钟 —— 壳先断开时后端往往还在跑，轮询要继续等到它写结局。
 */
const RESTORE_POLL_MAX_MS = 40 * 60 * 1000

/**
 * 开始轮询恢复进度，返回「停止」函数。
 *
 * ── 为什么要容忍拉取失败 ────────────────────────────────────
 * 恢复的最后一件事是 `config::reload()` 与令牌清空，紧接着界面会重拉整页 ——
 * 这中间有一小段请求可能拿到 401 / 连接被拒。那不是恢复失败，只是「界面还没
 * 跟上」，所以轮询里**静默忽略**错误，以 `importDatabase` 的返回值为准。
 */
function watchRestoreProgress(attemptStartedAt: number): () => void {
  let stopped = false
  let querying = false
  // 上限：壳侧预算已放宽到 30 分钟，这里再多给一段余量。到点还等不到收口
  // 就不再轮询（重建时页面本来也会重来）—— 免得一个没有终点的 interval
  // 一直挂在后台打接口。
  const deadline = Date.now() + RESTORE_POLL_MAX_MS
  let timer = 0
  const tick = async () => {
    if (stopped) return
    if (Date.now() > deadline) {
      stopped = true
      window.clearInterval(timer)
      return
    }
    if (querying) return
    querying = true
    try {
      const data = await shared().workbuddyDesktop?.getBackupProgress?.()
      if (stopped || !data) return
      const startedAt = Number(data.startedAt) || 0
      // 上一次恢复留下的快照（`startedAt` 早于本次尝试）：不是这次的结果，
      // 一律无视 —— 否则用户还在文件框里挑文件，弹窗就已经显示「恢复完成」了。
      if (startedAt && startedAt < attemptStartedAt) return
      if (!startedAt) return
      const current = getSnapshot().dbRestore
      // ── 后端已收口：由轮询直接写结果 ──────────────────────────
      // 正常情况下 `importDatabase()` 的返回值也会写同一份结果，两条路径谁先到
      // 都一样（字段一致）。但**请求断线**时只有这里能收口 —— 壳侧超时之后
      // 后端仍在跑，靠这一次轮询才能等到真正的结局，否则弹窗会永远停在
      // 「恢复仍在进行中…」。
      if (data.active !== true) {
        const body = (data.result ?? {}) as { tables?: unknown; warning?: unknown; safetyBackup?: unknown; reencryptedSecrets?: unknown; localKeysPreserved?: unknown }
        const tables = Array.isArray(body.tables) ? body.tables.length : 0
        const warning = typeof body.warning === 'string' ? body.warning.trim() : ''
        const failed = data.failed === true
        if (!failed && data.done !== true) return
        if (failed && !(typeof data.error === 'string' && data.error.trim())) {
          // 既没收口理由、也不在跑：多半是刚开始就被打断，等下一次轮询
          return
        }
        publish({
          dbRestore: {
            ...EMPTY_RESTORE,
            ...current,
            active: false,
            done: !failed,
            failed,
            phase: failed ? t('恢复失败') : t('恢复完成'),
            percent: 100,
            error: failed ? String(data.error ?? '') : '',
            tables,
            safetyBackup: typeof body.safetyBackup === 'string' ? body.safetyBackup : '',
            warning,
            reencryptedSecrets: Number(body.reencryptedSecrets) || 0,
            localKeysPreserved: body.localKeysPreserved === true,
            startedAt: startedAt || current?.startedAt || attemptStartedAt,
            finishedAt: Number(data.finishedAt) || Date.now(),
          },
        })
        if (warning) publish({ dbWarning: warning })
        // 已收口：停表。随后成功的那次还要重拉整页 —— 数据库被整体换掉了，
        // 配置、账号、保留期等每一块旧快照都失效。
        //
        // 只在「外层已经不再等这条请求」时刷（`getBusyScope()` 已清）：正常成功路径
        // 上外层紧接着自己会 `reloadAllSettings()`，这里再刷一遍是同一件事做两次。断线的
        // 场景则相反 —— 外层早已收场，只有这里能补上这次刷新。
        stopped = true
        window.clearInterval(timer)
        if (!failed && !getBusyScope()) {
          try {
            await reloadAllSettings()
            await shared().wbApp?.refresh?.()
          } catch {
            /* 刷新失败不影响恢复结果（理由见 `proceedDbRestore` 的成功分支） */
          }
        }
        return
      }
      // 第一次看到后端在跑 = 用户选完文件、恢复真的开始了 → 这时才挂弹窗
      publish({
        dbRestore: {
          ...EMPTY_RESTORE,
          ...current,
          active: true,
          done: false,
          failed: false,
          phase: typeof data.phase === 'string' && data.phase ? data.phase : (current?.phase ?? t('正在恢复…')),
          // 进度只增不减：后端给的百分比是阶段起点，这里再兜一层，避免抖动
          percent: Math.max(current?.percent ?? 0, Number(data.percent) || 0),
          startedAt: startedAt || current?.startedAt || Date.now(),
        },
      })
    } catch {
      /* 静默：见函数头的说明 */
    } finally {
      querying = false
    }
  }
  void tick()
  timer = window.setInterval(() => void tick(), RESTORE_POLL_MS)
  return () => {
    stopped = true
    window.clearInterval(timer)
  }
}

export async function reconnectDbRestore(): Promise<void> {
  if (getBusyScope() || getSnapshot().dbRestore) return
  try {
    const progress = await consumeBootstrapSection('backupProgress', () => shared().workbuddyDesktop?.getBackupProgress?.())
    if (progress?.active) watchRestoreProgress(Number(progress.startedAt) || Date.now())
  } catch {
    /* 恢复进度不可用不影响其他设置加载。 */
  }
}

/** 关掉恢复结果弹窗（只在 `done` / `failed` 之后可调） */
export function dismissDbRestore(): void {
  if (getSnapshot().dbRestore?.active) return
  publish({ dbRestore: null })
}

/* ─── 数据保留 ──────────────────────────── */

function requestLogEnabledFlag(data: unknown, fallback: boolean): boolean {
  if (!data || typeof data !== 'object') return fallback
  const value = (data as Record<string, unknown>)[REQUEST_LOG_ENABLED_KEY]
  return typeof value === 'boolean' ? value : fallback
}

export function renderRetention(data?: unknown): void {
  if (data === undefined) return
  const values = normalizeNumbers(RETENTION_FIELDS, data, getSnapshot().retention.values)
  const requestLogEnabled = requestLogEnabledFlag(data, getSnapshot().retention.requestLogEnabled)
  publish({
    retention: {
      status: values === null ? 'unavailable' : 'ready',
      values,
      requestLogEnabled,
    },
  })
}

export async function loadRetention(): Promise<void> {
  try {
    renderRetention(await consumeBootstrapSection('retention', () => shared().workbuddyDesktop?.getRetention()))
  } catch (error) {
    console.warn('读取数据保留设置失败:', errorMessage(error))
    renderRetention(null)
  }
}

/** 确认弹窗的 Promise resolver；非空即表示弹窗开着 */
let retentionConfirmResolver: ((accepted: boolean) => void) | null = null

/** 关窗并把结果交给等待者（重复调用无副作用：resolver 取走即置空） */
export function resolveRetentionConfirm(accepted: boolean): void {
  const resolve = retentionConfirmResolver
  retentionConfirmResolver = null
  publish({ retentionConfirm: null })
  resolve?.(accepted)
}

/** 弹确认框，返回 Promise<boolean>：确认继续为 true，取消 / 关窗 / Esc 为 false */
function askRetentionShrink(head: string): Promise<boolean> {
  return new Promise(resolve => {
    // 理论上同时只有一个问题（saveRetentionField 已挡掉重入），这里仍兜一层：
    // 万一有第二个问题挤进来，先把旧的按「取消」收尾，而不是让它的 Promise 永远挂着
    if (retentionConfirmResolver) resolveRetentionConfirm(false)
    retentionConfirmResolver = resolve
    publish({ retentionConfirm: { head } })
  })
}

/**
 * 单个输入框的提交流程：校验 → （改小时）确认 → 提交。任一步失败都不写快照，
 * 视图层把草稿收掉，显示回到生效值（旧实现是显式 revert）。
 */
export async function saveRetentionField(field: RetentionField, raw: string): Promise<void> {
  if (getBusyScope()) return
  // 确认框开着时不再受理新的编辑：一次只问一个问题，否则第二个问题会把第一个顶掉
  // （resolver 只能存一个），那个输入框就会在没人点过「取消」的情况下被回滚。
  // 遮罩已经挡住了页面，走到这里只剩键盘 Tab 之类的少数路径，挡一下成本极低。
  if (getSnapshot().retentionConfirm) return

  const parsed = parseInteger(raw, field.min, field.max, field.kind === 'count' ? t('条数') : t('天数'))
  if (!parsed.ok) { toast(parsed.message, 'err'); return }

  const known = getSnapshot().retention.values?.[field.key]
  const previous = typeof known === 'number' && Number.isInteger(known) ? known : null
  // 值与后端一致就不发请求：数字框里换个写法（如 007）也会触发 change
  if (previous !== null && parsed.value === previous) return

  // 读不到旧值时无从判断是否改小 —— 只有改小才会删数据，所以这里宁可多问一次：
  // 白弹一次确认的代价，远小于静默删掉用户的历史数据
  const shrinking = previous === null || parsed.value < previous
  if (shrinking && !await askRetentionShrink(retentionShrinkHead(field, previous, parsed.value))) return

  await commitRetention(field, parsed.value, shrinking)
}

/** 只提交变化的字段，避免覆盖其他保留设置。 */
async function commitRetention(field: RetentionField, value: number, shrinking: boolean): Promise<void> {
  if (getBusyScope()) return
  beginBusy('retention')
  // 乐观写入待保存的值，再禁用输入框（视图按 busy === 'retention' 禁用）。理由：Chromium 里
  // 「让正在聚焦的输入框 disabled」会触发一次 blur，而 blur 可能补发 change —— 那个重入的
  // 提交会走忙碌分支早退；不先记新值，用户就会看到「刚改的数字闪回旧值、过一下又变回来」。
  // 真失败了下面的 catch 会重读后端覆盖，所以这个乐观值不会被留在界面上。
  const optimistic = getSnapshot().retention.values
  if (optimistic) {
    publish({
      retention: {
        ...getSnapshot().retention,
        status: 'ready',
        values: { ...optimistic, [field.key]: value },
      },
    })
  }
  try {
    const saved = await shared().workbuddyDesktop?.saveRetention({ [field.key]: value })
    renderRetention(saved)
    const values = getSnapshot().retention.values
    if (RETENTION_FIELDS.every(item => Number.isInteger(values?.[item.key]))) {
      toast(retentionSavedMessage(field, values?.[field.key] ?? value, shrinking))
      return
    }
    // 响应不完整时重新读取，避免把未确认的值当成已生效设置。
    await loadRetention()
    toast(retentionSavedMessage(field, getSnapshot().retention.values?.[field.key] ?? value, shrinking))
  } catch (error) {
    // 400 的 message（点名哪个字段、超出多少）比自造一句更指向具体问题
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadRetention() // 回滚到后端的真实值
  } finally {
    endBusy()
  }
}

/** 切换「记录请求日志明细」开关（不触发历史清理，失败回滚到后端真实值） */
export async function saveRequestLogEnabled(next: boolean): Promise<void> {
  if (getBusyScope()) { repaint(); return }
  beginBusy('retention')
  publish({ retention: { ...getSnapshot().retention, requestLogEnabled: next } })
  try {
    const saved = await shared().workbuddyDesktop?.saveRetention({ [REQUEST_LOG_ENABLED_KEY]: next })
    renderRetention(saved)
    toast(next ? t('✅ 已开启请求日志明细记录') : t('已关闭请求日志明细记录（已有历史不会被删除）'))
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadRetention()
  } finally {
    endBusy()
  }
}


/* ─── 数据存储概况（只读） ─────────────────── */

/** 数值归一：非有限数一律 null（视图据此显示「—」） */
function finiteOrNull(value: unknown): number | null {
  if (value === null || value === undefined || value === '') return null
  const num = Number(value)
  return Number.isFinite(num) ? num : null
}

/**
 * 渲染概况。形状是后端的**单库语义**：
 * `{ configDir, database: { file, bytes, available, accounts, logs, requests, dailyDays, downstreamRaw, upstreamRaw } }`。
 * 后端起不来（网络 / 桥失败）与库打不开是两件事，但对这一页的结论相同：读不到存储概况就
 * 展示「不可用」而不是一排看着正常的 0。
 */
export function renderStorage(data?: unknown): void {
  if (data === undefined) return
  const info = data && typeof data === 'object'
    ? (data as Record<string, unknown>).database
    : null
  if (!info || typeof info !== 'object') {
    publish({ storage: { ...getSnapshot().storage, status: 'unavailable' } })
    return
  }
  const record = info as Record<string, unknown>
  publish({
    storage: {
      status: 'ready',
      available: record.available !== false,
      file: String(record.file || ''),
      bytes: Number(record.bytes) || 0,
      accounts: finiteOrNull(record.accounts),
      logs: finiteOrNull(record.logs),
      requests: finiteOrNull(record.requests),
      dailyDays: finiteOrNull(record.dailyDays),
      downstreamRaw: finiteOrNull(record.downstreamRaw),
      upstreamRaw: finiteOrNull(record.upstreamRaw ?? record.debug),
    },
  })
}

export async function loadStorage(): Promise<void> {
  try {
    renderStorage(await consumeBootstrapSection('storage', () => shared().workbuddyDesktop?.getStorage()))
  } catch (error) {
    console.warn('读取数据存储概况失败:', errorMessage(error))
    renderStorage(null)
  }
}


export async function refreshRetention(): Promise<void> {
  markBootstrapSectionConsumed('retention')
  await loadRetention()
  toast(t('数据保留设置已刷新'))
}

export async function refreshStorage(): Promise<void> {
  markBootstrapSectionConsumed('storage')
  await loadStorage()
  toast(t('存储概况已刷新'))
}
