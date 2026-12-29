/**
 * Agent2API 前端多语言 —— 词典键扫描器。
 *
 * ── 它解决什么问题 ────────────────────────────────────────────
 * 项目采用「中文即键」：`t('账号')` 的键就是简体原文本身。词典是**扁平 JSON**，
 * 每种目标语言一份、按域（domain）拆文件，存在 i18n-src/<locale>/<domain>.json。
 * 这个脚本负责把源码里所有「用户可见中文」扫成键，补齐到各语言 JSON 的骨架里
 * （新键一律写空串 ""，等翻译填），并保证一个键只归一个域、绝不改动已有译文。
 *
 * ── 扫什么 ────────────────────────────────────────────────────
 *   ① 代码里的 `t('...')` / `t("...")` / `wbI18n.t('...')` —— 只认字符串字面量首参；
 *   ② HTML 文件里的 `data-i18n="..."` 及属性族 `data-i18n-title` / `-placeholder`
 *      / `-tip` / `-aria-label` 的**显式值**及内联脚本里同样按 ① 提的 t() 字面量。
 *   ③ 内置原生插件 `plugin/Agent2plugin/plugins/*.json` 的中文 description，
 *      这些已知动态 t(description) 文案归入 common，不能只靠 nonliteral warning。
 * 注：HTML 文件两条提取通道都跑（data-i18n 属性 + 内联脚本 t()），结果合并去重；
 * 喂给代码提取器的是剥掉 HTML 注释后的源码，注释里写的调用示例不会被误采。
 * 模板串、变量传参这类非字面量**不提取**，只在报告里列为 warning 待人工处理
 * （键拿不到，只能人去看那处到底要不要翻译）。
 *
 * ── 域怎么分 ──────────────────────────────────────────────────
 * 文件 → 域 的映射表写在下面（DOMAIN_RULES），按 DOMAIN_ORDER 顺序「先见先得」：
 * 同一个键出现在多个域的文件里时，只归排在前的那个域；已被某个域 JSON 收过的键
 * 保持原域不动（改归属会让既有译文凭空消失）。
 *
 * ── 用法 ──────────────────────────────────────────────────────
 *   node scan.mjs            增量补齐各语言 JSON 骨架
 *   node scan.mjs --check    只体检：按 DOMAIN_ORDER 合并最终非空词典，检查实际使用键、
 *                            真实 {name} 占位符及孤儿键；有效缺译或占位符不一致退出码 1。
 *                            跨域译文冲突、非字面量 t() 和未登记文件只给 warning。
 *
 * 注意：本脚本只「追加」，从不删除 JSON 里的键、也从不改已有值 —— 翻译是人工产物，
 * 任何自动流程都不该把它抹掉。孤儿键（JSON 有、源码扫不到）只在 --check 里报出来，
 * 由人决定是文案改词了还是真该删。
 */

import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const HERE = path.dirname(fileURLToPath(import.meta.url)) // desktop-tauri/i18n
const DESKTOP = path.resolve(HERE, '..') // desktop-tauri
const UI = path.join(DESKTOP, 'ui')
const ISLANDS_SRC = path.join(DESKTOP, 'ui-islands', 'src')
const UI_KIT_SRC = path.join(DESKTOP, 'ui-kit', 'src')
const SHARED_SRC = path.join(DESKTOP, 'ui-shared')
const BUILTIN_PLUGIN_DIR = path.resolve(DESKTOP, '..', 'plugin', 'Agent2plugin', 'plugins')
/**
 * 手机端源码目录（`desktop-tauri/mobile/src`）。
 *
 * 手机端是独立工程（自己的 Vite + React），产物落 `ui/m/` —— 那是压缩后的
 * bundle，键名早被压没了，扫它没有意义。这里扫源码，与 ui-islands 同一口径。
 */
const MOBILE_SRC = path.join(DESKTOP, 'mobile', 'src')
const SRC_DIR = path.join(HERE, 'i18n-src')

/** 目标语言目录（简体不建目录：查不到就回落简体原文，不需要词典） */
const LOCALES = ['en', 'zh-Hant', 'ja', 'ko', 'pt-BR']

/**
 * 域的顺序是**契约的一部分**：manifest.js 按它列域，键去重也按它「先见先得」。
 * 调整顺序会改变某些跨界键的归属，非必要不要动。
 */
const DOMAIN_ORDER = [
  'common', 'login', 'accounts', 'desktop-launch', 'account-settings', 'add-account', 'models', 'routing', 'agent', 'tools', 'settings', 'assistant', 'update',
  'keys', 'proxies', 'docs', 'report', 'checkin', 'tasks', 'logs', 'requests',
  'tables', 'port',
]

/**
 * 文件 → 域 映射。files 是全名精确匹配，prefixes 是文件名前缀匹配。
 * 未命中的文件归入 'common' 并在报告里 warning（提示把新文件登记进来）。
 */
const DOMAIN_RULES = [
  { domain: 'common', files: ['index.html', 'm.html', 'desktop-shell.tsx', 'desktop-titlebar.tsx', 'desktop-tooltip.tsx', 'desktop-tray.ts', 'connection-status.ts', 'connection-banner.tsx', 'ip-blocked-overlay.tsx', 'remote-compat-notice.tsx', 'island-registry.ts', 'island-lazy.ts', 'uikit.tsx', 'advertisements.ts', 'date-range-fields.tsx', 'dialog-segmented.ts', 'provider-icon.ts', 'clipboard.js', 'filter-memory.js', 'app.js', 'confirm-dialog.tsx', 'input.tsx', 'input-control.tsx', 'segmented.tsx', 'index.tsx', 'bootstrap.ts', 'markdown.js', 'icons.js', 'App.tsx', 'main.tsx', 'Shell.tsx', 'NavBar.tsx', 'Icon.tsx', 'ProviderLogo.tsx', 'ui.tsx', 'components.tsx', 'ConnectionBanner.tsx', 'icons.tsx', 'pickers.tsx', 'NavCustomizerSheet.tsx', 'PullToRefresh.tsx', 'AppUpdatePanel.tsx', 'CommunitySheet.tsx', 'i18n.ts', 'client.ts', 'network.ts', 'gateway.ts', 'format.ts', 'providers.ts', 'providerFacts.ts', 'usePolling.ts', 'pwa.ts', 'usePwa.ts', 'appUpdate.ts', 'community.ts', 'servers.ts', 'auth.ts', 'store.ts', 'page-cache.ts', 'routes.ts', 'api.ts', 'api-extras.ts', 'api-features.ts', 'units.ts'] },
  { domain: 'common', files: ['PageAutoRefresh.tsx'], prefixes: ['page-auto-refresh', 'onboarding-'] },
  { domain: 'login', files: ['login.html', 'login-page.tsx', 'remote-login-page.tsx', 'login-entry.tsx', 'panel-captcha.js', 'turnstile-widget.tsx', 'AuthView.tsx'] },
  { domain: 'account-settings', files: ['accounts-settings-dialog.tsx', 'accounts-settings-fields.tsx', 'account-server-permissions.tsx', 'plugin-account-origin-permissions.tsx', 'custom-provider-payload.ts', 'custom-provider-advanced-fields.tsx'] },
  { domain: 'desktop-launch', files: ['plugin-desktop-launch.ts', 'plugin-desktop-launch-dialog.tsx', 'accounts-desktop-launch.tsx', 'accounts-desktop-recovery.tsx'] },
  { domain: 'accounts', files: ['accounts-page.tsx', 'accounts-hidden-notice.tsx', 'HiddenAccountsNotice.tsx', 'accounts-refresh.ts', 'accounts-update.ts', 'AccountsPage.tsx', 'AccountsView.tsx', 'AccountsListBody.tsx', 'useAccountsList.ts', 'AccountSheet.tsx', 'AccountSheets.tsx', 'MobileAccountCaptchaCard.tsx', 'AccountsFilterSheet.tsx', 'accounts-shared.ts', 'accounts-sort.ts', 'accounts-columns.ts', 'accounts-store.ts', 'accounts-panels.tsx', 'accounts-queue-drag.ts', 'accounts-dialogs.tsx', 'accounts-batch-dialog.tsx', 'accounts-batch-refresh.ts', 'accounts-features.ts', 'accounts-index-refresh.ts', 'accounts-limited-snapshot.ts', 'accounts-live-state.ts', 'accounts-realtime.ts', 'accounts-table-row.tsx', 'accounts-zcode-plan.tsx', 'accounts-proxy-form.tsx', 'proxy-system.ts', 'accounts-dialog-limiter.tsx', 'accounts-dialog-usage.tsx', 'accounts-credit-detail.tsx', 'accounts-daily-burn.ts', 'accounts-daily-burn-cell.tsx', 'credit-expiry.ts', 'credential-expiry.ts', 'usage-readings.ts', 'usage-query-settings.ts', 'usage-query-state.ts', 'usage-query-task.ts', 'useAccountUsage.ts', 'accounts-usage.ts', 'accounts-usage-cache.ts', 'accounts-limit-detail.tsx', 'accounts-data.ts', 'accounts-domain.ts', 'accounts-group-settings.tsx', 'usage.ts', 'zcode-plans-modal.tsx', 'balance-query.tsx'], prefixes: ['accounts-list-', 'accounts-group-order', 'accounts-limiter-', 'accounts-usage-', 'accounts-export', 'accounts-authorization'] },
  { domain: 'add-account', files: ['plugin-codearts-enrollment.tsx', 'plugin-desktop-import.tsx', 'plugin-credential-analysis.ts', 'plugin-credential-file.tsx', 'plugin-secret-textarea.tsx', 'plugin-login-interaction.tsx', 'plugin-captcha-busy.ts', 'plugin-captcha-frames.ts', 'qr-svg.ts', 'zcode-captcha-binding.ts', 'MobileCaptcha.tsx', 'MobileCredentialField.tsx', 'MobileInteractionPanel.tsx', 'MobileManagedLogin.tsx', 'MobileSmsLogin.tsx', 'add-dynamic-provider.tsx', 'add-dynamic-batch.ts', 'add-zcode-switch-import.tsx', 'add-custom-provider.tsx', 'custom-provider-ui.js', 'providers.js', 'preset-providers.js', 'web-login.js', 'aliyun-captcha.js', 'zcode-claim.js', 'zcode-captcha-pool.js', 'codearts-welfare.js'], prefixes: ['plugin-login-', 'add-account-', 'add-provider-', 'deep-link-import-'] },
  { domain: 'models', files: ['ModelsPage.tsx', 'ModelsView.tsx', 'ModelFingerprintPanel.tsx', 'ModelFingerprintResultCard.tsx', 'MobileBatchFingerprintSheet.tsx', 'PricingSheet.tsx', 'pricing.ts', 'model-capability.ts', 'model-capability-dialog.tsx', 'model-pricing.ts', 'model-pricing-dialog.tsx', 'provider-pricing-dialog.tsx', 'model-fingerprint.ts', 'model-fingerprint-result.tsx', 'model-fingerprint-store.ts', 'topbar-model-test-capsule.tsx'], prefixes: ['models-', 'model-test-'] },
  { domain: 'routing', files: ['api-routing.ts'], prefixes: ['routing-', 'Routing'] },
  // 「Agent」页：本机 AI 客户端的配置接管（客户端清单 / 配置编辑 / 写入预览）
  { domain: 'agent', files: ['AgentPage.tsx'], prefixes: ['agent-'] },
  // 「工具服务」页：网络搜索 / 视觉分析（服务列表 / 详情 / 上游配置 / 本机接入）
  { domain: 'tools', files: ['ToolsPage.tsx', 'ToolsImageGeneration.tsx'], prefixes: ['tools-'] },
  // 「设置 → 版本信息」面板（桌面端 system-info-pane.tsx 与手机端
  // SystemInfoSheet.tsx 共用同一批文案：版本 / 环境 / 路径 / 开关）。
  // 归 settings 域 —— 它读的就是设置页的分类之一，文案与设置页其它面板同类。
  { domain: 'settings', files: ['plugin-provider-settings.tsx', 'branding.ts', 'units.js', 'SettingsPage.tsx', 'SettingsView.tsx', 'SettingsSheets.tsx', 'UsageScheduleSheet.tsx', 'ForwardingSheets.tsx', 'NotificationSheet.tsx', 'OauthSheet.tsx', 'MorePage.tsx', 'PwaNotice.tsx', 'ServersPage.tsx', 'LoginPage.tsx', 'system-info-pane.tsx', 'SystemInfoSheet.tsx', 'sidebar-layout.js', 'vision-compat.ts', 'prompt-rules.ts'], prefixes: ['settings-', 'desktop-server', 'desktop-connection', 'sidebar-', 'client-identification', 'provider-settings'] },
  // AI 助手（侧边栏「智能」组的一级页 + 设置页「AI 助手」分类）：
  // 对话页、工具集、设置面板三块
  { domain: 'assistant', files: ['AssistantPage.tsx', 'ChatView.tsx', 'AssistantHistory.tsx', 'AssistantModelPicker.tsx', 'assistant.ts', 'assistantTools.ts', 'MarkdownLite.tsx'], prefixes: ['assistant-'] },
  { domain: 'update', files: ['upgrade-panel.js', 'UpdateProxySettings.tsx', 'RequiredUpdateGate.tsx', 'updates.ts', 'updater.ts', 'gateway-updater.ts', 'SettingsUpdatesSection.tsx', 'SettingsMobileUpdateCard.tsx', 'SettingsGatewayUpdateCard.tsx', 'desktop-client-update-card.tsx'], prefixes: ['update-'] },
  { domain: 'keys', files: ['keys-page.tsx', 'KeysPage.tsx', 'KeysView.tsx', 'KeysFilterSheet.tsx', 'KeyUsageLimitCard.tsx', 'model-api-key.ts', 'model-api-key-field.tsx', 'model-api-key-memory.ts', 'use-model-api-keys.ts'], prefixes: ['keys-'] },
  { domain: 'proxies', files: ['ProxiesPage.tsx', 'proxies-page.tsx', 'proxies-columns.ts', 'proxies-state.ts', 'proxies-dialogs.tsx', 'proxy-editor-sheet.tsx', 'proxy-retirement-dialog.tsx', 'proxy-import.ts', 'proxy-batch-editor.tsx', 'proxy-pool-cache.ts', 'sponsor.ts', 'sponsor-card.tsx', 'proxy-sponsor-cards.tsx'] },
  { domain: 'docs', files: ['docs-page.tsx', 'DocsPage.tsx', 'DocsProviderData.ts', 'provider-docs-view.tsx', 'docs-markdown.tsx', 'docs-bundle.ts'], prefixes: ['docs-provider-', 'docs-api-', 'docs-bundle-'] },
  { domain: 'report', files: ['report-page.tsx', 'report-charts.ts', 'ReportPage.tsx', 'HomePage.tsx', 'DashboardView.tsx', 'chart-data.ts', 'chart-labels.tsx', 'chart-tooltips.tsx', 'report-recharts.tsx', 'source-stats.tsx', 'source-inspector-detail.tsx', 'api-key-detail.tsx', 'daily-trend-panel.tsx', 'credit-panel.tsx', 'credit-daily-chart.tsx', 'usage-donuts.tsx', 'activity-panel.tsx', 'cache-panels.tsx', 'overview-panel.tsx', 'rank-panel.tsx', 'usage-data.ts', 'compact-value.tsx', 'use-width.ts', 'report-merge.ts', 'merge-dialog.tsx', 'SourceUsageSection.tsx', 'MobileReportTrend.tsx'] },
  { domain: 'checkin', files: ['checkin.ts', 'zcode.ts', 'api-checkin.ts', 'api-zcode.ts', 'zcode-plans.ts', 'zcode-claim-verification.js', 'claim-verification.ts', 'MobileClaimVerificationNotice.tsx', 'CheckinPage.tsx', 'ZcodeCaptchaPanel.tsx'], prefixes: ['checkin-', 'Checkin'] },
  { domain: 'tasks', files: ['tasks-panel.tsx', 'TasksPage.tsx', 'maintenance.ts', 'scheduled-jobs-page.tsx', 'ScheduledView.tsx', 'ScheduledTaskForm.tsx', 'MobileTaskCaptchaNotice.tsx', 'api-task-plugins.ts'], prefixes: ['maintenance-', 'task-'] },
  { domain: 'logs', files: ['logs.ts', 'LogsPage.tsx'], prefixes: ['logs-'] },
  { domain: 'requests', files: ['RequestsPage.tsx', 'requests-page.tsx', 'requests-page-state.ts', 'request-summary-bar.tsx', 'request-timing-waterfall.tsx', 'request-detail.tsx', 'request-raw-panes.tsx', 'request-hover.tsx', 'request-clear-modal.tsx', 'conversation-preview.js', 'source-filters.tsx', 'request-cells.tsx', 'request-phase.ts', 'request-vision-detail.tsx'] },
  { domain: 'tables', files: ['table-columns.js', 'mobile-columns.js', 'table-col-settings.tsx', 'table-shell.tsx'] },
  { domain: 'port', files: ['port-panel.tsx'] },
  // 提供商插件页（一级菜单）：整页文案都在这一个文件里，量不大（三十来条），
  // 单开一个域会让 i18n-src 多出五份几乎空的 JSON —— 归 common，与它实际
  // 的规模相称。菜单名「提供商插件」在 sidebar-layout.js 里，归 settings 域
  // （侧边栏布局那条规则已经收了它）。
  { domain: 'common', files: ['runtime-capacity.ts', 'runtime-capacity-panel.tsx', 'plugin-artwork-appearance.ts', 'plugin-artwork.tsx', 'plugin-permission-reads.ts', 'plugin-task-settings.tsx', 'plugin-tasks.tsx', 'plugin-task-types.ts', 'plugin-helpers.tsx', 'plugin-managed-task-permissions.tsx', 'plugin-startup.ts', 'plugin-startup-view.tsx', 'plugin-hidden.ts', 'plugins.ts', 'plugin-updater.ts', 'PluginUpdatesSheet.tsx', 'PluginsPage.tsx', 'PluginCards.tsx', 'PluginSettingsSheet.tsx', 'PluginPackSettingsSheet.tsx'], prefixes: ['plugins-'] },
]

/* ─── 文件枚举 ─────────────────────────────── */

/**
 * 排除清单：i18n 基础设施自身与 Service Worker 脚本。它们不是界面文案源，
 * 扫进来只会刷无意义的 warning。
 */
const EXCLUDED = new Set([
  path.join(UI, 'i18n.js'),
  path.join(UI, 'sw.js'),
  path.join(ISLANDS_SRC, 'i18n.ts'),
  path.join(UI_KIT_SRC, 'i18n.ts'),
])

/** ui/ 顶层的经典脚本（不递归：子目录是资产与产物，不是源） */
function uiScripts() {
  return fs.readdirSync(UI, { withFileTypes: true })
    .filter(entry => entry.isFile() && entry.name.endsWith('.js'))
    .map(entry => path.join(UI, entry.name))
    .filter(file => !EXCLUDED.has(file))
}

/** 递归收集 TypeScript 源码；测试、声明文件和测试目录不属于实际界面文案源。 */
function sourceFiles(root) {
  if (!fs.existsSync(root)) return []
  const out = []
  const walk = dir => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name)
      if (entry.isDirectory()) {
        if (entry.name !== '__tests__' && entry.name !== '__mocks__') walk(full)
        continue
      }
      if (!/\.tsx?$/.test(entry.name)) continue
      if (/\.d\.tsx?$/.test(entry.name) || /\.(?:test|spec)\.tsx?$/.test(entry.name)) continue
      out.push(full)
    }
  }
  walk(root)
  return out.filter(file => !EXCLUDED.has(file))
}

/** ui-islands/src 与 ui-shared 全部递归扫描，避免共享文件白名单漏掉新界面。 */
function islandSources() {
  return [...sourceFiles(ISLANDS_SRC), ...sourceFiles(SHARED_SRC)]
}

/** 手机端源码目录在旧检出中可能不存在，此时返回空数组。 */
function mobileSources() {
  return sourceFiles(MOBILE_SRC)
}

function componentSources() {
  return sourceFiles(UI_KIT_SRC)
}

/** 域解析：先精确名、再前缀；都命不中返回 null（调用方归 common + warning） */
function domainOf(file) {
  if (file.startsWith(`${UI_KIT_SRC}${path.sep}`)) return 'common'
  const base = path.basename(file)
  for (const rule of DOMAIN_RULES) {
    if (rule.files && rule.files.includes(base)) return rule.domain
  }
  for (const rule of DOMAIN_RULES) {
    if (rule.prefixes && rule.prefixes.some(prefix => base.startsWith(prefix))) return rule.domain
  }
  return null
}

/* ─── 文本处理小工具 ───────────────────────── */

/** 解开 JS 字符串字面量里的转义（\n / \t / \uXXXX / \u{...} / 引号等） */
function unescapeJs(raw) {
  return raw.replace(
    /\\(?:u\{([0-9a-fA-F]+)\}|u([0-9a-fA-F]{4})|x([0-9a-fA-F]{2})|([\s\S]))/g,
    (_match, code, u4, x2, ch) => {
      if (code) return String.fromCodePoint(parseInt(code, 16))
      if (u4) return String.fromCharCode(parseInt(u4, 16))
      if (x2) return String.fromCharCode(parseInt(x2, 16))
      switch (ch) {
        case 'n': return '\n'
        case 't': return '\t'
        case 'r': return '\r'
        case 'b': return '\b'
        case 'f': return '\f'
        case 'v': return '\v'
        case '0': return '\0'
        default: return ch // \' \" \\ \/ 等一律还原成字符本身
      }
    },
  )
}

/** 解开 HTML 属性值里的实体（只处理常见的几个，够 HTML 手写文案用） */
function unescapeHtml(raw) {
  return raw.replace(/&(#x?[0-9a-fA-F]+|amp|lt|gt|quot|apos|#39);/g, (match, entity) => {
    if (entity === 'amp') return '&'
    if (entity === 'lt') return '<'
    if (entity === 'gt') return '>'
    if (entity === 'quot') return '"'
    if (entity === 'apos' || entity === '#39') return "'"
    if (entity[0] === '#') {
      const code = entity[1] === 'x' || entity[1] === 'X'
        ? parseInt(entity.slice(2), 16)
        : parseInt(entity.slice(1), 10)
      return Number.isFinite(code) ? String.fromCodePoint(code) : match
    }
    return match
  })
}

/* ─── 提取 ─────────────────────────────────── */

/** 代码文件：t('...') / wbI18n.t('...') 的字符串字面量首参；非字面量列为 warning */
function extractFromCode(source, file, warnings) {
  const keys = []
  const patterns = [
    // 带 wbI18n. 前缀的调用（显式点名，不受上下文限制）
    /wbI18n\s*\.\s*t\s*\(\s*(['"])((?:\\.|(?!\1)[^\\\n])*)\1/g,
    // 裸 t(...)：前面不能是标识符/点号，避免命中 `split(`、`x.t(` 这类
    /(?<![\w$.])t\s*\(\s*(['"])((?:\\.|(?!\1)[^\\\n])*)\1/g,
  ]
  for (const re of patterns) {
    for (const match of source.matchAll(re)) {
      const key = unescapeJs(match[2])
      if (key) keys.push(key)
    }
  }
  // 非字面量传参：模板串 `t(`共 ${n} 个`)`、变量 `t(label)` 等 —— 提不到键，报出来。
  // 首参要求以标识符 / 反引号 / 括号 / 中文开头：这样注释里写的 `t()` 空调用不会被误报。
  const loose = /(?<![\w$.])(?:wbI18n\s*\.\s*)?t\s*\(\s*(?=[A-Za-z_$`(\u4e00-\u9fff])/g
  for (const match of source.matchAll(loose)) {
    const line = source.slice(0, match.index).split('\n').length
    warnings.push(`${path.relative(DESKTOP, file)}:${line} 非字面量 t(...) 首参（模板串 / 变量），键未提取，需人工处理`)
  }
  return keys
}

/** HTML 文件：data-i18n* 的显式值（先剥掉 HTML 注释，注释里的样例不算；内联脚本的 t() 由 extractFromCode 另行提取） */
function extractFromHtml(source, file, warnings) {
  const keys = []
  const clean = source.replace(/<!--[\s\S]*?-->/g, '')
  // 同时覆盖 data-i18n 与属性族 data-i18n-title / -placeholder / -tip / -aria-label
  const re = /\bdata-i18n(?:-[a-z-]+)?\s*=\s*"([^"]*)"/g
  for (const match of clean.matchAll(re)) {
    const key = unescapeHtml(match[1]).trim()
    if (key) keys.push(key)
  }
  // 裸 data-i18n（无值）在运行时会拿 textContent 当键，静态扫不全 —— 提示补显式值
  const bare = /\bdata-i18n(?:-[a-z-]+)?(?=[\s>/])/g
  for (const match of clean.matchAll(bare)) {
    const line = clean.slice(0, match.index).split('\n').length
    warnings.push(`${path.relative(DESKTOP, file)}:${line} 裸 data-i18n（无显式值），运行时才拿 textContent 当键，建议补上显式值`)
  }
  return keys
}

/** 内置原生插件 description 由运行时动态 t(description) 翻译，显式提取其中文键。 */
function builtinPluginDescriptions(warnings) {
  if (!fs.existsSync(BUILTIN_PLUGIN_DIR)) return []
  const keys = []
  const entries = fs.readdirSync(BUILTIN_PLUGIN_DIR, { withFileTypes: true })
    .filter(entry => entry.isFile() && entry.name.endsWith('.json'))
    .sort((a, b) => a.name.localeCompare(b.name))
  for (const entry of entries) {
    const file = path.join(BUILTIN_PLUGIN_DIR, entry.name)
    let manifest
    try {
      manifest = JSON.parse(fs.readFileSync(file, 'utf8'))
    } catch {
      warnings.push(`${path.relative(DESKTOP, file)} 不是合法 JSON，未提取插件 description`)
      continue
    }
    const description = manifest?.description
    if (typeof description === 'string' && /[\u3400-\u9fff]/.test(description)) keys.push(description)
  }
  return keys
}

/** 汇总扫描结果：{ domain: Set<key> } + warnings */
function scan() {
  const perDomain = new Map(DOMAIN_ORDER.map(domain => [domain, new Set()]))
  const warnings = []
  const files = [
    ...uiScripts(),
    path.join(UI, 'index.html'),
    path.join(UI, 'login.html'),
    // 手机端入口页（`/m` 直接命中它）。它的文案是 data-i18n 与内联 t()，
    // 与 index.html 同一套提取通道。
    path.join(UI, 'm.html'),
    ...islandSources(),
    ...componentSources(),
    ...mobileSources(),
  ]

  for (const file of new Set(files)) {
    if (!fs.existsSync(file)) continue
    const base = path.basename(file)
    let domain = domainOf(file)
    if (!domain) {
      domain = 'common'
      warnings.push(`${path.relative(DESKTOP, file)} 未登记域归属，已暂归 common（请在 scan.mjs 的 DOMAIN_RULES 里登记）`)
    }
    const source = fs.readFileSync(file, 'utf8')
    // HTML 文件两条通道都跑：data-i18n 属性 + 内联脚本里的 t()/wbI18n.t() 字面量。
    // 代码提取器喂剥掉 HTML 注释的源码（与 extractFromHtml 内部一致），注释里的示例不会被误采；
    // 结果直接拼接，交给 Set 去重。
    const keys = base.endsWith('.html')
      ? [
        ...extractFromHtml(source, file, warnings),
        ...extractFromCode(source.replace(/<!--[\s\S]*?-->/g, ''), file, warnings),
      ]
      : extractFromCode(source, file, warnings)
    for (const key of keys) perDomain.get(domain).add(key)
  }
  for (const key of builtinPluginDescriptions(warnings)) perDomain.get('common').add(key)
  return { perDomain, warnings }
}

/* ─── 键归属（全局去重） ───────────────────── */

/** 读现有 i18n-src：返回 { owner: Map<key, domain>, json: Map<`${locale}/${domain}`, object> } */
function readExisting() {
  const owner = new Map()
  const json = new Map()
  for (const locale of LOCALES) {
    const dir = path.join(SRC_DIR, locale)
    if (!fs.existsSync(dir)) continue
    for (const entry of fs.readdirSync(dir).filter(name => name.endsWith('.json'))) {
      const domain = entry.slice(0, -'.json'.length)
      let data = {}
      try {
        data = JSON.parse(fs.readFileSync(path.join(dir, entry), 'utf8'))
      } catch {
        // 坏 JSON 不静默吞：报错退出会让扫描无法进行，这里回落到空对象并提示
        process.stderr.write(`[scan] 警告：${locale}/${entry} 不是合法 JSON，按空对象处理\n`)
        data = {}
      }
      json.set(`${locale}/${domain}`, data)
      // 归属只在「域顺序」内先见先得；已有 JSON 的键优先保住原域
      for (const key of Object.keys(data)) {
        if (!owner.has(key)) owner.set(key, domain)
      }
    }
  }
  return { owner, json }
}

/**
 * 把扫到的键按「已有归属优先，其余按域顺序先见先得」定下最终归属。
 * 返回 { assigned: Map<domain, string[]>, unowned: Map<key, domain> }
 */
function assign(perDomain, owner) {
  const assigned = new Map()
  const takenByNew = new Map() // 本次新分配的键 → 域，用于同批内去重
  for (const domain of DOMAIN_ORDER) {
    const keys = []
    for (const key of perDomain.get(domain)) {
      const existing = owner.get(key)
      if (existing) {
        if (existing === domain) keys.push(key) // 已在这个域，保持
        continue // 已属别的域：不重复写
      }
      if (takenByNew.has(key)) continue // 同批别的域先拿了
      takenByNew.set(key, domain)
      keys.push(key)
    }
    assigned.set(domain, keys)
  }
  return { assigned, takenByNew }
}

/* ─── 排序与小工具 ─────────────────────────── */

/** 按 Unicode 码点排序（本项目键都是 BMP 中文，等价于字符串默认排序，这里显式写出避免歧义） */
function sortKeys(keys) {
  return [...keys].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))
}

function writeJson(file, object) {
  const ordered = {}
  for (const key of sortKeys(Object.keys(object))) ordered[key] = object[key]
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.writeFileSync(file, `${JSON.stringify(ordered, null, 2)}\n`, 'utf8')
}

/* ─── 主流程 ───────────────────────────────── */

const ONLY_DOMAIN = process.argv.find(arg => arg.startsWith('--domain='))?.slice('--domain='.length)
if (ONLY_DOMAIN && !DOMAIN_ORDER.includes(ONLY_DOMAIN)) throw new Error(`Unknown i18n domain: ${ONLY_DOMAIN}`)
const ACTIVE_DOMAINS = ONLY_DOMAIN ? [ONLY_DOMAIN] : DOMAIN_ORDER

function runScan() {
  const { perDomain, warnings } = scan()
  const { owner, json } = readExisting()
  const { assigned } = assign(perDomain, owner)

  let totalAdded = 0
  for (const domain of ACTIVE_DOMAINS) {
    const keys = assigned.get(domain)
    if (keys.length === 0) continue
    for (const locale of LOCALES) {
      const mapKey = `${locale}/${domain}`
      const data = { ...(json.get(mapKey) || {}) }
      let added = 0
      for (const key of keys) {
        if (!Object.prototype.hasOwnProperty.call(data, key)) {
          data[key] = ''
          added += 1
        }
      }
      if (added > 0 || !json.has(mapKey)) {
        writeJson(path.join(SRC_DIR, locale, `${domain}.json`), data)
        totalAdded += added
      }
    }
  }

  // 报告
  process.stdout.write('\n[scan] 各域键数：\n')
  let total = 0
  for (const domain of DOMAIN_ORDER) {
    const keys = assigned.get(domain)
    if (keys.length === 0) continue
    total += keys.length
    process.stdout.write(`  ${domain.padEnd(12)} ${String(keys.length).padStart(4)}\n`)
  }
  process.stdout.write(`  ${'合计'.padEnd(12)} ${String(total).padStart(4)}\n`)
  process.stdout.write(`[scan] 本次新增键 ${totalAdded} 条（× ${LOCALES.length} 语言）\n`)
  if (warnings.length > 0) {
    process.stdout.write(`\n[scan] warning（${warnings.length} 条，需人工处理）：\n`)
    for (const warning of warnings) process.stdout.write(`  - ${warning}\n`)
  } else {
    process.stdout.write('[scan] 无 warning\n')
  }
}

function hasTranslation(value) {
  return typeof value === 'string' && value.length > 0
}

/** #one/#other 是词典专用复数变体；源码和有效缺译检查始终使用基键。 */
function dictionaryBaseKey(key) {
  return key.replace(/#(?:one|other)$/, '')
}

/** 某一语言在任一源域登记过的键，不考虑译文是否为空。 */
function registeredKeys(json, locale) {
  const keys = new Set()
  for (const domain of DOMAIN_ORDER) {
    for (const key of Object.keys(json.get(`${locale}/${domain}`) || {})) keys.add(key)
  }
  return keys
}

/** 与 build.mjs 一致：按 DOMAIN_ORDER 合并，空值跳过，后面的非空译文覆盖前面的。 */
function mergedDictionary(json, locale) {
  const merged = new Map()
  for (const domain of DOMAIN_ORDER) {
    const data = json.get(`${locale}/${domain}`) || {}
    for (const [key, value] of Object.entries(data)) {
      if (hasTranslation(value)) merged.set(key, value)
    }
  }
  return merged
}

/** 真实插值是 {name}；{{类别_xxxxxxxx}} 这类双大括号只是展示示例，不参与替换。 */
function placeholders(text) {
  const names = new Set()
  for (const match of String(text).matchAll(/(?<!\{)\{(\w+)\}(?!\})/g)) names.add(match[1])
  return sortKeys(names)
}

function placeholderMismatches(json) {
  const issues = []
  for (const locale of LOCALES) {
    for (const domain of DOMAIN_ORDER) {
      const data = json.get(`${locale}/${domain}`) || {}
      for (const [key, value] of Object.entries(data)) {
        if (!hasTranslation(value)) continue
        const expected = placeholders(dictionaryBaseKey(key))
        const actual = placeholders(value)
        if (expected.join(',') !== actual.join(',')) issues.push({ locale, domain, key, expected, actual })
      }
    }
  }
  return issues
}

/** 同一中文键的跨域译文冲突只提示；最终采用哪个值仍由 DOMAIN_ORDER 决定。 */
function translationConflictWarnings(json) {
  const result = []
  for (const locale of LOCALES) {
    const byKey = new Map()
    for (const domain of DOMAIN_ORDER) {
      const data = json.get(`${locale}/${domain}`) || {}
      for (const [key, value] of Object.entries(data)) {
        if (!hasTranslation(value)) continue
        if (!byKey.has(key)) byKey.set(key, [])
        byKey.get(key).push({ domain, value })
      }
    }
    for (const [key, entries] of byKey) {
      if (new Set(entries.map(entry => entry.value)).size < 2) continue
      const variants = entries.map(entry => `${entry.domain}=${JSON.stringify(entry.value)}`).join('；')
      const winner = entries[entries.length - 1]
      result.push(`${locale} ${JSON.stringify(key)} 跨域非空译文冲突：${variants}；按 DOMAIN_ORDER 最终采用 ${winner.domain}（仅 warning，不因此失败）`)
    }
  }
  return result
}

function runCheck() {
  const { perDomain, warnings } = scan()
  const { json } = readExisting()

  // 必须取 perDomain 的全集：assigned 会省掉已由其他域持有的键，造成误判孤儿和漏检。
  const allScanned = new Set()
  for (const keys of perDomain.values()) for (const key of keys) allScanned.add(key)

  warnings.push(...translationConflictWarnings(json))
  const placeholderIssues = placeholderMismatches(json)
  // build.mjs 从所有语言的源键取并集后生成 zh-Hant，不要求繁体 JSON 逐键占位。
  const buildRegistered = new Set()
  for (const locale of LOCALES) {
    for (const key of registeredKeys(json, locale)) buildRegistered.add(key)
  }
  let invalidTotal = 0
  process.stdout.write('\n[check] 全量实际扫描键 × 按 DOMAIN_ORDER 合并的最终非空词典：\n')
  for (const locale of LOCALES) {
    const registered = locale === 'zh-Hant' ? buildRegistered : registeredKeys(json, locale)
    const merged = mergedDictionary(json, locale)
    const invalid = sortKeys(allScanned).filter(key => locale === 'zh-Hant'
      ? !registered.has(key)
      : !merged.has(key))
    // #one/#other 是可选增强：基键仍按自身译文检查，但绝不要求同名变体存在。
    const unregistered = invalid.filter(key => !registered.has(key)).length
    const empty = locale === 'zh-Hant' ? 0 : invalid.length - unregistered
    invalidTotal += invalid.length
    process.stdout.write(`  ${locale.padEnd(8)} 实际键 ${allScanned.size}，无效 ${invalid.length}（未登记 ${unregistered}，最终为空 ${empty}）\n`)
    for (const key of invalid) {
      const reason = locale === 'zh-Hant' || !registered.has(key) ? '未登记' : '最终为空'
      process.stdout.write(`      ${reason}: ${key}\n`)
    }
  }
  process.stdout.write('  注：zh-Hant 由 OpenCC 自动生成，只要求实际键已在任一语言的任一源域登记；非字面量 t() 无法完整静态提取，请结合 warning 人工核对。\n')

  // 孤儿键：JSON 有、全量扫描扫不到；动态 t() 无法完整静态解析，需结合 warning 人工判断。
  const orphans = []
  for (const locale of LOCALES) {
    for (const domain of ACTIVE_DOMAINS) {
      const data = json.get(`${locale}/${domain}`)
      if (!data) continue
      for (const key of Object.keys(data)) {
        // 复数变体不需要在源码出现；其基键被扫描到就不算孤儿。
        if (!allScanned.has(dictionaryBaseKey(key))) orphans.push(`${locale}/${domain}: ${key}`)
      }
    }
  }
  if (orphans.length > 0) {
    const limit = 40
    process.stdout.write(`\n[check] 孤儿键（JSON 有、源码扫不到）${orphans.length} 条，仅列前 ${Math.min(limit, orphans.length)} 条：\n`)
    for (const orphan of orphans.slice(0, limit)) process.stdout.write(`  - ${orphan}\n`)
    if (orphans.length > limit) process.stdout.write(`  … 其余 ${orphans.length - limit} 条省略；动态 t() 键需结合 warning 人工判断\n`)
  }

  if (placeholderIssues.length > 0) {
    process.stdout.write(`\n[check] 真实 {name} 占位符不一致 ${placeholderIssues.length} 条（已忽略 {{...}} 示例）：\n`)
    for (const issue of placeholderIssues) {
      process.stdout.write(`  - ${issue.locale}/${issue.domain}: ${issue.key}\n`)
      process.stdout.write(`      键: [${issue.expected.join(', ')}]；译文: [${issue.actual.join(', ')}]\n`)
    }
  }

  if (warnings.length > 0) {
    process.stdout.write(`\n[check] warning（${warnings.length} 条，不因此失败）：\n`)
    for (const warning of warnings) process.stdout.write(`  - ${warning}\n`)
  }

  const failureTotal = invalidTotal + placeholderIssues.length
  if (failureTotal > 0) {
    process.stdout.write(`\n[check] 失败：扫描键有效缺译/未登记 ${invalidTotal} 条，占位符不一致 ${placeholderIssues.length} 条\n`)
    process.exitCode = 1
  } else {
    process.stdout.write('\n[check] 通过：扫描到的键均有有效译文（zh-Hant 仅需登记），真实占位符一致\n')
  }
}

// 只在「直接 node scan.mjs」时跑主流程：被 build.mjs import 时不能顺手扫一遍
const invokedDirectly = process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url
if (invokedDirectly) {
  if (process.argv.includes('--check')) runCheck()
  else runScan()
}

// 供 build.mjs 复用同一份语言 / 域顺序契约
export { LOCALES, DOMAIN_ORDER }
