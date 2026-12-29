import { CATEGORIES, shared, type DebugModeLevel } from '../settings-model'
import { INITIAL_PRIVACY, type PrivacyState } from '../settings-privacy-model'
import { INITIAL_SANITIZE, type SanitizeState } from '../settings-sanitize-model'
import { type GatewayBlocks } from '../settings-model'

/* ─── 快照类型 ─────────────────────────────── */

/** 三态：首屏「检测中…」、读到、读不到（三者对应的界面与旧实现逐一对齐） */
export type LoadStatus = 'loading' | 'ready' | 'unavailable'

/**
 * 忙碌归属：决定这一次操作期间哪些控件禁用（旧实现是各面板自己置 disabled，
 * 这里收成一处状态）。null = 空闲。
 */
export type BusyScope =
  | 'app'
  | 'lan'
  | 'retention'
  | 'retry'
  | 'codes'
  | 'timeouts'
  | 'streamKeepalive'
  | 'queue'
  | 'imageCompress'
  | 'captchaPool'
  | 'routing'
  | 'debug'
  | 'sanitize'
  | 'privacy'
  | 'developerRoleCompat'
  | 'reasoningCollapse'
  | 'clineHeaders'
  | 'cors'
  | 'quotaApi'
  | 'prompt'
  | 'modelsDev'
  | 'modelsDevRefresh'
  | 'export'
  | 'import'
  | 'dbExport'
  | 'dbImport'
  | null

/**
 * 启动与托盘。unavailable 时开关**仍可拨**（照旧实现：拨了直接发全量 patch，
 * 保存成功即回到 ready），只把徽章与状态行换成提示。
 *
 * 局域网访问的字段随同一份设置读写；`lanIp` / `port` / `adminRegistered` 是
 * 展示与流程用的**旁路信息**，各自独立查询、各自失败各自保持旧值（都是
 * 「锦上添花」的读数，查询失败不该拖垮设置本身）。
 */
export type AppState = {
  status: LoadStatus
  closeToTray: boolean
  autostart: boolean
  /** 局域网访问：监听 0.0.0.0（改动随「应用重启」生效） */
  lanAccess: boolean
  /** 局域网访问开启时是否同时托管网页管理面板 */
  lanPanel: boolean
  /** 轻量模式：关窗销毁界面进程（释放 WebView2 内存），托盘按需重建 */
  lightweightMode: boolean
  hardwareAcceleration: boolean
  floatIslandEnabled: boolean
  floatIslandLaunchOnly: boolean
  showTrayIcon: boolean
  hideDockWhenMinimized: boolean
  /** 本机在局域网里的 IP（查不到为 null，地址展示退化为占位符） */
  lanIp: string | null
  /** 网关端口（0 = 还没查到），拼局域网地址用 */
  port: number
  /** 面板管理员是否已注册（null = 还没查过；流程里会再查一次拿最新值） */
  adminRegistered: boolean | null
}

/** 数值面板：values 为 null 时（loading / unavailable）各输入框保持禁用 */
export type NumericState = { status: LoadStatus; values: Record<string, number> | null }

/** 数据保留面板：五项天数 / 条数上限 + 是否记录逐条请求日志明细 */
export type RetentionState = NumericState & { requestLogEnabled: boolean }

/**
 * 账号路由（策略 + 会话粘性）：两档都是受控枚举，读不到时档位回落后端默认
 * （order / auto，由视图侧按合法值表兜底）。
 */
export type RoutingState = {
  status: LoadStatus
  strategy: string
  sticky: string
  /** 失败退避：转发失败的账号休息一会儿再回来（后端默认开） */
  failoverBackoff: boolean
  /** 限流垫底：还有额度时被 429 的账号排到队尾（后端默认开） */
  sink: boolean
  /** 熔断开关：连续失败到阈值后打开（后端默认关） */
  breakerEnabled: boolean
}

export type DebugState = {
  status: LoadStatus
  mode: DebugModeLevel
  /** 兼容既有布尔判断：`mode !== 'off'` */
  on: boolean
  /** 已保存条数 / 上限；后端没给可用的数时为 null（文案里那一句整个不出现） */
  count: number | null
  limit: number | null
}

/** 开发者角色兼容开关 */
export type DeveloperRoleCompatState = { status: LoadStatus; on: boolean }

/** 第三方模型回答完自动折叠过程开关 */
export type ReasoningCollapseState = { status: LoadStatus; on: boolean }

/** 下游流式心跳保活（SSE 注释帧 / WebSocket Ping） */
export type StreamKeepaliveState = {
  status: LoadStatus
  enabled: boolean
  seconds: number
  min: number
  max: number
  saveError: string
}

/**
 * 会话图片压缩：一个开关 + 三项参数。`values` 为 null（loading / unavailable）
 * 时三个输入框保持禁用；`enabled` 在读到之前按关显示（与 developerRoleCompat
 * 同款降级口径）。
 */
export type ImageCompressState = {
  status: LoadStatus
  enabled: boolean
  values: Record<string, number> | null
}

/** Cline 伪装头：三份表（默认 / 覆盖 / 生效）都来自后端，界面据此渲染与判断改动 */
export type ClineHeadersState = {
  status: LoadStatus
  defaults: Record<string, string>
  overrides: Record<string, string>
  effective: Record<string, string>
}

/** 网关面（/v1/*）跨域访问开关 */
export type CorsState = { status: LoadStatus; on: boolean }

/**
 * models.dev 模型元数据：开关 + 「这份数据是什么时候的、有多少条」。
 *
 * `source` 三档与后端同字面量（`builtin` / `cache` / `network`），文案映射在
 * 视图层；未知值原样回显（后端将来加了档位，界面不会显示成空白）。
 */
export type ModelsDevPanelState = {
  status: LoadStatus
  enabled: boolean
  source: string
  updatedAt: number
  count: number
}

export type PromptState = {
  status: LoadStatus
  mode: string
  file: string
  /** **生效正文**（`passthrough` 下是空串）：界面直接编辑这一段 */
  text: string
  /** 后端给的来源：'file' | 'builtin' | 'inline' | ''（文案在视图层映射） */
  source: string
  lines: number
  fileError: string
  degradeActive: boolean
  degradeUntilText: string
  /** **按提供商**的覆盖（只含已单独配置的家，后端已按 id 排好序） */
  providers: ProviderPromptState[]
  /** **网关自带提示词**的逐家开关：只含被明确拨过的家（键缺失 = 默认装） */
  gateway: Record<string, boolean>
  /** **网关自带提示词的正文覆盖**：只含改过的家与段（缺的段 = 官方原文） */
  gatewayText: Record<string, GatewayBlocks>
  /** 可配置的家（下拉用）：注册表全量，含网关自带提示词的说明、规模与正文模板 */
  options: ProviderPromptOption[]
}

/** 单一提供商的提示词覆盖（字段与全局那份同构，同一套渲染逻辑） */
export type ProviderPromptState = {
  id: string
  mode: string
  file: string
  /** **生效正文**（同上；`passthrough` 下是空串） */
  text: string
  source: string
  lines: number
  fileError: string
  /** 这一家的**网关自带提示词**是否装上（缺省 true；只有带 `gatewayNote` 的家有意义） */
  gateway: boolean
  /** 是否配过模式 / 文件 / 正文；只有网关开关覆盖时，客户端提示词仍跟随全局。 */
  configured: boolean
}

/**
 * 可配置的家。
 *
 * `gatewayNote` 非空 = 这家有网关提示词装配；手动添加或已有覆盖时显示其开关。
 * `gatewayChars` 是那段装配的字符数（只读子行的「约 N 字符」；0 / 缺失不显示）。
 * `gatewayBlocks` 是那段装配的**正文模板**（三段，Environment 段带占位符）：
 * 编辑器拿它当初始值，也是「恢复官方原文」的目标 —— 资源坏了时是 null，
 * 此时界面不提供编辑入口（免得用户拿一份空文本把官方原文清掉）。
 */
export type ProviderPromptOption = {
  id: string
  label: string
  gatewayNote: string
  gatewayChars: number
  gatewayBlocks: GatewayBlocks | null
}

export type StorageState = {
  status: LoadStatus
  /** 库能不能打开（false = 「数据库不可用」徽章）；与 status 的「读不到」不同 */
  available: boolean
  file: string
  bytes: number
  /** null 表示后端未提供可用读数。 */
  accounts: number | null
  logs: number | null
  requests: number | null
  dailyDays: number | null
  downstreamRaw: number | null
  upstreamRaw: number | null
}

/** 导入失败明细（只列前 3 条，more 表示还有更多） */
export type IoFailure = { failed: number; detail: string; more: boolean } | null

export type SettingsSnapshot = {
  /** 当前分类（左侧导航与右侧面板的显隐都由它派生） */
  category: string
  /** 每次 showCategory 递增：视图据此把内容栏滚回顶部（旧实现是命令式写 scrollTop） */
  scrollReset: number
  busy: BusyScope
  app: AppState
  unitsChinese: boolean
  retention: RetentionState
  retry: NumericState
  /** 「指定错误码直接换号」名单；retry.status 为 unavailable 时是 null */
  retryCodes: number[] | null
  timeouts: NumericState
  streamKeepalive: StreamKeepaliveState
  queue: NumericState
  /** 会话图片压缩：开关 + 三项参数（长边 / 质量 / 阈值） */
  imageCompress: ImageCompressState
  captchaPool: NumericState
  /** 账号路由：策略 + 会话粘性（「路由」分类） */
  routing: RoutingState
  debug: DebugState
  sanitize: SanitizeState
  privacy: PrivacyState
  developerRoleCompat: DeveloperRoleCompatState
  reasoningCollapse: ReasoningCollapseState
  clineHeaders: ClineHeadersState
  cors: CorsState
  quotaApi: CorsState
  prompt: PromptState
  storage: StorageState
  /**
   * 面板账户（设置页「账户」分类）。
   *
   * `registered = false` 表示这台机器还没注册管理员 —— 此时面板不需要登录，
   * 界面照常可用，只是没有「改密码」可改。`username` 只用于展示。
   */
  account: {
    status: 'loading' | 'ready' | 'unavailable'
    registered: boolean
    username: string
    /** 改密码弹窗（非空 = 开着；busy 时按钮转圈，error 非空显示红字） */
    password: { busy: boolean; error: string } | null
    /** 改管理员账号弹窗（非空 = 开着；busy 时按钮转圈，error 非空显示红字） */
    usernameDialog: { busy: boolean; error: string } | null
  }
  /**
   * models.dev 模型元数据（能力位与逐模型思考档位）。
   *
   * 与 `captcha` 的三态不同，这里多两项**读数**（来源与生成时刻、条数）：
   * 这个开关的价值全在「那份元数据是什么时候的、有多少条」，只给一个布尔值
   * 等于把功能做成一个不知道有没有生效的按钮。
   */
  modelsDev: ModelsDevPanelState
  ioFailure: IoFailure
  /** 保留期改小的确认框正文（非空即开着）；确认 / 取消都收口到 resolveRetentionConfirm */
  retentionConfirm: { head: string } | null
  /**
   * 整库备份 / 恢复（「数据」分类）：`dbIncludeLogs` 是导出复选框的当前值；
   * `dbBackupConfirm` 非空 = 恢复确认弹窗开着（记录的是确认时要执行的参数集）。
   */
  dbIncludeLogs: boolean
  dbExportConfirm: boolean
  dbBackupConfirm: { includeLogs: boolean } | null
  /**
   * 整库恢复返回的密钥警告原文（`DatabaseImportResult.warning`；null = 没有警告）。
   *
   * 存进快照而不是只弹 toast：这条警告决定导入后的账号能不能解开（密钥不匹配时
   * 账号列表是空的），必须**常驻**在面板里等用户看到 —— toast 只亮 3.5 秒（app.js），
   * 错过就再没有第二次提示。生命周期与 ioFailure 同约定：只反映最近一次恢复，
   * 下一次恢复开始时清掉。
   */
  dbWarning: string | null
  /**
   * 整库恢复的进度 / 结果（非空 = 那个**不可关闭**的弹窗开着）。
   *
   * 恢复是替换语义、中途不能停，所以弹窗没有关闭按钮：进行中不给关，
   * 完成 / 失败后只给一个「知道了」。进度由后端给（见 `db::backup` 的
   * `RestoreProgress`），前端每 500ms 拉一次。
   */
  dbRestore: DbRestoreProgress | null
  /** 局域网访问的确认框（非空即开着）；确认 / 取消都收口到 resolveLanConfirm */
  lanConfirm: LanConfirm
  /** 局域网开启流程的注册步（非空 = 弹窗切到注册表单） */
  lanRegister: LanRegister
  /** 面板登录整块：仅网页端渲染 */
  panelLogin: boolean
}

/**
 * 局域网访问确认框的内容。`mode` 决定确认后的动作（enable 还要看注册状态，
 * 可能接注册步）；`panel` 是「网页面板」子开关的目标值（mode 为 panel 时）。
 */
export type LanConfirm = { mode: 'enable' | 'disable' | 'panel'; panel: boolean } | null

/** 整库恢复的进度与结果（弹窗读它） */
export type DbRestoreProgress = {
  /** 正在跑（此时弹窗不给关） */
  active: boolean
  /** 成功收口 */
  done: boolean
  /** 失败收口 */
  failed: boolean
  /** 当前阶段的可读文案（后端给，前端只显示） */
  phase: string
  /** 大致百分比（只增不减） */
  percent: number
  /** 失败原因（`failed` 时才有） */
  error: string
  /** 恢复了多少张表（`done` 时才有） */
  tables: number
  /** 替换前自动备份的文件名（`done` 时才有） */
  safetyBackup: string
  /** 密钥指纹不匹配的警告原文（`done` 时可能有） */
  warning: string
  reencryptedSecrets: number
  localKeysPreserved: boolean
  startedAt: number
  finishedAt: number
}

/** 注册步的状态：busy 时按钮转圈，error 非空时红字显示在表单里 */
export type LanRegister = { busy: boolean; error: string } | null

/** 是否网页端（桌面壳的面板跟着应用走，没有「登录面板」的概念） */
export function readPanelLogin(): boolean {
  return shared().workbuddyDesktop?.platform === 'web'
}

/** 首屏值：各面板都是「检测中…」，与静态骨架逐字一致 */
export const INITIAL: SettingsSnapshot = {
  // 初值取第一个分类：restoreCategory / load 会把 localStorage 里的偏好盖上来
  category: CATEGORIES[0].id,
  scrollReset: 0,
  busy: null,
  app: {
    status: 'loading',
    closeToTray: false,
    autostart: false,
    lanAccess: false,
    lanPanel: false,
    lightweightMode: false,
    hardwareAcceleration: true,
    floatIslandEnabled: false,
    floatIslandLaunchOnly: false,
    showTrayIcon: true,
    hideDockWhenMinimized: false,
    lanIp: null,
    port: 0,
    adminRegistered: null,
  },
  unitsChinese: true,
  retention: { status: 'loading', values: null, requestLogEnabled: true },
  retry: { status: 'loading', values: null },
  retryCodes: null,
  timeouts: { status: 'loading', values: null },
  streamKeepalive: { status: 'loading', enabled: true, seconds: 15, min: 1, max: 300, saveError: '' },
  queue: { status: 'loading', values: null },
  imageCompress: { status: 'loading', enabled: true, values: null },
  captchaPool: { status: 'loading', values: null },
  routing: { status: 'loading', strategy: 'order', sticky: 'auto', failoverBackoff: true, sink: true, breakerEnabled: false },
  debug: { status: 'loading', mode: 'off', on: false, count: null, limit: null },
  sanitize: INITIAL_SANITIZE,
  privacy: INITIAL_PRIVACY,
  developerRoleCompat: { status: 'loading', on: false },
  reasoningCollapse: { status: 'loading', on: false },
  clineHeaders: { status: 'loading', defaults: {}, overrides: {}, effective: {} },
  cors: { status: 'loading', on: false },
  quotaApi: { status: 'loading', on: false },
  prompt: {
    status: 'loading',
    mode: 'passthrough',
    file: '',
    text: '',
    source: '',
    lines: 0,
    fileError: '',
    degradeActive: false,
    degradeUntilText: '',
    providers: [],
    gateway: {},
    gatewayText: {},
    options: [],
  },
  storage: {
    status: 'loading',
    available: true,
    file: '',
    bytes: 0,
    accounts: null,
    logs: null,
    requests: null,
    dailyDays: null,
    downstreamRaw: null,
    upstreamRaw: null,
  },
  account: { status: 'loading', registered: false, username: '', password: null, usernameDialog: null },
  modelsDev: { status: 'loading', enabled: true, source: '', updatedAt: 0, count: 0 },
  ioFailure: null,
  retentionConfirm: null,
  // 整库备份：默认包含日志与调试报文（完整备份）；恢复确认弹窗默认关闭
  dbIncludeLogs: true,
  dbExportConfirm: false,
  dbBackupConfirm: null,
  dbWarning: null,
  dbRestore: null,
  lanConfirm: null,
  lanRegister: null,
  panelLogin: false,
}

