import { t } from '../i18n'
import type { AboutTab } from './about-tab-state'
import { hasServerSettings, target } from './desktop-connection'
import { CATEGORIES, shared } from './settings-model'
import type { SettingsSnapshot } from './settings-state'

export type SettingsSearchContext = {
  snap: SettingsSnapshot
  adminPanels: Set<string>
}

export type SettingsSearchEntry = {
  id: string
  category: string
  title: string
  summary: string
  keywords: string
  /** 定位到具体控件或卡片的 CSS 选择器；优先滚到其所在的卡片 */
  selector?: string
  /** 按卡片标题兜底定位（无固定 id 的卡片） */
  heading?: string
  /** 跳转到「关于与更新」时自动切换对应的分段 */
  aboutTab?: AboutTab
  /** 跳转到「插件」页并自动打开对应提供商所属插件的详情弹窗（空串仅打开插件页） */
  pluginProvider?: string
  /** 是否在当前运行环境可见；省略表示始终可见 */
  visible?: (ctx: SettingsSearchContext) => boolean
}

export type SettingsSearchMatch = {
  entry: SettingsSearchEntry
  categoryLabel: string
  categoryIcon: string
  score: number
}

export type SettingsSearchGroup = {
  category: string
  label: string
  icon: string
  items: SettingsSearchMatch[]
}

const supportsGraphicsDesktop = (): boolean => {
  const platform = shared().workbuddyDesktop?.platform
  return (platform === 'linux' || platform === 'windows') && !target()
}

/**
 * 设置页内建搜索索引。
 *
 * 覆盖所有 13 个分类里的每一张卡片和常用子项，附带中英文同义词，
 * 让用户搜「登出」「暗黑」「汇率」「托盘」「抓包」这类日常说法也能直达。
 * 展示文案全部走 t()，在 6 种语言下都能按当前界面语言搜到。
 */
export const SETTINGS_SEARCH_ENTRIES: SettingsSearchEntry[] = [
  // ── 服务器（仅桌面端）──
  {
    id: 'server-current',
    category: 'server',
    title: t('当前连接'),
    summary: t('查看当前连接的本机或远端服务器，测试连接、退出远端登录或切回本机'),
    keywords: '服务器 远端 断开 退出登录 登出 切回本机 测试连接 remote server logout disconnect local',
    heading: t('当前连接'),
    visible: () => hasServerSettings(),
  },
  {
    id: 'server-list',
    category: 'server',
    title: t('服务器列表'),
    summary: t('添加、切换、编辑或删除 NAS、Docker 及其他主机上的 Agent2API 服务器'),
    keywords: '添加服务器 切换服务器 远端 nas docker remote server list',
    heading: t('服务器列表'),
    visible: () => hasServerSettings(),
  },
  {
    id: 'server-prefs',
    category: 'server',
    title: t('启动与连接偏好'),
    summary: t('设置启动时是否自动连接上次使用的服务器，以及是否记住远端登录状态'),
    keywords: '自动连接 记住登录 远端会话 启动偏好 startup auto connect remember session',
    heading: t('启动与连接偏好'),
    visible: () => hasServerSettings(),
  },

  // ── 账户 ──
  {
    id: 'account-admin',
    category: 'account',
    title: t('管理员账号'),
    summary: t('查看或修改管理员账号名、修改登录密码，或查看忘记密码后的重置说明'),
    keywords: '管理员 账号 用户名 修改账号 修改用户名 改名 修改密码 改密码 忘记密码 重置管理员 admin username rename password reset',
    selector: '#account-username',
    heading: t('管理员账号'),
  },
  {
    id: 'account-panel-logout',
    category: 'account',
    title: t('面板登录'),
    summary: t('退出当前浏览器的管理员登录会话，不影响其他已登录设备'),
    keywords: '退出登录 登出 注销 会话 切换账号 面板登录 logout sign out session',
    selector: '#panel-login-section',
    heading: t('面板登录'),
    visible: ctx => ctx.snap.panelLogin,
  },
  {
    id: 'account-captcha',
    category: 'account',
    title: t('机器人校验'),
    summary: t('配置桌面端与网页端登录注册的人机验证（ALTCHA 本地验证 / Cloudflare Turnstile）'),
    keywords: '验证码 人机验证 机器人 防爆破 altcha turnstile cloudflare captcha',
    heading: t('机器人校验'),
  },
  {
    id: 'account-ip-blacklist',
    category: 'account',
    title: t('IP 黑名单与防爆破'),
    summary: t('连续登录失败自动封禁来源 IP（支持递增封禁、拦截范围与手动封禁/解封）'),
    keywords: 'ip 黑名单 防爆破 封禁 解封 防火墙 fail2ban brute force blacklist ban unban',
    selector: '#ip-blacklist-section',
    heading: t('IP 黑名单与防爆破'),
  },
  {
    id: 'account-oauth',
    category: 'account',
    title: t('第三方登录 (OAuth)'),
    summary: t('配置 Google / GitHub / OIDC 第三方登录白名单与绑定管理员账号'),
    keywords: 'oauth oidc openid sso google github authentik authelia keycloak 第三方登录 单点登录 谷歌 绑定 白名单 回调',
    heading: t('第三方登录 (OAuth)'),
  },

  // ── 通知 ──
  {
    id: 'notifications-events',
    category: 'notifications',
    title: t('通知事件'),
    summary: t('选择需要推送的系统通知事件（登录提醒、异常告警、账号失效等）'),
    keywords: '通知 提醒 告警 推送 事件 登录通知 账号失效 notification alert event',
    heading: t('通知事件'),
  },
  {
    id: 'notifications-webhook',
    category: 'notifications',
    title: 'Webhook (JSON)',
    summary: t('通过自定义 Webhook 回调地址发送 JSON 通知'),
    keywords: 'webhook 回调 推送 飞书 钉钉 企业微信 json 通知',
    heading: 'Webhook (JSON)',
  },
  {
    id: 'notifications-telegram',
    category: 'notifications',
    title: 'Telegram',
    summary: t('通过 Telegram Bot 机器人推送通知消息'),
    keywords: 'telegram tg 电报 机器人 bot chat id 推送 通知',
    heading: 'Telegram',
  },
  {
    id: 'notifications-bark',
    category: 'notifications',
    title: 'Bark',
    summary: t('通过 Bark 服务向 iOS 设备推送通知'),
    keywords: 'bark ios 苹果 手机 推送 通知',
    heading: 'Bark',
  },

  // ── 通用 ──
  {
    id: 'general-tray',
    category: 'general',
    title: t('启动与托盘'),
    summary: t('关闭窗口时最小化到系统托盘、轻量模式释放内存与开机自动启动'),
    keywords: '托盘 最小化 关闭窗口 后台 轻量模式 内存 开机自启 自动启动 tray autostart startup lightweight',
    selector: '#settings-close-to-tray',
    heading: t('启动与托盘'),
    visible: ctx => !ctx.snap.panelLogin,
  },
  {
    id: 'general-account-login',
    category: 'general',
    title: t('AI 账号授权方式'),
    summary: t('添加提供商账号使用系统浏览器登录时，是否自动拉起默认浏览器'),
    keywords: '账号登录 浏览器 自动打开 授权链接 复制链接 提供商登录 browser oauth login',
    selector: '#settings-login-no-auto-open',
    heading: t('AI 账号授权方式'),
  },
  {
    id: 'general-onboarding',
    category: 'general',
    title: t('新手引导'),
    summary: t('重新播放界面功能悬浮导览，或重新打开首次启动设置向导'),
    keywords: '新手引导 新手教程 导览 向导 首次启动 onboarding tutorial tour wizard guide',
    heading: t('新手引导'),
  },

  // ── 显示 ──
  {
    id: 'display-theme',
    category: 'display',
    title: t('显示模式'),
    summary: t('切换跟随系统、浅色或深色界面主题'),
    keywords: '主题 深色 浅色 暗黑 夜间 护眼 外观 配色 颜色 theme dark light system appearance',
    heading: t('显示模式'),
  },
  {
    id: 'display-zoom',
    category: 'display',
    title: t('界面缩放'),
    summary: t('调整整个界面的缩放比例（80%–130%）'),
    keywords: '缩放 字体大小 放大 缩小 比例 清晰度 zoom scale font',
    selector: '#settings-zoom',
    heading: t('界面缩放'),
    visible: ctx => !ctx.snap.panelLogin,
  },
  {
    id: 'display-graphics',
    category: 'display',
    title: t('界面渲染'),
    summary: t('开启或关闭桌面端硬件加速（遇到黑屏、白屏或卡顿时切换兼容模式）'),
    keywords: '硬件加速 gpu 渲染 黑屏 白屏 兼容模式 卡顿 rdp windows webview2 linux hardware acceleration webkit',
    selector: '#settings-hardware-acceleration',
    heading: t('界面渲染'),
    visible: supportsGraphicsDesktop,
  },
  {
    id: 'display-language',
    category: 'display',
    title: t('语言设置'),
    summary: t('切换软件界面显示语言或跟随系统语言'),
    keywords: '语言 简体中文 繁体 英文 日语 韩语 多语言 language locale i18n english',
    selector: '#settings-language',
    heading: t('语言设置'),
  },
  {
    id: 'display-units',
    category: 'display',
    title: t('计量单位'),
    summary: t('切换中文单位（亿 / 万）、计价货币（美元 / 人民币）与刷新汇率'),
    keywords: '单位 中文 万 亿 计价货币 美元 人民币 汇率 usd cny currency fx rate money',
    selector: '#settings-chinese-units',
    heading: t('计量单位'),
  },
  {
    id: 'display-branding',
    category: 'display',
    title: t('品牌设置'),
    summary: t('自定义网站和应用界面中显示的品牌名称与 Logo'),
    keywords: '品牌 名称 logo 图标 标题 站点名 自定义 branding icon title',
    heading: t('品牌设置'),
  },
  {
    id: 'display-account-list',
    category: 'display',
    title: t('账号列表'),
    summary: t('控制积分合计口径，以及将账号名隐藏为星号方便截屏'),
    keywords: '隐藏账号名 打码 星号 掩码 截屏 隐私 积分合计 筛选 mask hide',
    selector: '#settings-names-hidden',
    heading: t('账号列表'),
  },
  {
    id: 'display-sidebar',
    category: 'display',
    title: t('侧边栏菜单'),
    summary: t('自定义左侧导航菜单的显示隐藏、排序与分组名称'),
    keywords: '侧边栏 导航 菜单 排序 分组 隐藏 重命名 sidebar menu navigation',
    heading: t('侧边栏菜单'),
  },

  // ── 网关 ──
  {
    id: 'gateway-network-access',
    category: 'gateway',
    title: t('网络访问'),
    summary: t('允许局域网或其他设备访问本机网关，以及是否同时开放网页管理面板'),
    keywords: '局域网 远程访问 0.0.0.0 开放面板 其他设备 手机访问 lan network access panel',
    selector: '#settings-lan-access',
    heading: t('网络访问'),
    visible: ctx => !ctx.snap.panelLogin && !target(),
  },
  {
    id: 'gateway-client-id',
    category: 'gateway',
    title: t('客户端识别'),
    summary: t('配置请求头识别规则，区分 Claude Code、Cursor、Codex 等来源客户端'),
    keywords: '客户端识别 来源声明 user-agent 请求头 规则 claude cursor codex client identification',
    heading: t('客户端识别'),
  },
  {
    id: 'gateway-usage-schedule',
    category: 'gateway',
    title: t('余额自动查询调度'),
    summary: t('配置调用后快速补查、空闲账号自动降频、已禁用账号策略与同出口防风控错峰'),
    keywords: '余额 额度 查询 调度 降频 错峰 补查 空闲 禁用 风控 usage query schedule throttle stagger',
    selector: '#settings-usage-schedule',
    heading: t('余额自动查询调度'),
  },
  {
    id: 'gateway-queue',
    category: 'gateway',
    title: t('排队等待'),
    summary: t('设置上游模型繁忙时的排队等待次数与每次等待秒数'),
    keywords: '排队 等待 503 繁忙 队列 重试 queue wait',
    selector: '#settings-queue-max-waits',
    heading: t('排队等待'),
  },
  {
    id: 'gateway-timeout',
    category: 'gateway',
    title: t('请求超时'),
    summary: t('配置连接超时、等待响应超时、流式响应空闲超时与非流式响应超时'),
    keywords: '超时 连接超时 响应超时 流式 空闲 断流 timeout connect headers stream body',
    selector: '#settings-timeout-connect',
    heading: t('请求超时'),
  },
  {
    id: 'gateway-stream-keepalive',
    category: 'gateway',
    title: t('心跳保活'),
    summary: t('配置下游 SSE 注释心跳与 WebSocket Ping 间隔，避免长连接被代理空闲断开'),
    keywords: '心跳 保活 断连 空闲超时 sse websocket ping keepalive heartbeat cloudflare nginx',
    selector: '#settings-stream-keepalive',
    heading: t('心跳保活'),
  },
  {
    id: 'gateway-image-compress',
    category: 'gateway',
    title: t('图片压缩'),
    summary: t('转发前压缩对话中内嵌的大图，配置长边像素上限、质量与体积阈值'),
    keywords: '图片 压缩 视觉 大图 像素 质量 阈值 jpeg image compress',
    selector: '#settings-image-compress',
    heading: t('图片压缩'),
  },
  {
    id: 'gateway-models-dev',
    category: 'gateway',
    title: t('models.dev 模型元数据'),
    summary: t('联网同步 models.dev 补齐上游未声明的模型能力、上下文与思考档位'),
    keywords: 'models.dev 模型元数据 模型能力 上下文 思考档位 metadata',
    selector: '#settings-modelsdev',
    heading: t('models.dev 模型元数据'),
  },
  {
    id: 'gateway-web-tools',
    category: 'gateway',
    title: t('网页工具调用'),
    summary: t('为支持的网页模型开启或关闭工具调用模拟'),
    keywords: '网页 工具调用 函数调用 function calling tool web emulation',
    heading: t('网页工具调用'),
  },
  {
    id: 'gateway-safeguards',
    category: 'gateway',
    title: t('Claude Code 自动模式安全检查'),
    summary: t('为 Claude Code Auto mode 开启服务器端安全检查并指定审核模型与超时'),
    keywords: 'claude code auto mode safeguards safeguard_results 自动模式 安全检查 分类器 审核模型 协议错误 classifier',
    selector: '#settings-safeguards-enabled',
    heading: t('Claude Code 自动模式安全检查'),
  },
  {
    id: 'gateway-role-compat',
    category: 'gateway',
    title: t('开发者角色兼容'),
    summary: t('转发前将 developer 角色消息转换为 system，兼容部分 OpenAI 兼容上游'),
    keywords: 'developer system 角色 兼容 openai role compat',
    selector: '#settings-developer-role-compat',
    heading: t('开发者角色兼容'),
  },
  {
    id: 'gateway-reasoning-collapse',
    category: 'gateway',
    title: t('第三方模型回答完自动折叠过程'),
    summary: t('为 Codex 响应补齐阶段标记，回答完成后自动折叠推理与命令过程'),
    keywords: '折叠 思考 推理 过程 codex reasoning collapse',
    selector: '#settings-reasoning-collapse',
    heading: t('第三方模型回答完自动折叠过程'),
  },
  {
    id: 'gateway-prompt',
    category: 'gateway',
    title: t('系统提示词'),
    summary: t('按客户端规则设置系统提示词的透传、覆盖、追加或前置注入'),
    keywords: '系统提示词 prompt system 注入 覆盖 追加 透传 规则',
    heading: t('系统提示词'),
  },
  {
    id: 'gateway-debug',
    category: 'gateway',
    title: t('调试模式'),
    summary: t('保存上游原始请求与响应报文，便于排查转发与协议问题'),
    keywords: '调试 抓包 原始报文 请求头 请求体 响应体 debug raw log',
    selector: '#settings-debug-mode',
    heading: t('调试模式'),
  },

  // ── 插件（跨页快捷跳转）──
  {
    id: 'providers-panel',
    category: 'plugins',
    pluginProvider: '',
    title: t('插件与提供商设置'),
    summary: t('前往「插件」页管理各提供商插件的专属参数、官方 CLI 环境与维护任务'),
    keywords: '提供商 插件 专属设置 同步 agy cli antigravity officeace 探测 provider plugin settings',
  },
  {
    id: 'providers-captcha-pool',
    category: 'plugins',
    pluginProvider: 'zcode',
    title: t('验证码令牌池'),
    summary: t('前往 ZCode 插件详情配置验证码令牌池参数'),
    keywords: '验证码 令牌池 zcode captcha pool',
    visible: ctx => ctx.adminPanels.has('captcha_pool'),
  },
  {
    id: 'providers-cline-headers',
    category: 'plugins',
    pluginProvider: 'cline-free',
    title: t('Cline 伪装头'),
    summary: t('前往 Cline 插件详情自定义发往上游的默认与附加请求头'),
    keywords: 'cline 伪装头 请求头 header',
    visible: ctx => ctx.adminPanels.has('upstream_headers'),
  },

  // ── 安全 ──
  {
    id: 'security-ip-whitelist',
    category: 'security',
    title: t('全局 IP 白名单'),
    summary: t('仅允许指定 IP 或 CIDR 网段访问管理面板或网关 API，支持本机豁免与环境变量应急解锁'),
    keywords: 'ip 白名单 cidr 网段 放行 限制 访问控制 防火墙 whitelist allowlist',
    selector: '#ip-whitelist-section',
    heading: t('全局 IP 白名单'),
  },
  {
    id: 'security-api-key-management',
    category: 'security',
    title: t('管理接口访问控制'),
    summary: t('控制在启用管理员登录后是否允许不受限 API Key 访问普通管理接口'),
    keywords: 'api key 管理接口 权限 管理员会话 allowApiKeyManagement 访问控制',
    selector: '#api-key-management-section',
    heading: t('管理接口访问控制'),
  },
  {
    id: 'security-privacy',
    category: 'security',
    title: t('隐私脱敏'),
    summary: t('请求离开本机前自动遮罩、提醒或拦截密钥、个人信息与保密词，并支持响应还原'),
    keywords: '隐私 脱敏 敏感信息 密钥 遮罩 拦截 占位符 还原 保密词 白名单 privacy mask secret pii',
    selector: '#settings-privacy-enabled',
    heading: t('隐私脱敏'),
  },
  {
    id: 'security-sanitize',
    category: 'security',
    title: t('关键词替换'),
    summary: t('按自定义词表替换或删除出站请求中的指定文本与请求头'),
    keywords: '关键词 替换 屏蔽 指纹 词表 请求头 过滤 sanitize blacklist filter',
    selector: '#settings-sanitize',
    heading: t('关键词替换'),
  },
  {
    id: 'security-cors',
    category: 'security',
    title: t('网关跨域访问（CORS）'),
    summary: t('允许浏览器里的网页跨来源直接调用网关接口（/v1/*）'),
    keywords: '跨域 cors 浏览器 跨来源 origin header',
    selector: '#settings-cors',
    heading: t('网关跨域访问（CORS）'),
  },
  {
    id: 'security-quota-api',
    category: 'security',
    title: t('额度快照只读接口'),
    summary: t('允许持有有效网关 API Key 的外部客户端只读查询本地缓存的提供商剩余额度（GET /v1/quota）'),
    keywords: '额度 快照 配额 quota /v1/quota 只读 余额',
    selector: '#settings-quota-api',
    heading: t('额度快照只读接口'),
  },

  // ── 数据 ──
  {
    id: 'data-cloud-sync',
    category: 'data',
    title: t('云同步'),
    summary: t('通过 WebDAV 或 S3 兼容存储跨设备加密同步账号与配置'),
    keywords: '云同步 webdav s3 r2 oss 换机 跨设备 同步 加密 cloud sync',
    heading: t('云同步'),
  },
  {
    id: 'data-backup',
    category: 'data',
    title: t('整库备份 / 恢复'),
    summary: t('导出密码加密的 .a2ab 整库备份，或从备份文件跨机恢复全部数据'),
    keywords: '备份 恢复 整库 迁移 数据库 a2ab sql 加密 backup restore',
    selector: '#btn-settings-db-export',
    heading: t('整库备份 / 恢复'),
  },
  {
    id: 'data-account-io',
    category: 'data',
    title: t('账号导入 / 导出'),
    summary: t('将提供商账号与自定义提供商导出为 JSON，或从文件批量导入'),
    keywords: '导出账号 导入账号 json 凭证 迁移 export import accounts',
    selector: '#btn-settings-export',
    heading: t('账号导入 / 导出'),
  },
  {
    id: 'data-retention',
    category: 'data',
    title: t('数据保留'),
    summary: t('设置事件日志、请求记录、报表与调试报文的保留天数和条数上限'),
    keywords: '数据保留 日志 保留天数 条数 清理 历史 空间 关闭请求日志 停止记录 请求明细 省盘 写入 ssd nas retention cleanup requestLogEnabled',
    selector: '#settings-retention-log',
    heading: t('数据保留'),
  },
  {
    id: 'data-storage',
    category: 'data',
    title: t('数据存储'),
    summary: t('查看数据库文件路径、磁盘占用大小与各表记录数'),
    keywords: '数据库 路径 位置 大小 磁盘 占用 sqlite storage db path size',
    selector: '#storage-db-path',
    heading: t('数据存储'),
  },

  // ── 版本信息 ──
  {
    id: 'system-info',
    category: 'system',
    title: t('版本信息'),
    summary: t('查看并一键复制软件版本、运行环境、路径、开关状态与关键计数'),
    keywords: '版本信息 运行环境 诊断 复制 路径 系统信息 version info diagnostic env',
    heading: t('版本信息'),
  },

  // ── 关于与更新 ──
  {
    id: 'about-client-update',
    category: 'about',
    aboutTab: 'client',
    title: t('桌面客户端'),
    summary: t('检查并更新当前桌面客户端版本、切换 beta 通道与查看更新日志'),
    keywords: '桌面客户端 客户端更新 升级 版本 beta 预发布 desktop client update upgrade',
    selector: '#desktop-client-update-card',
    heading: t('桌面客户端'),
    visible: () => Boolean(target()),
  },
  {
    id: 'about-update',
    category: 'about',
    aboutTab: 'server',
    title: target() ? t('远端服务器') : t('软件更新'),
    summary: t('检查新版本、更新桌面客户端或远端服务端、配置更新通道与代理或加入交流群'),
    keywords: '关于 更新 升级 检查更新 自动更新 beta 预发布 代理 下载 客户端 服务端 远端版本 远端服务器更新 交流群 qq群 telegram 开源仓库 github 手机端 移动端 官网 官方网站 二维码 扫码 android ios app star update upgrade about client server website mobile',
    selector: '#update-panel-card',
    heading: target() ? t('远端服务器') : t('软件更新'),
  },
  {
    id: 'about-feedback',
    category: 'about',
    aboutTab: 'feedback',
    title: t('反馈与需求'),
    summary: t('前往 GitHub 提交问题反馈、功能建议或申请新提供商与模型支持'),
    keywords: '反馈 bug 报错 建议 需求 issue github 申请提供商 申请模型 feedback',
    selector: '#settings-feedback-card',
    heading: t('反馈与需求'),
  },
]

export function splitSearchTokens(raw: string): string[] {
  return raw
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean)
}

function scoreEntry(
  entry: SettingsSearchEntry,
  categoryLabel: string,
  tokens: string[],
  rawLower: string,
): number {
  const title = entry.title.toLowerCase()
  const summary = entry.summary.toLowerCase()
  const keywords = entry.keywords.toLowerCase()
  const cat = categoryLabel.toLowerCase()
  const haystack = `${title} ${cat} ${keywords} ${summary}`

  for (const token of tokens) {
    if (!haystack.includes(token)) return 0
  }

  let score = 10
  if (title === rawLower) score += 100
  else if (title.startsWith(rawLower)) score += 60
  else if (title.includes(rawLower)) score += 40

  for (const token of tokens) {
    if (title.includes(token)) score += 20
    else if (keywords.includes(token)) score += 12
    else if (cat.includes(token)) score += 8
    else if (summary.includes(token)) score += 5
  }
  return score
}

/**
 * 补充扫描已渲染出来的动态卡片（主要是「提供商」页里各插件声明的卡片，
 * 以及未来新增但尚未登记进索引的卡片），确保插件专属设置也能被搜到。
 */
function collectDynamicEntries(
  panesRoot: HTMLElement | null,
  existing: SettingsSearchEntry[],
): SettingsSearchEntry[] {
  if (!panesRoot) return []
  const known = new Set(existing.map(item => `${item.category}::${(item.heading || item.title).trim().toLowerCase()}`))
  const dynamic: SettingsSearchEntry[] = []

  const panes = panesRoot.querySelectorAll<HTMLElement>('.settings-pane[data-cat]')
  panes.forEach(pane => {
    const category = pane.dataset.cat
    if (!category) return
    const cards = pane.querySelectorAll<HTMLElement>('section.panel, [data-slot="card"]')
    cards.forEach((card, idx) => {
      const head = card.querySelector<HTMLElement>('[data-slot="card-title"], .panel-head h2, h2, h3')
      const title = head?.textContent?.trim() || ''
      if (!title) return
      const key = `${category}::${title.toLowerCase()}`
      if (known.has(key)) return
      known.add(key)

      const labels = Array.from(card.querySelectorAll<HTMLElement>('label, .hint, [data-slot="item-title"]'))
        .map(el => el.textContent?.trim() || '')
        .filter(Boolean)
        .slice(0, 6)
      dynamic.push({
        id: `dyn-${category}-${idx}-${title}`,
        category,
        title,
        summary: labels[0] || '',
        keywords: labels.join(' '),
        heading: title,
      })
    })
  })
  return dynamic
}

export function searchSettings(
  query: string,
  ctx: SettingsSearchContext,
  panesRoot: HTMLElement | null,
): SettingsSearchGroup[] {
  const tokens = splitSearchTokens(query)
  if (!tokens.length) return []
  const rawLower = query.trim().toLowerCase()

  const categoryMap = new Map<string, { label: string; icon: string; order: number }>()
  CATEGORIES.forEach((cat, order) => {
    categoryMap.set(cat.id, { label: cat.label, icon: cat.icon, order })
  })
  categoryMap.set('plugins', { label: t('插件'), icon: 'plugins', order: CATEGORIES.length + 1 })

  const base = SETTINGS_SEARCH_ENTRIES.filter(entry => {
    if (!categoryMap.has(entry.category)) return false
    return entry.visible ? entry.visible(ctx) : true
  })
  const all = [...base, ...collectDynamicEntries(panesRoot, base)]

  const groups = new Map<string, SettingsSearchGroup>()
  for (const entry of all) {
    const meta = categoryMap.get(entry.category)
    if (!meta) continue
    const score = scoreEntry(entry, meta.label, tokens, rawLower)
    if (score <= 0) continue

    let group = groups.get(entry.category)
    if (!group) {
      group = { category: entry.category, label: meta.label, icon: meta.icon, items: [] }
      groups.set(entry.category, group)
    }
    group.items.push({ entry, categoryLabel: meta.label, categoryIcon: meta.icon, score })
  }

  return Array.from(groups.values())
    .map(group => ({
      ...group,
      items: group.items.sort((a, b) => b.score - a.score),
    }))
    .sort((a, b) => {
      const topDiff = (b.items[0]?.score ?? 0) - (a.items[0]?.score ?? 0)
      if (topDiff !== 0) return topDiff
      return (categoryMap.get(a.category)?.order ?? 99) - (categoryMap.get(b.category)?.order ?? 99)
    })
}
