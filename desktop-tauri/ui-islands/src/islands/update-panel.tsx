import * as React from 'react'
import { mountOnPage } from '../island-lazy'
import { createRoot } from 'react-dom/client'
import { Badge, Button, Progress, Card, CardHeader, CardContent, SegmentedControl, type SegmentedControlOption } from '@ui'
import {
  downloadAsset, errorMessage, handleExternalClick, isSelfUpdate, isServiceUpdate, isManualUpdate, manualUpdateReason, markdownHtml,
  missingAssetReasonFor, shared, toast, openExternal, serviceUpdateTask,
  type DownloadTask, type UpdateInfo,
} from './update-shared'
import { showUpdateModal } from './update-modal'
import {
  confirmInstallIfActive,
  formatInstallProgress,
  openDownloadFolder,
  readInstallPreflight,
  subscribeInstallProgress,
} from './update-install-flow'
import { startServiceUpdate, watchServiceUpdate, serviceTaskActive, isObsoleteFailedServiceTask, type ServiceProgress } from './update-systemd'
import { UpdateSettingsDialog } from './update-settings'
import { QqGroupDialog } from './update-qq-group'
import { SupportDialog } from './update-support-dialog'
import { FeedbackCard } from './settings-feedback-card'
import { DesktopClientUpdateCard, useClientUpdateSnapshot } from './desktop-client-update-card'
import { resolveAboutTab, setAboutTab, useAboutTab, type AboutTab } from './about-tab-state'
import { displayName, target } from './desktop-connection'
import { t } from '../i18n'
import { updatePageUrl } from '../../../ui-shared/updates'
import { HtmlContent } from '@ui'
import { Empty } from '@ui'



/* ─── 常量 ─────────────────────────────────── */

/** 进度轮询间隔：下载 25MB 左右，1 秒足够顺滑又不会太密（照旧实现） */
const POLL_MS = 1000

/**
 * 容器内更新（Linux headless / Docker）的下载速度与安装包不同量级：
 * 服务端包约 10MB 出头，仍然 1 秒一轮。
 */
const RESTART_SECONDS = 8

/** 探活重试次数与间隔：覆盖服务端 55 秒优雅停机上限与容器冷启动耗时 */
const HEALTH_RETRIES = 60
const HEALTH_INTERVAL_MS = 1000

/** 徽章语义色记号（app.js 的 renderTopbarStatus 优先读 data-tone，见其 mirror 注释） */
type BadgeTone = '' | 'ok' | 'warn' | 'bad'

/** 记号 → 组件库 Badge 的 variant（与旧 .badge.ok / .warn / .bad 一一对应） */
const BADGE_VARIANT: Record<BadgeTone, 'outline' | 'success' | 'warning' | 'destructive'> = {
  '': 'outline',
  ok: 'success',
  warn: 'warning',
  bad: 'destructive',
}

/** 下载 / 安装的界面阶段：决定那颗按钮的文案与显隐。
 *  `restarting` 只有容器内更新会走到（安装完成 → 服务重启 → 页面自动刷新）。 */
type DownloadPhase = 'idle' | 'downloading' | 'failed' | 'ready' | 'restarting'

/** 面板快照：React 侧只读它，命令式流程只写它 */
type Snapshot = {
  /** 最近一次**成功**检查的结果（null = 还没成功查过；更新日志也由它渲染）。
   *
   *  检查失败时**不清空**它 —— 版本号与更新日志来自上一次成功检查，仍然有效，
   *  只是不新鲜；「这次为什么没查成」由下面的 checkError 单独表达。 */
  info: UpdateInfo | null
  /** 当前运行版本：**独立于 info**。
   *
   *  检查失败时 info 会保留上一次成功的结果，但「当前版本」还要更靠得住一层：
   *  它来自本机（桌面壳的运行时版本，或后端自己的编译期版本），一次检查都没
   *  成功过时也有值 —— 限流 / 断网时面板不该连自己跑的是哪一版都说不出来。 */
  currentVersion: string
  /** 上次检查的时刻（0 = 没有）。一律取后端那份状态里的 `checkedAt`：手动与定时是
   *  同一段代码、同一个字段（后端只记「最近一次**成功**检查」，不区分谁触发），
   *  前端不拿本地时钟冒充 —— 那会把几分钟前的结果标成「刚刚查的」 */
  checkedAt: number
  /** 本次手动检查的失败原因（空串 = 没有失败）。
   *
   *  与 `info` 分开：检查失败时 `info` 保留上一次成功的结果（版本号与更新日志
   *  仍然有效，只是不新鲜），这一位负责把「这次为什么没查成」标红说清楚。
   *  下一次成功检查（手动或定时）即清空。 */
  checkError: string
  /** 项目源码仓库（owner/repo），来自接口：作者行与「收藏项目」由它拼出来。
   *  注意**不是** `info.repository` —— 那个是安装包所在的构建账号仓库，
   *  借来跑 Actions 的账号主页上什么都没有，指过去等于指错地方 */
  sourceRepository: string
  badgeText: string
  badgeTone: BadgeTone
  /** 状态行文案（旧 #update-state） */
  stateText: string
  /** 状态行是否按错误着色（旧实现是 style.color = var(--danger)） */
  stateError: boolean
  /** 下载进度 0-100；旧实现只在 0 < percent < 100 时露出进度条 */
  percent: number
  phase: DownloadPhase
  /** 已就绪的安装包路径（空串 = 没有）；非空时按钮变「安装并重启 / 打开安装包」 */
  readyPath: string
  /** 检查更新在途（按钮文案切「检查中…」并禁用） */
  checking: boolean
  /** 下载 / 安装请求在途：按钮临时禁用（与旧实现置 DOM disabled 等价） */
  actionBusy: boolean
  /** 重启倒计时读数（仅 phase === 'restarting' 时有意义） */
  restartSeconds: number
  /** 最近一次桌面安装程序启动失败（用于展示「强制退出并安装 / 打开安装包目录」兜底按钮） */
  installFailed: boolean
}

const INITIAL_SNAPSHOT: Snapshot = {
  info: null,
  currentVersion: '',
  checkedAt: 0,
  checkError: '',
  sourceRepository: '',
  // 初值与 index.html 静态骨架逐字一致：首屏在 load() 跑起来之前就长这样
  badgeText: t('未检查'),
  badgeTone: '',
  stateText: t('点击「检查更新」查询最新发布版本。'),
  stateError: false,
  percent: 0,
  phase: 'idle',
  readyPath: '',
  checking: false,
  actionBusy: false,
  restartSeconds: 0,
  installFailed: false,
}

/* ─── 工具 ─────────────────────────────────── */
/* toast / errorMessage / markdownHtml / 外链（openExternal、handleExternalClick）
 * 都在 update-shared.ts —— 两个弹窗也用，只此一份。 */

/** 两位补零。与 logs-panel 的时间格式同一套写法（手工 pad + 本地时区），不用
 *  toLocaleString：它的输出随系统区域设置变，面板里的其它时间都是定宽格式 */
function pad2(value: number): string {
  return String(value).padStart(2, '0')
}

/** 发布 / 拉取时间 → `YYYY-MM-DD HH:mm`（publishedAt 是 UTC 的 ISO 串，转本地时区） */
function formatDateTime(value: unknown): string {
  const date = new Date(String(value ?? ''))
  if (!value || Number.isNaN(date.getTime())) return ''
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}`
    + ` ${pad2(date.getHours())}:${pad2(date.getMinutes())}`
}

/**
 * 「上次检查」的时刻：当天 `HH:mm:ss`，非当天补上日期 —— 自动检查被关掉 / 后端很久没查过
 * 时，只显示小时分钟会把昨天或前天的检查读成今天刚查的，而这一处显示的正是「上次检查是
 * 什么时候」。
 */
function formatClock(value: number): string {
  const date = new Date(value)
  if (!value || Number.isNaN(date.getTime())) return ''
  const today = new Date()
  const sameDay = date.getFullYear() === today.getFullYear()
    && date.getMonth() === today.getMonth()
    && date.getDate() === today.getDate()
  const clock = `${pad2(date.getHours())}:${pad2(date.getMinutes())}:${pad2(date.getSeconds())}`
  return sameDay ? clock : `${pad2(date.getMonth() + 1)}-${pad2(date.getDate())} ${clock}`
}

/**
 * 桌面安装包的**包型**：`dmg`（macOS，挂载磁盘映像）/ `deb`（Linux，交给系统
 * 图形安装器）/ `appimage`（Linux，免安装单文件）/ `nsis`（Windows，提权覆盖安装）。
 *
 * ── 包型由后端给（checkUpdate 的 installerKind），不再是二元判断 ──────
 * 早先是 `isMacInstaller()` 这样一个「是不是 dmg」的布尔值 —— 双平台时代够用
 * （非 macOS 即按 Windows 的 UAC 文案处理），但 Linux 桌面端进来后第三态就无处
 * 安放：deb 既不提权也不挂载，套用任何一支都是错的话。
 *
 * ── 兜底为什么读 UA ─────────────────────────────────────────
 * load() 里「发现上次遗留的下载任务」那条路可能早于任何一次 checkUpdate（那时
 * info 还是 null），没有兜底会让 macOS 用户看到「会弹出 UAC 确认框」这种在那台
 * 机器上根本不存在的东西。有后端值时一律以后端为准。
 */
type InstallerKind = 'dmg' | 'deb' | 'appimage' | 'nsis'

function installerKindOf(info: UpdateInfo | null): InstallerKind {
  const raw = info?.installerKind
  if (raw === 'dmg' || raw === 'deb' || raw === 'appimage' || raw === 'nsis') return raw
  // 后端没给（老版本 / info 仍为 null）：按 UA 猜一个 —— Apple 相关一律当 dmg，
  // Linux 当 deb（更常见），其余按 Windows 的 nsis。
  const ua = navigator.userAgent || ''
  if (/Mac|iPhone|iPad/.test(ua)) return 'dmg'
  if (/Linux/.test(ua)) return 'deb'
  return 'nsis'
}

/**
 * 本次要下载的资产与「容器还是桌面」的分流都在 update-shared.ts
 * （isSelfUpdate / downloadAsset —— 弹窗也要用，只此一份）。
 */

/** 「开始下载」时的提示：说明下载完会发生什么 */
function downloadHint(info: UpdateInfo | null): string {
  if (isSelfUpdate(info)) {
    return t('正在下载服务端更新包…（下载完成后由面板完成替换，重启容器内的服务后生效）')
  }
  switch (installerKindOf(info)) {
    case 'dmg':
      return t('正在下载安装包…（下载完成后会挂载磁盘映像，把应用拖进「应用程序」即可完成安装）')
    case 'deb':
      return t('正在下载安装包…（下载完成后会交给系统安装器，按提示输入密码即可完成安装）')
    case 'appimage':
      return t('正在下载安装包…（下载完成后会启动新的 AppImage；把它替换掉旧文件即完成升级）')
    default:
      return t('正在下载安装包…（下载完成后启动安装程序需要管理员权限，会弹出 UAC 确认框）')
  }
}

/** 「安装包已就绪」的提示：说明下一步该做什么 */
function readyHint(info: UpdateInfo | null, name: string): string {
  if (isSelfUpdate(info)) {
    return t('更新包已就绪：{name}。点「安装并重启」后，面板会校验并替换容器内的程序与界面文件，然后重启服务（页面会自动刷新）。', { name })
  }
  switch (installerKindOf(info)) {
    case 'dmg':
      return t('安装包已就绪：{name}。点击「打开安装包」后会挂载磁盘映像，把应用拖进「应用程序」即可完成安装。', { name })
    case 'deb':
      return t('安装包已就绪：{name}。点击「打开安装包」后会交给系统安装器，按提示输入密码即可完成安装（本程序无需退出）。', { name })
    case 'appimage':
      return t('安装包已就绪：{name}。点击「安装并重启」后会启动新的 AppImage；把它移动到你的应用目录并替换旧文件即完成升级（本程序会先退出以释放文件占用）。', { name })
    default:
      return t('安装包已就绪：{name}。点击「安装并重启」后需要管理员权限，会弹出 UAC 确认框。', { name })
  }
}

/**
 * 安装按钮的文案。macOS 与 Linux deb 都**不重启**：它们与运行中的进程没有文件
 * 冲突（dmg 是挂载 + 拖拽，deb 是系统包管理器往系统目录写，本程序跑在用户目录），
 * 且安装时机由用户决定 —— 照着 Windows 那样退出反而会无故中断正在服务的网关。
 */
function installButtonText(info: UpdateInfo | null): string {
  if (isSelfUpdate(info)) return t('安装并重启')
  const kind = installerKindOf(info)
  return kind === 'dmg' || kind === 'deb' ? t('打开安装包') : t('安装并重启')
}

/* ─── 共享快照（外部 store）──────────────────── */

let snapshot: Snapshot = INITIAL_SNAPSHOT

/** 快照的订阅者（当前只有面板那一个 root） */
const subscribers = new Set<() => void>()

function getSnapshot(): Snapshot {
  return snapshot
}

function subscribe(listener: () => void): () => void {
  subscribers.add(listener)
  return () => { subscribers.delete(listener) }
}

/** 打补丁并通知界面：useSyncExternalStore 靠引用比较判变化，必须换新对象 */
function publish(patch: Partial<Snapshot>): void {
  snapshot = { ...snapshot, ...patch }
  for (const listener of subscribers) listener()
}

/* ─── 模块级流程状态 ─────────────────────────── */

/**
 * 「一次只干一件事」的互斥锁（旧实现的 busy）。
 *
 * 刻意放在模块级而不是快照里：openAndDownload 的重试循环与事件回调都要**同步**读到它
 * （同一刻的第二下、轮询与保存撞车都靠它早退）。界面上的禁用另用 checking / actionBusy
 * 两个字段表达，两者不混。
 */
let busy = false

/**
 * 已经自动装过的安装包路径。
 *
 * 下载完成即自动安装（点「下载并安装」的意图就是要更新，不该再让人手动点第二次），
 * 无论下载是不是本次进入面板发起的、中途有没有切过页。这个变量只挡**重复自动装**：
 * UAC 被拒 / 安装程序没起来时任务仍停在「已完成」，页面重入（load）会再次看到它，
 * 没有这道闸就会每切一次页弹一次 UAC。装过一次后界面改为给出按钮，由用户手动重试。
 */
let autoInstalledPath: string | null = null

/** 下载进度轮询定时器；null = 没在轮询 */
let pollTimer: number | null = null

function stopPolling(): void {
  if (pollTimer !== null) {
    window.clearInterval(pollTimer)
    pollTimer = null
  }
}

/* ─── 面板状态写入（旧实现的 setBadge / setState / renderXxx）── */

/**
 * 手动检查失败时，面板上那份结果的**成功时刻**（-1 = 没有本地失败要保留）。
 *
 * 为什么需要它：手动检查被最短间隔 / 失败冷却挡下时，后端直接回一句「请求处于
 * 冷却期…」而不写 `lastAttemptAt`（那一轮根本没发请求，见 `check.rs` 的 Deferred
 * 分支）。60 秒轮询随后读到的缓存里没有「刚失败过」的痕迹 —— 只按后端字段判定的话，
 * 这句失败提示会在下一拍被静默抹掉。
 *
 * 判据是「后端报的成功时刻比这个值新」，两边都是**后端自己的时钟**，不掺本地
 * 时间（网页端连远程面板时两边的钟可能差几分钟）。
 */
let failedOnCheckedAt = -1

function setBadge(text: string, tone: BadgeTone = ''): void {
  publish({ badgeText: text, badgeTone: tone })
}

function setState(text: string, isError = false): void {
  publish({ stateText: text, stateError: isError })
}

/**
 * 把最近一次检查结果铺到面板上：检查成功后与「重新进入设置页」复用同一段。
 *
 * 旧实现里的 renderVersions / renderChangelog / toggleActions 在本文件没有对应函数
 * —— 它们要写的东西（两个版本号、更新日志、元信息、下载按钮的显隐）都是 info /
 * checkedAt / repository / phase 的**纯派生**，React 侧由快照自动重绘。这里只负责那两处
 * 「不是派生」的读数：徽章与状态行。
 */
function acceptServiceProgress(progress: ServiceProgress): void {
  stopPolling()
  publish({ info: progress.info, currentVersion: String(progress.info.currentVersion || snapshot.currentVersion),
    percent: progress.percent, readyPath: '', phase: progress.active ? 'restarting' : progress.failed ? 'failed' : 'idle' })
  setBadge(progress.badge, progress.failed ? 'bad' : progress.active ? 'warn' : 'ok')
  setState(progress.text, progress.failed)
}

function renderCheckResult(): void {
  // 检查中的进度提示不能被启动或定时读取的旧缓存覆盖。
  if (snapshot.checking) return
  const { info, checkedAt, checkError } = snapshot
  if (!info) {
    // 没有可保留的旧读数：只剩「这次为什么没查成」
    if (checkError) {
      setBadge(t('检查失败'), 'bad')
      setState(t('检查更新失败：{error}', { error: checkError }), true)
    }
    return
  }
  const serviceTask = serviceUpdateTask(info)
  if (serviceTask
    && !isObsoleteFailedServiceTask(info, serviceTask)
    && (serviceTaskActive(serviceTask)
      || (serviceTask.phase === 'failed' && (!info.hasUpdate || serviceTask.version === info.latestVersion))
      || (!info.hasUpdate && serviceTask.version === info.currentVersion))) {
    watchServiceUpdate(info, acceptServiceProgress)
    return
  }
  const at = checkedAt ? t('（检查于 {time}）', { time: formatClock(checkedAt) }) : ''
  // 已应用、只差重启：这一条优先于「有新版本」——此刻磁盘上已经是新版，
  // 再提示「可下载」只会把人往死路上带（后端会以 400 拒绝第二次安装）。
  // 它也优先于「检查失败」：这一格要说的是「按一下重启就完事」，那是可执行的动作；
  // 这次检查失败只作补充说明附在后面
  if (info.pendingRestart === true) {
    setBadge(t('待重启'), 'warn')
    setState(checkError
      ? t('更新已应用到容器内，重启服务后生效。{at}（本次检查失败：{error}）', { at, error: checkError })
      : t('更新已应用到容器内，重启服务后生效。{at}', { at }))
    return
  }
  // 本次检查失败：状态行按错误着色说清原因，**不**清掉 info ——
  // 版本号与更新日志来自上一次成功检查，仍然是有效信息，只是不新鲜。
  // 补一句「来自上次成功检查」，免得把旧读数当成这次查到的
  if (checkError) {
    setBadge(t('检查失败'), 'bad')
    setState(t('检查更新失败：{error}（以下版本与更新日志来自上次成功检查，检查于 {time}）', {
      error: checkError,
      time: formatClock(checkedAt) || t('未知'),
    }), true)
    return
  }
  if (info.hasUpdate === true) {
    setBadge(t('有新版本'), 'warn')
    if (isManualUpdate(info)) {
      const reason = manualUpdateReason(info)
      setState(t('发现新版本 {latest}（当前 {current}）。{reason}{at}', {
        latest: String(info.latestVersion || ''), current: String(info.currentVersion || ''), reason, at,
      }))
      return
    }
    // 容器内更新：该版本没挂服务端更新包时（老 Release / 只发了桌面安装包），
    // 按钮不会出现 —— 把原因与手动命令说清楚，别让人对着没有按钮的面板猜
    if (isSelfUpdate(info) && !info.serverAsset) {
      setState(t('发现新版本 {latest}（当前 {current}），但该版本没有提供容器内更新包（{reason}）；请在宿主机执行 docker compose pull && docker compose up -d 升级。{at}', {
        latest: String(info.latestVersion || ''),
        current: String(info.currentVersion || ''),
        reason: missingAssetReasonFor(info),
        at,
      }))
      return
    }
    // 桌面端同理：这一版没挂本机的安装包（构建漏传 / 命名不对 / 被更新源挡掉）
    // 时按钮同样不出现，必须在这里把原因与「怎么办」交代掉 —— 否则用户对着
    // 「发现新版本」四个字无从下手，而发布页上其实有得下
    if (!downloadAsset(info)?.url) {
      setState(t('发现新版本 {latest}（当前 {current}），但这一版没有提供本机安装包（{reason}）；可到官网手动下载。{at}', {
        latest: String(info.latestVersion || ''),
        current: String(info.currentVersion || ''),
        reason: missingAssetReasonFor(info),
        at,
      }))
      return
    }
    setState(t('发现新版本 {latest}（当前 {current}）。{at}', {
      latest: String(info.latestVersion || ''),
      current: String(info.currentVersion || ''),
      at,
    }))
  } else if (info.hasUpdate === false) {
    setBadge(t('已是最新'), 'ok')
    setState(t('当前已是最新版本（{current}）。{at}', { current: String(info.currentVersion || ''), at }))
  } else {
    // hasUpdate 为 null：版本号无法比较（本地是开发版或 tag 非语义化）
    setBadge(t('无法比较'), 'warn')
    setState(info.latestVersion
      ? t('最新发布版本为 {latest}，但当前版本号「{current}」无法解析，未做新旧判断。{at}', {
        latest: info.latestVersion,
        current: info.currentVersion || t('未知'),
        at,
      })
      : t('仓库暂无发布版本。{at}', { at }))
  }
}

/**
 * 把**外面拿到的一份检查结果**铺进面板（不请求、不弹窗）。
 *
 * 调用点：app.js 的 60 秒轮询（pollUpdateStatus）与定时任务页的「立即执行」——它们读到
 * 后端缓存后经 `wbApp.updateUpdateBadge` 转到这里；本文件的 syncFromCache 也用它（读数从
 * 缓存来，同样是「结果已经在手上」）。导航徽标与「检测到更新」弹窗归那条出口自己管，
 * 本函数只管面板的读数（版本号 / 更新日志 / 检查时刻），也**不要**回调 updateUpdateBadge
 * ——那是兜圈子。从前没有这一条时，后端定时任务刚查到的东西在面板上完全看不到，得用户
 * 自己再点一次「检查更新」：功能都有，只是没串起来。
 */
function applyStatus(info?: UpdateInfo | null): void {
  if (info && serviceTaskActive(serviceUpdateTask(info))) {
    watchServiceUpdate(info, acceptServiceProgress)
    return
  }
  if (info?.channelChanged && info.checked === false) {
    failedOnCheckedAt = -1
    publish({ info: null, checkedAt: 0, checkError: '' })
    fillCurrentVersion(info)
    if (snapshot.phase === 'idle') {
      setBadge(t('未检查'))
      setState(t('更新通道已改变，请重新检查更新。'))
    }
    return
  }
  // checked === false：后端还没有任何成功结果，不能拿它清空面板上已有的读数
  if (!info || info.checked === false) {
    // 但「当前版本」可以取：这份缓存即使没成功检查过也带着后端自己的版本号，
    // 只用来填空 —— 壳的检查结果（运行时 package_info）比后端编译期版本更权威
    fillCurrentVersion(info)
    // 没有成功结果时，仍保留后端失败详情以显示实时恢复时间。
    if (info?.lastError) {
      publish({ info, checkError: describeBackendError(info.lastError) })
      if (snapshot.phase === 'idle') renderCheckResult()
    }
    return
  }
  publish({ info, checkedAt: Number(info.checkedAt) || 0 })
  fillCurrentVersion(info)
  if (info.sourceRepository) applySourceRepository(info.sourceRepository)
  // ── 失败提示的保留与清除 ────────────────────────────────────
  // 判据不能只看 lastError 非空：手动检查被最短间隔 / 失败冷却挡下时，后端压根
  // 没记这一笔（Deferred 分支不发请求），那样刚显示的提示会被下一拍轮询抹掉。
  // 所以：手动失败记下「当时那份结果的成功时刻」（failedOnCheckedAt），之后
  // 只有后端报出**更新**的成功时刻才算恢复 —— 两边都是后端自己的时钟，
  // 不掺本地时间（网页端连远程面板时两边的钟可能差几分钟）。
  // 定时任务那一路的失败由后端自己记：最近一次尝试晚于最近一次成功、且不在途。
  const successAt = Number(info.checkedAt) || 0
  if (failedOnCheckedAt !== -1) {
    // 有本地的手动失败在挂着：只等「一次更晚的成功」来清，不用后端的旧失败覆盖
    if (successAt > failedOnCheckedAt) {
      failedOnCheckedAt = -1
      publish({ checkError: '' })
    }
  } else {
    const failedBySchedule = info.checking !== true
      && !!info.lastError
      && Number(info.lastAttemptAt) > successAt
    if (failedBySchedule) {
      publish({ checkError: describeBackendError(info.lastError) })
    } else if (snapshot.checkError) {
      publish({ checkError: '' })
    }
  }
  // 下载中 / 已就绪 / 下载失败这几种阶段下，徽章与状态行归下载流程（进度、安装提示、失败
  // 原因），一次后台轮询不该把它们顶掉；版本号与更新日志是派生渲染，照常跟着新结果走
  if (snapshot.phase === 'idle') renderCheckResult()
}

/**
 * 后端 `lastError` → 状态行里的原因。
 *
 * 后端在 `RunGuard::finish` 里写的是 `检查失败：{原因}`（任务页直接显示这一句），
 * 而面板自己的状态行已经有「检查更新失败：」前缀，原样拼会变成「失败：检查失败：」。
 */
function describeBackendError(value: string | null | undefined): string {
  return errorMessage(String(value || '').trim().replace(/^检查失败[：:]\s*/, ''))
}

/** 项目源码仓库（owner/repo）来自接口；形态不对就不用，免得拼出个乱七八糟的链接。
 *  取值一律是 `sourceRepository`：`repository` 指的是安装包所在的构建账号仓库，
 *  它的主页不是项目地址（见 Snapshot 的字段说明）。 */
function applySourceRepository(value: unknown): void {
  const repo = String(value || '').trim()
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo)) return
  publish({ sourceRepository: repo })
}

/**
 * 记住「当前版本」。带了版本号就更新，没带就保持原值 —— **绝不清空**：
 * 这一格是本机事实，不该跟着某一次检查的成败一起消失（见 Snapshot 的说明）。
 */
function rememberCurrentVersion(info: UpdateInfo | null | undefined): void {
  const version = String(info?.currentVersion || '').trim()
  if (version && version !== snapshot.currentVersion) publish({ currentVersion: version })
}

/**
 * 只在还没有值时填一次。
 *
 * 后端缓存（`/api/update/status`、60 秒轮询、弹窗带进来的结果）里的版本号是
 * 后端**编译期**常量；桌面壳 `checkUpdate` 给的是运行时 package_info，两者
 * 常态一致但以后者为准。所以缓存那几条路只填空，手动检查成功时才覆盖。
 */
function fillCurrentVersion(info: UpdateInfo | null | undefined): void {
  if (!snapshot.currentVersion) rememberCurrentVersion(info)
}

/* ─── 下载 ───────────────────────────────────── */

/**
 * 下载任务状态 → 界面文案（旧实现的 renderTask，逐字照搬）。
 *
 * 返回 false 表示这条快照既不是进行中、也没有收尾信息（例如后端刚起的空任务），
 * 界面保持原样、轮询继续。
 */
function renderTask(task: DownloadTask | null | undefined): boolean {
  if (!task) return false

  if (task.active) {
    const percent = Math.max(0, Math.min(100, Number(task.percent) || 0))
    const mb = (Number(task.received) || 0) / 1024 / 1024
    const totalMb = (Number(task.total) || 0) / 1024 / 1024
    publish({ phase: 'downloading', percent, installFailed: false })
    setBadge(t('下载中'), 'warn')
    const text = task.preparing ? t('正在校验更新信息…') : t('正在下载 {name}：{percent}%（{received} / {total} MB）', {
      name: task.filename || t('安装包'),
      percent,
      received: mb.toFixed(1),
      total: totalMb.toFixed(1),
    })
    setState(text)
    return true
  }

  stopPolling()
  publish({ percent: 0 })

  if (task.error) {
    setBadge(t('下载失败'), 'bad')
    setState(t('下载失败：{error}', { error: errorMessage(task.error) }), true)
    publish({ phase: 'failed' })
    return true
  }
  if (task.canceled) {
    setBadge(t('已取消'), 'warn')
    setState(isSelfUpdate(snapshot.info)
      ? t('下载已取消，可重新点击「下载并更新」。')
      : t('下载已取消，可重新点击「下载并安装」。'))
    // 回到 idle：按钮文案变回「下载并安装 / 下载并更新」（旧实现同样只改文案，不动显隐）
    publish({ phase: 'idle' })
    return true
  }
  if (task.done && task.path) {
    const path = task.path
    const name = task.filename || path
    if (path === autoInstalledPath && snapshot.installFailed) {
      publish({ phase: 'ready', readyPath: path })
      return true
    }
    setBadge(t('可安装'), 'ok')
    publish({ phase: 'ready', readyPath: path, installFailed: false })
    // 容器内更新：**不自动安装**。桌面端下完即装是因为「点下载的意图就是要更新」，
    // 代价是弹一次 UAC；容器这边安装会替换文件并重启服务（面板当场断连、页面要
    // 刷新），得让用户自己按下那一下，也好挑个没人用网关的时机。
    if (isSelfUpdate(snapshot.info)) {
      setState(readyHint(snapshot.info, name))
      return true
    }
    // 下载完成即自动安装（含「下载中切走、回来时已经下完」这条重入路径）。只有同一
    // 路径已经自动装过一次才不再重复触发 —— 那时任务仍停在「已完成」（UAC 被拒 /
    // 安装程序没起来），反复自动触发等于反复弹 UAC。
    if (path !== autoInstalledPath) {
      autoInstalledPath = path
      const kind = installerKindOf(snapshot.info)
      const closesBackend = kind === 'nsis' || kind === 'appimage'
      void (async () => {
        if (busy) return
        busy = true
        publish({ actionBusy: true })
        try {
          if (closesBackend) {
            const preflight = await readInstallPreflight()
            if (preflight && preflight.totalActive > 0 && !preflight.closing) {
              setState(t('安装包已就绪，检测到当前有 {count} 个进行中的任务，请等待完成后再点击「安装并重启」。', {
                count: preflight.totalActive,
              }))
              return
            }
          }
          setState(kind === 'dmg'
            ? t('安装包已下载完成，正在挂载磁盘映像…')
            : kind === 'deb'
              ? t('安装包已下载完成，正在打开系统安装器…')
              : kind === 'appimage'
                ? t('安装包已下载完成，正在启动新的 AppImage…')
                : t('安装包已下载完成，正在启动安装程序（需要管理员权限，会弹出 UAC 确认框）…'))
          await install(path, false, true)
        } finally {
          busy = false
          publish({ actionBusy: false })
        }
      })()
    } else {
      setState(readyHint(snapshot.info, name))
    }
    return true
  }
  return false
}

/**
 * 轮询一拍。
 *
 * 与旧实现的一处**有意偏差**：任务快照为空（后端重启过 / 任务被清掉）时停表，而不是
 * 像旧实现那样继续每秒打一次 —— 旧实现的 renderTask(null) 直接 return false，没人
 * 收表，会一直空转到页面重载。界面保持最后一次读数，用户仍可用按钮重试。
 */
async function pollProgress(): Promise<void> {
  try {
    const task = await shared().workbuddyDesktop?.updateProgress()
    if (!task) {
      stopPolling()
      return
    }
    renderTask(task)
  } catch (error) {
    stopPolling()
    setState(t('读取下载进度失败：{error}', { error: errorMessage(error) }), true)
  }
}

function startPolling(): void {
  stopPolling()
  pollTimer = window.setInterval(() => { void pollProgress() }, POLL_MS)
}

/**
 * 安装：启动安装包；Windows 上由壳退出本程序，让出文件占用。
 *
 * 返回值里的 restart 是**壳按平台定的**：Windows 覆盖安装前必须先退出；macOS 挂载 dmg
 * 与 Linux 的 deb 都不需要（也不该）退出 —— 所以这里不假设重启，按壳回传的取值决定
 * 提示语（否则 macOS / Linux 用户会等一个不会发生的退出）。
 */
async function install(path: string, force = false, skipConfirm = false): Promise<void> {
  const api = shared().workbuddyDesktop
  if (!api) return
  const kind = installerKindOf(snapshot.info)
  const closesBackend = kind === 'nsis' || kind === 'appimage'
  if (!force && !skipConfirm && closesBackend) {
    const preflight = await readInstallPreflight()
    const ok = await confirmInstallIfActive(preflight, true)
    if (!ok) return
  }
  publish({ installFailed: false })
  const stopWatch = closesBackend
    ? subscribeInstallProgress((ev) => {
      const view = formatInstallProgress(ev)
      setBadge(view.badge, view.isError ? 'bad' : 'warn')
      setState(view.text, view.isError)
    })
    : () => {}
  try {
    if (closesBackend) {
      setBadge(force ? t('保存中') : t('停止中'), 'warn')
      setState(force
        ? t('正在保存数据库并准备退出旧程序…')
        : t('正在安全停止本地网关与插件…'))
    }
    const result = await api.runInstaller(path, true, force)
    const willRestart = result?.restart !== false
    const noRestartHint = installerKindOf(snapshot.info) === 'deb'
      ? t('已打开系统安装器，请在它弹出的窗口里完成安装。安装完成后重新打开本程序即可。')
      : t('安装包已挂载，请在弹出的窗口里把应用拖进「应用程序」完成安装。安装完成后重新打开本程序即可。')
    setState(willRestart
      ? t('安装程序已启动，本程序将退出以便完成覆盖安装。安装程序需要管理员权限，会弹出 UAC 确认框，请选择「是」。')
      : noRestartHint)
  } catch (error) {
    publish({ installFailed: true })
    setBadge(t('启动失败'), 'bad')
    setState(t('启动安装程序失败：{error}', { error: errorMessage(error) }), true)
  } finally {
    stopWatch()
  }
}

async function forceInstallReady(): Promise<void> {
  if (busy) return
  const path = getSnapshot().readyPath
  if (!path) return
  busy = true
  publish({ actionBusy: true })
  try {
    await install(path, true, true)
  } finally {
    busy = false
    publish({ actionBusy: false })
  }
}

/* ─── 容器内更新（Linux headless / Docker）────── */

/**
 * 安装并重启：服务端校验并替换文件 → 请求重启 → 倒计时 + 探活 → 整页刷新。
 *
 * 与桌面 install() 的分工不同：那边是把安装包交给操作系统（UAC / 挂载 dmg），
 * 这边服务端自己换文件、进程退出后由容器 restart 策略拉起 —— 前端只剩「等它
 * 回来」这一件事。倒计时与探活照 sub2api 的做法：重启期间页面必然断连，
 * 与其让用户对着报错，不如自动刷新回「新版本已经在跑」的那一刻。
 */
async function installSelfUpdate(): Promise<void> {
  const api = shared().workbuddyDesktop
  if (!api?.installUpdate) return
  try {
    setBadge(t('安装中'), 'warn')
    setState(t('正在校验并替换容器内的程序与界面文件…'))
    const result = await api.installUpdate()
    const version = String(result?.version || '').trim()
    setState(version
      ? t('已替换为 {version}，正在重启服务…', { version })
      : t('替换完成，正在重启服务…'))
    // 重启请求的响应可能因为进程退出而读不到（连接被切断）——那不是失败，
    // 照常进入倒计时探活即可，所以这里吞掉异常
    await api.restartService?.().catch(() => undefined)
    beginRestartCountdown(version)
  } catch (error) {
    setBadge(t('安装失败'), 'bad')
    setState(t('安装失败：{error}', { error: errorMessage(error) }), true)
  }
}

/** 重启倒计时：走完就开始探活 */
function beginRestartCountdown(version: string): void {
  stopPolling()
  publish({ phase: 'restarting', restartSeconds: RESTART_SECONDS, readyPath: '' })
  setBadge(t('重启中'), 'warn')
  let seconds = RESTART_SECONDS
  const tick = (): void => {
    setState(version
      ? t('{version} 已就位，服务正在重启，页面会在恢复后自动刷新…（{seconds}s）', {
        version,
        seconds: Math.max(0, seconds),
      })
      : t('服务正在重启，页面会在恢复后自动刷新…（{seconds}s）', { seconds: Math.max(0, seconds) }))
    if (seconds <= 0) {
      window.clearInterval(timer)
      void waitForServiceThenReload(version)
      return
    }
    seconds -= 1
    publish({ restartSeconds: seconds })
  }
  const timer = window.setInterval(tick, 1000)
  tick()
}

function normalizeVersionTag(value: string | null | undefined): string {
  return String(value || '').trim().replace(/^v/i, '')
}

function isRestartReady(probe: UpdateInfo | null | undefined, targetVersion: string): boolean {
  if (!probe || probe.pendingRestart === true) return false
  const expected = normalizeVersionTag(targetVersion)
  const current = normalizeVersionTag(probe.currentVersion)
  return !expected || !current || expected === current
}

/**
 * 探活后整页刷新。
 *
 * 用桥（`getUpdateStatus`）而不是裸 fetch /health：分端口部署（AGENT2API_PANEL_PORT）
 * 下面板与网关不在同一个端口，/health 只在网关那个端口上；桥走的是面板自己的
 * /api/*，两种部署都通。必须确认返回已不再是旧进程的「待重启」态（且目标版本就位）
 * 再刷新，避免优雅停机排空期间误刷新回旧页面；超时后恢复可交互状态并提示手动刷新。
 */
async function waitForServiceThenReload(version: string): Promise<void> {
  for (let attempt = 0; attempt < HEALTH_RETRIES; attempt += 1) {
    try {
      const probe = await shared().workbuddyDesktop?.getUpdateStatus()
      if (isRestartReady(probe, version)) {
        window.location.reload()
        return
      }
    } catch {
      /* 还没起来：等下一轮 */
    }
    await new Promise<void>(resolve => { window.setTimeout(resolve, HEALTH_INTERVAL_MS) })
  }
  publish({ phase: 'idle', restartSeconds: 0 })
  setBadge(t('等待恢复'), 'warn')
  setState(t('服务重启耗时较长，请稍后手动刷新页面确认新版本状态。'), true)
}

/* ─── 面板流程（对外契约的实现）────────────────── */

/** 检查更新：重叠请求共用结果，限流由后端按线路处理。 */
async function check(): Promise<UpdateInfo | null> {
  if (busy || snapshot.phase === 'restarting') return null
  busy = true
  publish({ checking: true })
  setBadge(t('检查中'), 'warn')
  setState(t('正在查询最新发布版本…'))
  let result: UpdateInfo | null = null
  try {
    const api = shared().workbuddyDesktop
    if (!api) throw new Error(t('后端桥不可用'))
    const info = await api.checkUpdate()
    result = info ?? null
    // 时刻以后端返回的为准：这一下可能落在定时任务刚查完的缓存上，用本地时钟会把
    // 几分钟前的结果标成「刚刚查的」
    publish({ info: result, checkedAt: Number(result?.checkedAt) || Date.now(), checkError: '' })
    failedOnCheckedAt = -1
    rememberCurrentVersion(result)
    if (result?.sourceRepository) applySourceRepository(result.sourceRepository)
  } catch (error) {
    result = null
    // 失败：**保留**上一次成功的结果（版本号 / 更新日志仍然有效，只是不新鲜），
    // 由 checkError 把这次失败的原因标红说清楚。整块清空会让人在限流 / 断网时
    // 连「上次查到的是哪一版」都看不到 —— 而那正是判断该不该手动升级的依据。
    // 记下「失败时手上那份结果的成功时刻」：之后后端报出比它更新的成功时刻，
    // 才说明真的恢复了（见 failedOnCheckedAt 的说明）。没有结果时留 -1 —— 那种
    // 情况下面板上没有可保留的旧读数，下次任何成功都能直接清掉提示
    failedOnCheckedAt = snapshot.checkedAt
    publish({ checkError: errorMessage(error) })
    // 「当前版本」同样不跟着清空（它是本机事实）：已经显示着就留着；还没有值
    // （本次会话没成功检查过）时去本机缓存补一个 —— 冷却期里也不该连版本号都没有
    await syncFromCache()
  } finally {
    busy = false
    publish({ checking: false })
    renderCheckResult()
  }
  // 左侧导航的提示：只有确实有新版本才亮，失败与「已是最新」都静默。
  // 失败（result 为 null）时**不转发** —— 那会把上一次成功检查点亮的「新」抹掉，
  // 而那份结论并没有变（面板上同样保留着它）。旧实现转发 null 是因为失败会清空
  // 整份结果，两者必须一起消失；现在两者都不清，导航也要跟着一致。
  if (result) shared().wbApp?.updateUpdateBadge?.(result)
  showUpdateModal(result, openAndDownload)
  return result
}

/**
 * 铺面板：读**后端缓存**里的最近一次检查结果，不自己打 GitHub。
 *
 * 查询由后端的定时任务负责（间隔在「更新设置」里配，结果落库）。手动与定时共用同一份
 * 状态，所以这里读到的就是「最近一次成功检查」的真实时刻与版本，与谁触发无关。前端每次
 * 加载都自己再查一遍是重复劳动，代价还很高：dev 热重载下页面一天要重载几十次，匿名限额
 * （60 次/小时，按出口 IP 计）很快见底，见底之后连定时任务也一起失败。读库不打网络，
 * 所以**每次进设置页都读一遍**（见 load）。缓存里没有结果时按「未检查」显示 —— 但只在
 * 面板本来也没有读数时：已经铺过一次的就留着，别越读越空。
 */
async function syncFromCache(): Promise<void> {
  let cached: UpdateInfo | null = null
  try {
    cached = (await shared().workbuddyDesktop?.getUpdateStatus()) ?? null
  } catch {
    /* 后端未就绪：保留面板上已有的读数，不清空 */
  }
  if (cached) {
    // 有没有成功过都交给 applyStatus：它负责「当前版本」、失败原因与
    // 「已恢复就清掉提示」这几条判定，两处各写一份迟早漂移
    applyStatus(cached)
  }
  if (cached?.channelChanged) {
    shared().wbApp?.updateUpdateBadge?.(cached)
    return
  }
  if (cached && cached.checked !== false) {
    // 导航提示与 check() 同一出口：定时任务查到新版本时也能亮起来
    shared().wbApp?.updateUpdateBadge?.(cached)
    // 首屏这条路径正是「定时任务发现新版本 → 弹一次提示」的唯一入口（旧 app.js 同）
    showUpdateModal(cached, openAndDownload)
    return
  }
  // 还没有成功过的检查结果（或读失败）：当前版本仍可以从这份缓存里取 ——
  // 后端在未成功检查过时也会带上自己的编译期版本，这一格不该跟着「未检查」一起空着
  fillCurrentVersion(cached)
  // 面板上已有读数（旧的版本号 / 日志，或一条失败原因）就留着，别越读越空
  if (snapshot.info || snapshot.checkError) return
  setBadge(t('未检查'))
  setState(t('点击「检查更新」查询最新发布版本。'))
}

/**
 * 那颗按钮的两种语义：下载 / 取消，以及安装包就绪后的安装。
 *
 * 显隐照旧实现的 toggleActions：有更新且真的有可下载资产时才给。额外保留「下载中 /
 * 已就绪」两种状态下的显隐 —— 那时即便 info 变了也得让用户能取消或安装（旧实现靠
 * 「不重铺 toggleActions」实现同一效果，这里写成显式条件）。
 */
async function downloadOrCancel(): Promise<void> {
  if (busy) return
  const current = getSnapshot()
  if (serviceTaskActive(serviceUpdateTask(current.info))) return
  if (isManualUpdate(current.info)) {
    const url = downloadAsset(current.info)?.url || updatePageUrl(current.info?.pageUrl)
    if (url) await openExternal(url)
    return
  }
  if (isServiceUpdate(current.info) && current.info) {
    busy = true
    publish({ actionBusy: true })
    try { await startServiceUpdate(current.info, acceptServiceProgress) }
    catch (error) { setState(t('无法开始更新：{error}', { error: errorMessage(error) }), true) }
    finally { busy = false; publish({ actionBusy: false }) }
    return
  }

  // 更新已经应用到容器里、只差重启（可能发生在页面上一次打开之后：
  // 安装点了、重启请求没成，或用户在倒计时里刷新了页面）——这一步只重启
  if (current.info?.pendingRestart === true && current.phase !== 'downloading') {
    busy = true
    publish({ actionBusy: true })
    try {
      await shared().workbuddyDesktop?.restartService?.().catch(() => undefined)
      beginRestartCountdown('')
    } finally {
      busy = false
      publish({ actionBusy: false })
    }
    return
  }

  // 已有就绪的更新包：按钮在这一步是「安装并重启 / 打开安装包」。
  // 容器内更新走 installSelfUpdate（替换 + 重启 + 探活），桌面走 install（交给壳）
  if (current.phase !== 'downloading' && current.readyPath) {
    busy = true
    publish({ actionBusy: true })
    try {
      if (isSelfUpdate(current.info)) await installSelfUpdate()
      else await install(current.readyPath)
    } finally {
      busy = false
      publish({ actionBusy: false })
    }
    return
  }

  // 正在下载时按钮变成「取消下载」
  if (current.phase === 'downloading') {
    try {
      await shared().workbuddyDesktop?.cancelUpdate()
      setState(t('正在取消下载…'))
    } catch (error) {
      toast(t('取消失败：{error}', { error: errorMessage(error) }), 'err')
    }
    return
  }

  const asset = downloadAsset(current.info)
  if (!asset?.url) {
    // 兜底提示（正常在面板上看不到这一步）：把**为什么**没有包一并说出来 ——
    // 只丢一句「没有可下载的安装包」等于让人自己去猜是构建没传、还是被源挡了
    const reason = missingAssetReasonFor(current.info)
    toast(isSelfUpdate(current.info)
      ? t('这一版没有提供容器内更新包：{reason}', { reason })
      : t('没有可下载的安装包：{reason}', { reason }), 'err')
    return
  }
  // 按钮不可见就不该从这里发起下载（openAndDownload 的自动触发也走这条路）
  if (!downloadButton(current)) return

  busy = true
  publish({ actionBusy: true })
  try {
    await shared().workbuddyDesktop?.downloadUpdate({ url: asset.url, name: asset.name })
    // 新一轮下载：清掉上一轮的「已自动装过」记录 —— 同一个安装包重新下载后仍应在
    // 下载完成时自动安装
    autoInstalledPath = null
    publish({ phase: 'downloading', readyPath: '', percent: 0 })
    setBadge(t('下载中'), 'warn')
    setState(downloadHint(current.info))
    startPolling()
  } catch (error) {
    setBadge(t('下载失败'), 'bad')
    setState(t('下载失败：{error}', { error: errorMessage(error) }), true)
  } finally {
    busy = false
    publish({ actionBusy: false })
  }
}

/** 面板数据入口（切入设置页时由 settings-panel.js 调用） */
async function load(): Promise<void> {
  // 日志与版本号同源：先按当前快照铺一次，切回来时不会白着一块等接口
  renderCheckResult()

  // 再读一次后端缓存那一份（定时任务按间隔写、手动检查也写同一个字段）：**每次进来都读**，
  // 不因为「本次会话已经有结果」就跳过 —— 后端刚查到的新版本、新的检查时刻要立刻反映到
  // 面板上（本地读库，不打网络，理由见 syncFromCache）。放在下载任务之前：下面那几条路
  // 会把徽章与状态行换成下载读数，谁的读数更「当下」就归谁
  await syncFromCache()
  if (isServiceUpdate(snapshot.info) || isManualUpdate(snapshot.info)) return

  // 先看有没有上次遗留的下载任务（页面切走再回来时进度不丢）
  try {
    const task = await shared().workbuddyDesktop?.updateProgress()
    if (task?.active) {
      // 遗留任务照样自动装（见 autoInstalledPath 的说明）：这里不再区分「本次会话
      // 发起」与「切页回来碰上」，下载完成的处理只有一条路
      renderTask(task)
      startPolling()
      return
    }
    if (task?.done && task.path) {
      renderTask(task)
      return
    }
  } catch {
    /* 后端未就绪：按未检查处理 */
  }
}

/**
 * 「检测到更新」弹窗点「去更新」时进入：带着弹窗已有的检查结果进来，并把界面铺好之后
 * **直接开始下载**。
 *
 * 为什么不在这里再调一次 check()：弹窗里的版本号、更新日志就是那次 checkUpdate 的结果，
 * 再查一次既多一次网络往返，又可能出现「弹窗说有新版、面板却查到没有」的不一致。直接
 * 把结果交进来，两边永远同源。
 *
 * 已有遗留任务 / 已下载完成时不重复下载，交给 load() 的既有逻辑接管 —— 重复触发下载会
 * 把正在下的任务顶掉。
 */
async function openAndDownload(checkedInfo?: UpdateInfo | null): Promise<void> {
  setAboutTab('server')
  // 已应用、只差重启：没有可下的东西了 —— 交给面板那条「立即重启」分支，
  // 而不是再下一次包（后端会以 400 拒绝第二次安装）
  if (checkedInfo?.pendingRestart === true) {
    await downloadOrCancel()
    return
  }
  if (checkedInfo?.hasUpdate === true) {
    // 时刻用后端给的那一个：弹窗这份结果就是后端缓存里的最近一次检查结果（轮询读来的），
    // 用本地时钟会把几小时前的检查标成「刚刚查的」—— 面板要显示的是真实的上次检查时间
    publish({ info: checkedInfo, checkedAt: Number(checkedInfo.checkedAt) || snapshot.checkedAt })
    // 只填空：这份结果可能来自后端缓存（编译期版本），面板上已有的若来自壳的
    // 检查（运行时 package_info），以后者为准
    fillCurrentVersion(checkedInfo)
    if (checkedInfo.sourceRepository) applySourceRepository(checkedInfo.sourceRepository)
    renderCheckResult()
    shared().wbApp?.updateUpdateBadge?.(checkedInfo)
    // 此刻人已被「去更新」带到设置页，这次调用会被「人已在设置页」挡住（旧路径同）
    showUpdateModal(checkedInfo, openAndDownload)
  }
  await load()
  // 已有下载在跑或安装包已就绪：那两种状态下按钮分别是「取消下载」与「安装并重启」，
  // 自动再触发一次语义就错了
  const current = getSnapshot()
  if (current.phase === 'downloading' || current.readyPath) return
  if (!current.info?.hasUpdate) return
  // downloadOrCancel 开头有 `if (busy) return`，而 busy 在**别的**检查 / 下载正在进行时
  // 为真（后端的定时检查到点才跑，正好卡在这个瞬间的话，这一下会被静默吞掉，人看到的
  // 就是「点了没反应」）。每轮先等再判，给在跑的那件事让出时间；三轮仍占用就放弃 ——
  // 按钮本来就在面板上，用户手点一下即可。
  for (let attempt = 0; attempt < 3; attempt += 1) {
    if (busy) {
      await new Promise<void>(resolve => { window.setTimeout(resolve, 400) })
      continue
    }
    await downloadOrCancel()
    return
  }
}

/* ─── 第一块：设置页里的常驻面板 ─────────────── */

/** 面板上那颗按钮的形态；null = 不渲染（显隐一律条件渲染，理由见文件头） */
function downloadButton(snap: Snapshot): { label: string; disabled: boolean } | null {
  if (serviceTaskActive(serviceUpdateTask(snap.info))) return { label: t('更新进行中'), disabled: true }
  if (snap.info?.hasUpdate && isManualUpdate(snap.info)) {
    return { label: downloadAsset(snap.info)?.url ? t('下载服务端包') : t('查看发布页'), disabled: snap.actionBusy }
  }
  if (snap.info?.hasUpdate && isServiceUpdate(snap.info) && downloadAsset(snap.info)?.url) {
    return { label: t('一键更新'), disabled: snap.actionBusy }
  }
  // 重启倒计时期间不给按钮：此刻点了也没有意义（页面马上就要刷新）
  if (snap.phase === 'restarting') return null
  // 已应用、只差重启：按钮换语义（点击 = 重启，见 downloadOrCancel 的首个分支）
  if (snap.info?.pendingRestart === true && snap.phase === 'idle') {
    return { label: t('立即重启'), disabled: snap.actionBusy }
  }
  // 有更新且真的有可下载资产时才给出按钮：桌面看 asset（安装器），
  // 容器看 serverAsset（服务端包）—— 该版本没挂对应资产时退回纯提示
  const actionable = snap.info?.hasUpdate === true && !!downloadAsset(snap.info)?.url
  if (!actionable && snap.phase !== 'downloading' && snap.phase !== 'ready') return null
  const label = snap.phase === 'downloading'
    ? t('取消下载')
    : snap.phase === 'failed'
      ? t('重试下载')
      : snap.phase === 'ready'
        ? installButtonText(snap.info)
        : isSelfUpdate(snap.info) ? t('下载并更新') : t('下载并安装')
  return { label, disabled: snap.actionBusy }
}

/** 更新日志（最新一版）：正文与「在官网查看」都在一张静态卡片里，不再折叠。 */
function changelogCard(snap: Snapshot): React.ReactNode {
  const info = snap.info
  const notes = String(info?.notes || '').trim()
  if (!notes) {
    return (
      <div className='update-log-hint'>
        {info ? t('这个版本没有填写发布说明。') : t('点击「检查更新」后，这里会显示最新版本的更新说明。')}
      </div>
    )
  }
  const html = markdownHtml(notes)
  const pageUrl = updatePageUrl(info?.pageUrl)
  const published = formatDateTime(info?.publishedAt)
  return (
    <div className='rel-note'>
      {/* 卡头：版本号 + 预发布标记 + 「在官网查看完整说明」+ 日期。
          链接放这里而不是正文末尾 —— 正文是限高滚动的（.rel-note-body 46vh），
          日志一长，页脚那个入口就要滚到底才看得见，等于没有。卡头不参与滚动，
          永远在第一屏。 */}
      <div className='rel-note-head'>
        <span className='rel-tag'>{String(info?.latestVersion || t('最新版本'))}</span>
        {/* 旧的 .badge.tag.warn → Badge 的 tag 形态 + warning 语义色 */}
        {info?.prerelease === true ? <Badge shape='tag' variant='warning'>{t('预发布')}</Badge> : null}
        {pageUrl ? (
          <a
            className='rel-head-link'
            href={pageUrl}
            data-external={pageUrl}
            target='_blank'
            rel='noopener'
            title={t('在浏览器中打开官网发布页')}
          >
            {t('在官网查看完整说明')}
          </a>
        ) : null}
        {published ? <span className='rel-date'>{published}</span> : null}
      </div>
      <div className='rel-note-body'>
        {/* 正文是 wbMarkdown 渲染出来的 HTML（保持调用，不重写）：只能走
            dangerouslySetInnerHTML。外围标记仍由 React 渲染，版本号 / 日期 / 链接都是
            文本节点，于是旧实现那几处 esc() 在这里天然不需要。 */}
        {html ? <HtmlContent className='md-body' html={html} /> : (
          <div className='md-body'>
            <Empty className='md-body-empty'>{t('这个版本没有填写发布说明。')}</Empty>
          </div>
        )}
      </div>
    </div>
  )
}

function AboutTabLabel({ text, dot }: { text: string; dot?: boolean }) {
  return (
    <span className='inline-flex items-center gap-1.5'>
      <span>{text}</span>
      {dot ? <span className='size-1.5 shrink-0 rounded-full bg-[var(--warn)]' aria-hidden='true' /> : null}
    </span>
  )
}

/** 面板本体。root 建在 `.settings-pane[data-cat="about"]` 上，渲染出来的根元素就是原来
 *  那个 `.panel` —— 类名与骨架一一对应，只是控件换成了组件库 */
function UpdatePanel() {
  const snap = React.useSyncExternalStore(subscribe, getSnapshot)
  const clientSnap = useClientUpdateSnapshot()
  const button = downloadButton(snap)
  // 「更新设置」弹窗的开关：弹窗是本组件条件渲染的（Dialog 自带 Portal 挂 body），
  // 读数在弹窗自己那里现拉（见 update-settings.tsx 的说明），不进模块快照
  const [settingsOpen, setSettingsOpen] = React.useState(false)
  // 「加入交流群」弹窗：入口在「关于作者」那一行的按钮组里，开关留在这一层
  // （弹窗经 Portal 挂 body，与面板同一棵 React 树即可）
  const [qqGroupOpen, setQqGroupOpen] = React.useState(false)
  const [supportOpen, setSupportOpen] = React.useState(false)

  // 面板常驻（root 随应用生命周期），正常不会卸载；万一将来被卸载（骨架变化 / 页面
  // 重载），把进度轮询收掉 —— 悬挂的定时器会一直按 1 秒打后端
  React.useEffect(() => () => { stopPolling() }, [])

  // 作者主页与项目仓库都指向**源码仓库**：安装包放在借来的构建账号下，
  // 那个账号的主页没有代码也没有 issue，不能拿来当「关于作者」的落点
  const repo = snap.sourceRepository ? `https://github.com/${snap.sourceRepository}` : ''
  const owner = snap.sourceRepository ? `https://github.com/${snap.sourceRepository.split('/')[0]}` : ''
  const selfUpdate = isSelfUpdate(snap.info)
  const latestLabel = snap.info?.latestVersion
    ? (snap.info.prerelease
      ? t('{version}（预发布）', { version: snap.info.latestVersion })
      : snap.info.latestVersion)
    : '—'
  const tag = String(snap.info?.latestVersion || '').trim()
  const logMeta = tag
    ? `${tag}${snap.checkedAt ? t(' · 检查于 {time}', { time: formatClock(snap.checkedAt) }) : ''}`
    : ''

  const remote = target()
  const remoteName = remote ? displayName(remote) : ''
  const activeTab = resolveAboutTab(useAboutTab(), Boolean(remote))
  const clientHasUpdate = Boolean(
    remote && (clientSnap.info?.hasUpdate === true || clientSnap.phase === 'downloading' || clientSnap.phase === 'ready'),
  )
  const serverHasUpdate = snap.info?.hasUpdate === true
    || snap.info?.pendingRestart === true
    || snap.phase === 'downloading'
    || snap.phase === 'ready'
    || serviceTaskActive(serviceUpdateTask(snap.info))

  const tabOptions: readonly SegmentedControlOption<AboutTab>[] = remote
    ? [
        { value: 'client', label: <AboutTabLabel text={t('桌面客户端')} dot={clientHasUpdate} /> },
        { value: 'server', label: <AboutTabLabel text={t('远端服务器')} dot={serverHasUpdate} /> },
        { value: 'feedback', label: t('反馈与需求') },
      ]
    : [
        { value: 'server', label: <AboutTabLabel text={t('软件更新')} dot={serverHasUpdate} /> },
        { value: 'feedback', label: t('反馈与需求') },
      ]

  return (
    <>
    <div className='mb-3 flex flex-wrap items-center gap-2'>
      <SegmentedControl<AboutTab>
        aria-label={t('关于与更新')}
        value={activeTab}
        onValueChange={setAboutTab}
        options={tabOptions}
      />
    </div>
    {activeTab === 'client' && remote ? <DesktopClientUpdateCard /> : null}
    {activeTab === 'server' ? (
    <Card render={<section />} id='update-panel-card' className='panel' onClick={handleExternalClick}>
      <CardHeader className='panel-head'>
        <h2>{remote ? t('远端服务器更新') : t('软件更新')}</h2>
        {remoteName ? <Badge variant='outline' shape='tag'>{remoteName}</Badge> : null}
        <span
          className='tip-q'
          data-tip={snap.info?.updateCapability?.deployment === 'windows-service'
            ? t('Windows 服务一键更新从官网获取并核验更新包，再由独立升级进程停止服务、备份替换并重新启动。账号与配置保留，确认新版运行后页面自动刷新。')
            : snap.info?.updateCapability?.deployment === 'systemd'
            ? t('systemd 一键更新从官网获取并核验更新包，再由受限升级程序备份替换、重启并确认版本。网关保持普通账号运行，账号与配置不变。')
            : isManualUpdate(snap.info) ? manualUpdateReason(snap.info) : selfUpdate
            ? t('容器内更新从官网获取更新包，校验后替换程序与界面并重启服务。账号与配置保留；Compose 镜像标签不变，重建容器时仍使用镜像中的版本。')
            : t('软件与插件仅通过 Agent2API 官网检查和下载，安装前校验更新包。出网代理在「更新设置」中配置；指定代理失效时不会自动改走直连。')}
        ></span>
        {/* id 保留：app.js 的 renderTopbarStatus 按 id 镜像徽章文案与语义色（配色经
            data-tone 传；设置页顶栏那枚镜像目前还不读它，保持一致没坏处） */}
        <Badge id='update-badge' variant={BADGE_VARIANT[snap.badgeTone]} data-tone={snap.badgeTone}>
          {snap.badgeText}
        </Badge>
        <div className='head-actions'>
          <Button
            id='btn-update-settings'
            variant='outline'
            title={t('更新设置')}
            onClick={() => setSettingsOpen(true)}
          >
            {t('更新设置')}
          </Button>
          {/* 旧 class="primary" → variant="default"；无 class → variant="outline" */}
          <Button id='btn-update-check' variant='outline' disabled={snap.checking || snap.phase === 'restarting'} onClick={() => void check()}>
            {snap.checking ? t('检查中…') : t('检查更新')}
          </Button>
          {button ? (
            <Button
              id='btn-update-download'
              variant='default'
              disabled={button.disabled}
              onClick={() => void downloadOrCancel()}
            >
              {button.label}
            </Button>
          ) : null}
        </div>
      </CardHeader>
      <CardContent className='panel-body'>
        {/* 当前版本 → 最新版本两个读数同一行，窗口放不下时靠 .update-version 的 wrap 换行 */}
        <div className='update-version'>
          <span className='version-pill'>
            <span className='k'>{t('当前版本')}</span>
            <span className='v' id='update-current'>{snap.currentVersion || '—'}</span>
          </span>
          <span className='version-arrow'>→</span>
          <span className='version-pill new'>
            <span className='k'>{t('最新版本')}</span>
            <span className='v' id='update-latest'>{latestLabel}</span>
          </span>
        </div>

        {/* 错误态用行内色（旧实现同样是 style.color）：.detail 是页面排版类，
            没有语义色工具类可换 */}
        <div className='detail' id='update-state' style={snap.stateError ? { color: 'var(--danger)' } : undefined}>
          {snap.stateText}
        </div>

        {snap.installFailed && snap.readyPath && !selfUpdate && !remote ? (
          <div className='mt-2 flex flex-wrap items-center gap-2'>
            <Button
              type='button'
              size='sm'
              variant='destructive'
              disabled={snap.actionBusy}
              onClick={() => void forceInstallReady()}
            >
              {t('强制退出并安装')}
            </Button>
            <Button
              type='button'
              size='sm'
              variant='outline'
              disabled={snap.actionBusy}
              onClick={() => void openDownloadFolder(snap.readyPath)}
            >
              {t('打开安装包目录')}
            </Button>
          </div>
        ) : null}

        {/* 进度条：旧实现只在 0 < percent < 100 时露出，这里同样条件渲染 */}
        {(snap.phase === 'downloading' || serviceUpdateTask(snap.info)?.phase === 'downloading') && snap.percent > 0 && snap.percent < 100
          ? <Progress value={snap.percent} />
          : null}

        <div className='update-author' id='update-author'>
          <div className='update-author-text'>
            <strong>{t('关于作者')}</strong>
            {owner && repo ? (
              <span>
                {t('本工具由')}{' '}
                <a id='update-author-link' href={owner} data-external={owner} target='_blank' rel='noopener'>
                  {snap.sourceRepository.split('/')[0]}
                </a>{' '}
                {t('个人开发并开源维护，免费使用，也不会收集你的账号数据。如果它帮到了你，欢迎到项目仓库点个 Star 支持一下。')}
              </span>
            ) : (
              <span>{t('Agent2API 一直在更新，是因为有人在背后持续投入。如果它帮到了你，欢迎请作者喝杯咖啡。')}</span>
            )}
          </div>
          <div className='update-author-actions'>
            <Button
              type='button'
              size='sm'
              variant='outline'
              title={t('QQ 群 / Telegram 都在这里')}
              onClick={() => setQqGroupOpen(true)}
            >
              {t('加入交流群')}
            </Button>
            {owner && repo ? (
              <Button
                id='btn-update-favorite'
                type='button'
                size='sm'
                variant='outline'
                data-external={repo}
                title={t('在浏览器中打开项目仓库，点 Star 支持作者')}
              >
                {t('收藏项目')}
              </Button>
            ) : null}
            <Button
              id='btn-update-support'
              type='button'
              size='sm'
              variant='outline'
              onClick={() => setSupportOpen(true)}
            >
              <svg viewBox='0 0 24 24' width='14' height='14' fill='none' stroke='currentColor' strokeWidth='1.8' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
                <path d='M20.8 4.6a5.5 5.5 0 0 0-7.8 0L12 5.7l-1.1-1.1a5.5 5.5 0 0 0-7.8 7.8L12 21l8.8-8.6a5.5 5.5 0 0 0 0-7.8Z' />
              </svg>
              {t('支持作者')}
            </Button>
          </div>
        </div>

        {/* 更新日志：只展示最新一次发布的说明，数据来自「检查更新」的结果
            （与上方「最新版本」同源） */}
        <div className='update-log' id='update-notes'>
          <div className='update-log-head'>
            <span className='update-log-title'>{t('更新日志')}</span>
            <span className='update-log-meta' id='update-log-meta'>{logMeta}</span>
          </div>
          <div className='update-log-body' id='update-log-body'>
            {changelogCard(snap)}
          </div>
        </div>
      </CardContent>
    </Card>
    ) : null}
    {activeTab === 'feedback' ? <FeedbackCard /> : null}
    {settingsOpen ? <UpdateSettingsDialog open onClose={() => setSettingsOpen(false)} /> : null}
    {/* 「加入交流群」：QQ 群号（可复制）+ Telegram 外链 */}
    {qqGroupOpen ? <QqGroupDialog open onClose={() => setQqGroupOpen(false)} /> : null}
    {supportOpen ? <SupportDialog open onClose={() => setSupportOpen(false)} /> : null}
    </>
  )
}

/* ─── 挂载：接管 index.html 里既有的设置分类区块 ─── */

const PANE_SELECTOR = '.settings-pane[data-cat="about"]'

let paneRoot: ReturnType<typeof createRoot> | null = null

/**
 * 把 React root 直接建在 `.settings-pane[data-cat="about"]` 上（不套宿主）。
 *
 * 先清掉骨架里的静态子节点（那一张 `.panel`）：下面的 JSX 会按同样的类名重新渲染它，
 * 留着会与 React 的接管打架。createRoot 不替我们清容器，所以手动 replaceChildren()；
 * 容器自身的 class / data-cat 由 settings-panel.js 管，别动。
 *
 * 节点不在（页面骨架变了）就静默跳过：契约方法照常注册，切到设置页时只是没有这一块
 * 面板，不会把整个设置页带崩。
 */
function mountPanel(): void {
  if (paneRoot) return
  const pane = document.querySelector<HTMLElement>(PANE_SELECTOR)
  if (!pane) return
  pane.replaceChildren()
  paneRoot = createRoot(pane)
  paneRoot.render(<UpdatePanel />)
}

// 首次切到本页时才挂载（见 island-lazy）：隐藏页不在首屏渲染，也不拉数据。
mountOnPage('settings', PANE_SELECTOR, mountPanel)

/* ─── 注册：对外契约 ─────────────────────────── */

declare global {
  interface Window {
    /** 软件更新面板（替换 ui/update-panel.js，四个方法与原实现一致） */
    wbUpdatePanel?: {
      /** settings-panel.js 切到设置页时调用 */
      load(): Promise<void>
      /** 「检查更新」按钮 */
      check(): Promise<UpdateInfo | null>
      /** 首屏读后端缓存回填（不打网络） */
      syncFromCache(): Promise<void>
      /** 弹窗「去更新」/ 定时检查发现新版本后：铺面板并直接开始下载 */
      openAndDownload(info?: UpdateInfo | null): Promise<void>
      /** 外部拿到的检查结果（app.js 的 60 秒轮询、定时任务页「立即执行」）：原样铺进
       *  面板。不请求、不弹窗、不碰导航徽标 —— 那几件事归调用方那条出口 */
      applyStatus(info?: UpdateInfo | null): void
      /** 本文件新增（旧实现里这段在 app.js 的 maybeShowUpdateModal）：内部已含「跳过
       *  版本 / 本会话已弹过 / 人已在设置页」的全部判定，调用方把 checkUpdate /
       *  getUpdateStatus 的结果直接转发进来即可。app.js 的定时轮询（pollUpdateStatus）
       *  若仍走 wbApp.updateUpdateBadge，需要在那边改成转发到这里，否则「取消后再弹
       *  一轮」会失效 */
      showUpdateModal(info?: UpdateInfo | null): void
      /** 切换「关于与更新」内部分段视图 */
      selectTab(tab: AboutTab): void
    }
  }
}

window.wbUpdatePanel = {
  load, check, syncFromCache, openAndDownload, applyStatus,
  showUpdateModal: (info) => showUpdateModal(info, openAndDownload),
  selectTab: setAboutTab,
}
