//! 配置的**对外契约**：默认值、键名常量、各设置的形状与取值范围。
//!
//! ── 为什么单独一层 ──────────────────────────────────────────
//! 这些名字同时是**三处的契约**：`config.json`（现在是 `kv` 表的键）、
//! HTTP API 的响应体、以及前端 `config.X` 的读法。它们必须只有一处定义 ——
//! 读侧与写侧各写一遍字符串，任一处拼错都不报错，只会静默地读到默认值。
//! 抽成独立文件后「配置一共有哪些键、各自什么范围」一眼可见，
//! 而 `mod.rs` 只留「怎么读写」。
//!
//! ── 键名为什么一字不改（camelCase 保留）─────────────────────
//! 改造前它们是 `config.json` 的顶层键；进 `kv` 表后**仍然用原名**，
//! 不改成 snake_case：这些名字同时是 HTTP API 契约（`GET /api/config` 的
//! 响应体、前端 `config.X` 的读法），改名会让前端、账号迁移、模型规则三处
//! 同时受影响。数据库里的键名与 JSON 键一一对应，排障时能直接把库里的值
//! 贴进配置文件比对（约定见 `db::schema` 模块头）。
//! 另一面：这些键**绝不能与 `db::schema::RESERVED_KV_KEYS` 相撞** ——
//! 撞名的后果是配置写入把别人的状态删掉（论证见那里）。
//!
//! ── 两类常量 ────────────────────────────────────────────────
//!   - **键名**（`KEY_*`）：读写两侧共用的字符串；
//!   - **边界**（`DEFAULT_*` / `*_MIN_*` / `*_MAX_*`）：读侧回落与写侧校验
//!     共用同一份数字，避免「接口拒绝 60 而手改库接受它」这种两套口径。

use std::collections::BTreeMap;
use std::sync::Arc;

/// 默认模型：客户端未指定模型时使用（对应 Node 版 `--default-model` 默认值）
pub const DEFAULT_MODEL: &str = "auto";
/// 计费接口默认语言（对应 Node 版 `--locale` 默认值）
pub const DEFAULT_LOCALE: &str = "zh-CN";

// ─── 保留期设置的键名与边界（config.json 里的字段名**就是契约**）─────
// 命名风格与既有字段（apiKey / locale / lastRequestModel / autoCheckin）一致：
// camelCase。这里把键名提成常量，是因为**读侧与写侧必须用同一个字符串** ——
// 任一处手写拼错都不会报错，只会静默地读到默认值。

/// 事件日志（统一库的 `logs` 表）保留天数
pub const KEY_LOG_RETENTION_DAYS: &str = "logRetentionDays";
/// 请求日志（统一库的 `requests` 表）保留天数。
///
/// 为什么不是旧版的 `requestRetentionDays`：那个键在「全量保留」时期
/// （`4a0e104`）退役过，老库 / 旧 config.json 里残留的值是**旧默认**（30 天）。
/// 恢复这项设置时默认改成了 99999 天 —— 沿用旧键会让那些残留值悄悄生效，
/// 升级后的第一次记账就把老日志裁掉。换新键让它从新默认起步；旧键残留
/// 不被读取、也无害（与全量保留时期的口径一致）。
pub const KEY_REQUEST_RETENTION_DAYS: &str = "requestLogRetentionDays";
/// 按天聚合（统一库的 `request_daily` 表）保留天数（改名理由同上）
pub const KEY_DAILY_RETENTION_DAYS: &str = "dailyAggregateRetentionDays";
pub const KEY_LOG_RETENTION_COUNT: &str = "logRetentionCount";
pub const KEY_REQUEST_RETENTION_COUNT: &str = "requestLogRetentionCount";
/// 是否记录逐条请求日志明细（`requests` / `request_raw`）。
///
/// 默认开启（兼容旧配置）。关闭后不再写入在途行、终态明细和下游正文，
/// 显著降低老旧 NAS / 小盘 / 极高并发场景的磁盘写入，同时保留按天聚合报表、
/// 账号限流计数和网关 Key 用量统计。
pub const KEY_REQUEST_LOG_ENABLED: &str = "requestLogEnabled";

/// 事件日志的保存目录（config.json 键）。
///
/// 值是**绝对路径**；缺省 / 空串 / 相对路径（读侧视为写坏）都回落配置目录 ——
/// 两类数据各一个键，互不约束（可以搬到同一个目录，文件名不冲突）。
pub const KEY_LOG_DIR: &str = "logDir";
/// 请求日志（明细 + 按天聚合）的保存目录（config.json 键），语义同 `KEY_LOG_DIR`
pub const KEY_REQUEST_STATS_DIR: &str = "requestStatsDir";
/// 调试模式原始报文的保存目录（config.json 键），语义同 `KEY_LOG_DIR`
pub const KEY_DEBUG_DIR: &str = "debugDir";

/// 「软件更新」的出网线路（config.json 键，**缺省 = 直连**）。
///
/// 值是归一后的代理配置对象（与账号代理同一形状：`{source:'clash',
/// listenerUid}` / `{source:'custom',…}`），null / 缺省都表示直连。
/// 检查更新与下载安装包共用它（`core::update::client` 的出口候选），
/// 定时检查任务同一条路 —— 所以改完不用重启，下一次检查就生效。
/// 归一与解析都复用账号代理那两份实现（`normalize_account_proxy` /
/// `resolve_account_proxy`），这里只存取。
pub const KEY_UPDATE_PROXY: &str = "updateProxy";

/// 「关注 beta 版更新」开关（config.json 键，缺省关）。
///
/// 与 `updateStable` 共同筛选 Release，当前安装版本不改变关注范围。
/// beta 版本号必须与 tag 的语义化版本一致，否则无法判断更新先后。
pub const KEY_UPDATE_BETA: &str = "updateBeta";

/// 调试模式开关（config.json 键）。
///
/// 支持三档：
/// - `off`（或布尔 `false`）：关闭，不保存原始报文；
/// - `errors_only`（字符串 `"errors_only"`）：仅记录真实错误尝试的原始请求与响应，
///   正常成功请求不产生调试原文；
/// - `all`（或布尔 `true`）：全部开启，沿用既有调试模式记录全部上下游原始报文。
pub const KEY_DEBUG_MODE: &str = "debugMode";

/// 调试模式三档枚举：关闭 / 仅错误 / 全部。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebugMode {
    #[default]
    Off,
    ErrorsOnly,
    All,
}

impl DebugMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::ErrorsOnly => "errors_only",
            Self::All => "all",
        }
    }

    /// 是否启用了任意一种调试采集（`errors_only` 或 `all`）。
    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// 是否处于「仅错误」档。
    pub const fn is_errors_only(self) -> bool {
        matches!(self, Self::ErrorsOnly)
    }

    /// 是否处于「全部」档（记录正常请求原文、下游正文与详细日志）。
    pub const fn is_all(self) -> bool {
        matches!(self, Self::All)
    }

    /// 解析配置/API 载荷：兼容旧版布尔值（`false` → `Off`，`true` → `All`）
    /// 与新版三档字符串（`"off"` / `"errors_only"` / `"all"`）。
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        if let Some(flag) = value.as_bool() {
            return Some(if flag { Self::All } else { Self::Off });
        }
        let text = value.as_str()?.trim().to_ascii_lowercase();
        match text.as_str() {
            "off" => Some(Self::Off),
            "errors_only" => Some(Self::ErrorsOnly),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    /// 持久化到 `kv.debugMode` 的值：`Off` / `All` 保持旧版布尔形态，
    /// `ErrorsOnly` 写字符串 `"errors_only"`。
    pub fn to_config_value(self) -> serde_json::Value {
        match self {
            Self::Off => serde_json::Value::Bool(false),
            Self::ErrorsOnly => serde_json::Value::String("errors_only".to_string()),
            Self::All => serde_json::Value::Bool(true),
        }
    }
}

/// 出站请求体黑名单指纹脱敏开关（config.json 键，对应 workbuddy2api 的
/// `features.sanitize_blacklist_fingerprints`）。
///
/// 开启后转发层在每次出站前剥离上游内容审核的黑名单指纹（见
/// `core::sanitize`）：表头键值整段删除、承载语义的模板句最小改写。
/// **默认开启**（与参考项目同默认）：关掉它等于把客户端 system 模板原样发给
/// 上游，那正是模板句被误拦（400 code=11128）的原因。
/// 转发层逐请求读快照，改完下一个请求立即生效，不重启进程。
pub const KEY_SANITIZE_FINGERPRINTS: &str = "sanitizeBlacklistFingerprints";

/// 开发者角色兼容开关（config.json 键，设置页「网关 → 开发者角色兼容」）。
///
/// 开启后转发层在每次出站前把请求 `messages` 里 `role: "developer"` 的消息
/// 改写为 `role: "system"`（OpenAI 新版 API 用 developer 取代 system 承载
/// 指令），兼容不认识 developer 角色的 OpenAI 兼容上游 —— 自定义提供商是
/// 请求体原样透传的，不归一的话这类消息会原样发出去被上游 400。
/// **默认开启**（与 OmniProxy 同默认）：改写语义无损（两类角色在 OpenAI 语义
/// 上等价），而默认关会让发 developer 角色的客户端一上来就撞不认识它的上游。
/// 转发层逐请求读快照，改完下一个请求立即生效，不重启进程。
/// 转换实施点见 `core::upstream::payload`（send_body 的角色归一层）。
pub const KEY_DEVELOPER_ROLE_COMPAT: &str = "developerRoleCompat";

/// 第三方模型回答完自动折叠过程开关，默认关闭。
/// 仅影响严格识别的 Codex Responses 请求；正常完成的非空回答才补最终阶段。
/// 报表规则与来源声明不改变此开关的作用范围。
pub const KEY_THIRD_PARTY_REASONING_COLLAPSE: &str = "thirdPartyReasoningCollapse";

/// 新导入/添加的账号默认设为禁用开关（config.json 键，默认关闭）。
///
/// 开启后，任何新添加或导入的账号落库时默认 `enabled = false`（不参与转发、
/// 不自动查余额、不自动签到），方便多号场景先绑定独立代理后再手动启用；
/// 已有账号重新登录或刷新凭证时保留原有启用状态，不受此开关影响。
pub const KEY_NEW_ACCOUNTS_DISABLED_BY_DEFAULT: &str = "newAccountsDisabledByDefault";
pub const KEY_CODEX_DEFAULT_SERVICE_TIER: &str = "codexDefaultServiceTier";

/// **Cline 转发头的逐键覆盖**（config.json 键）。
///
/// 形状：`{"User-Agent": "Cline/3.0.62", ...}`（string → string）。语义是
/// **覆盖表**而非全量配置：Cline 上游请求的伪装头默认值硬编码在
/// `core::providers::cline::headers`（与官方客户端形态对齐的那一套，含
/// `X-CLIENT-TYPE: cline-sdk` 这类产品面校验头），这张表里**非空**的项按键
/// 覆盖默认值（也可新增自定义头），**空串**的项表示「这个头不要发」——
/// 于是「回到默认」与「删掉某个头」都是一次 PUT 就能表达的事。
///
/// 为什么默认值不进配置：与 `promptGatewayText` 同一取向 —— 默认值是代码里
/// 的一等公民（上游行为收紧时跟着版本走），配置里只存用户**改过的**那部分，
/// 存量安装不迁移、不回种。
pub const KEY_CLINE_UPSTREAM_HEADERS: &str = "clineUpstreamHeaders";

/// 网关面（`/v1/*`）跨域访问开关的键（config.json 键，设置页「安全 → 网关跨域访问」）。
///
/// **默认关闭**：不开时浏览器里第三方来源的页面调不到网关面 —— 预检请求会落到
/// API Key 中间件上被 401 拒掉（预检按规范不携带 `Authorization` 头），页面侧
/// 只能看到一句「无法连接 API」。要用浏览器里的本地页面（自建 Web UI、单文件
/// 前端应用等）直接连网关时把它打开。开启后网关面按面板路由的老口径应答：
/// 预检直接 204，三个 `Access-Control-Allow-*` 头逐响应下发（来源为 `*`）。
///
/// ── 为什么默认关，而面板路由一直是 `*` ────────────────────────
/// 面板路由的 `*` 是既有行为（面板与 `/api/*` 同源，浏览器本来不需要它），
/// 改它属于另一件事；而网关面是**真正转发上游、消耗额度**的那一面 ——
/// 开着 `*` 又没配 API Key 时，任何网页都能借本机网关打上游。默认关 + 显式
/// 开启，至少让用户知道自己打开了什么。
///
/// 面板路由（`/api/*`）不受本开关影响，保持既有的无条件 CORS
/// （见 `http::panel_router` 与 `http::cors`）。
pub const KEY_CORS_ENABLED: &str = "corsEnabled";

/// 配额查询 API 是否允许访问（默认关闭）。
///
/// 开关由管理面 GET/PUT /api/quota 读写；缺失或非布尔值均回退关闭。
pub const KEY_QUOTA_API_ENABLED: &str = "quotaApiEnabled";

/// 是否允许不受限 API Key 在管理员已注册时访问普通管理接口（默认关闭）。
///
/// 环境变量 `AGENT2API_ALLOW_API_KEY_MANAGEMENT`（`1`/`true`/`0`/`false`）可覆写持久化设置。
/// 即使开启，高危安全与账户变更接口仍硬性要求管理员会话。
pub const KEY_ALLOW_API_KEY_MANAGEMENT: &str = "allowApiKeyManagement";

/// 「丢弃保活换行分片」开关的键（详见 `core::upstream::sse::is_newline_keepalive`）。
///
/// 打开后，**声明了该能力位的**提供商（目前只有 WorkBuddy 与 AutoClaw）在下发
/// SSE 帧时丢掉「整片只由换行组成」的 content 分片 —— 那是那两条上游的保活节拍
/// （同一个流里 `: heartbeat` 注释行也在发），客户端按 markdown 渲染就被排成
/// 一行一个词。两天 58 发 WorkBuddy 200 请求里 20 发带这类分片（34.5%），
/// 脏请求里它们占正文分片中位 13.4%（区间 1.2%–30.8%）。
///
/// **默认关闭**，与适配器那位 `sse_strip_newline_chunks()` 是**与**的关系：
/// 能力位回答「这家的上游会不会发这种东西」，这个开关回答「本机要不要为它改写
/// 下发帧」。默认关的理由不是怀疑判据，而是取舍的方向性 —— 开了之后，模型真
/// 有一个「单独成片」的换行也会被一起吃掉；那是一处**看得见的外观损失**，
/// 而它换掉的是一整屏断句。留一个不改代码就能开关的口子，是为了让这件事能在
/// 真流量上验证与随时撤回（见 `api::keepalive` 的 `/api/keepalive-strip`）。
///
/// 部署级兜底：配置里没有这个键时读环境变量 `AGENT2API_STRIP_NEWLINE_KEEPALIVE`
/// （`1` / `true` / `on` 才算开启，其余含空值都算关，见 `parse::env_strip_newline_keepalive`）
/// —— Docker 部署想从第一次启动就打开的，不必先进面板点一次。
pub const KEY_STRIP_NEWLINE_KEEPALIVE: &str = "stripNewlineKeepalive";

/// 机器人校验开关的键（config.json 键，ALTCHA proof-of-work，见 `server::altcha`）。
///
/// **默认开启**：登录 / 注册是公开的认证边界，脚本可以无限打（暴破密码、
/// 抢注管理员）；ALTCHA 让每个请求先花一次算力，配合失败锁定把批量攻击
/// 打得没性价比。对真人无感 —— 登录页在后台把题算完才允许提交。
/// 只影响面板的 login / setup 两个端点，与 `/v1/*` 的 API Key 鉴权无关。
///
/// 部署级兜底：配置里没有这个键时读环境变量 `AGENT2API_CAPTCHA_ENABLED`
/// （登录页人机验证组件环境变量，默认为1开启，0为关闭，见
/// `parse::env_captcha_enabled`）—— Docker 想从第一次启动就关掉校验的，
/// 在 compose / `.env` 里设它即可；设置页改过一次之后以库里的值为准
/// （优先级「配置里的值 > 环境变量」）。
///
/// ── 分端（2026-10 起）──────────────────────────────────────
/// 本键是**旧版的单开关**，现在只作为两端的共同默认值：读取时优先看
/// [`KEY_CAPTCHA_DESKTOP`] / [`KEY_CAPTCHA_WEB`]，两者都没有才回落它。
/// 升级时两个分端键缺省即回落旧值 —— 老用户改过的开关状态不会丢。
pub const KEY_CAPTCHA_ENABLED: &str = "captchaEnabled";

/// 桌面端（Tauri 壳）的机器人校验开关。
///
/// 桌面形态默认**开启**（与旧单开关一致）：登录 / 注册端点对局域网里的
/// 其他设备同样开放，ALTCHA 是同一道门槛。用户可在设置里单独关掉 ——
/// 本机访问而嫌算力开销时，关掉只影响桌面形态。
pub const KEY_CAPTCHA_DESKTOP: &str = "captchaDesktop";

/// 网页端（headless / Docker / 浏览器面板）的机器人校验开关。
///
/// headless 形态默认**开启**：这是暴露在真实网络上的登录页，暴破成本最低。
pub const KEY_CAPTCHA_WEB: &str = "captchaWeb";

/// models.dev 模型元数据开关的键（config.json 键，见 `core::model_meta`）。
///
/// **默认开启**：它是「上游没声明的那几个能力键由社区库补上」这条链路的总闸
/// ——关掉只影响**联网刷新**（内嵌快照仍生效，模型清单照常工作），所以默认开
/// 的代价只是定时任务里多一次几 MB 的公网请求；而默认关的代价是「这个功能对
/// 绝大多数用户等于不存在」（没人会去设置里找一个不知道自己需要的开关）。
///
/// 关闭后：`core::model_meta::refresh` 直接返回 skipped（不打网络），已经装载
/// 的索引继续用（内存里的那份 + 库里的那份都不会被清掉）——「关掉」的语义是
/// 「别再联网拉了」，不是「把已有数据扔掉」。
pub const KEY_MODELS_DEV_ENABLED: &str = "modelsDevEnabled";

/// 系统提示词模式的键（config.json 键，对应 workbuddy2api 的 `prompt.mode`）。
///
/// 取值 `passthrough` / `custom` / `append`（见 `core::prompt::PromptMode`）；
/// **默认 `passthrough`**（与参考项目同默认）：不动客户端 system，行为与改造前
/// 逐字相同。`custom` / `append` 改用网关自有提示词替换/追加 system 消息 ——
/// 那是脱敏之外的第二层防护：从**源头**消灭 system 来源的指纹，而不是等它
/// 出站前再改（两层叠加、互不替代，见 `core::prompt` 的模块头）。
pub const KEY_PROMPT_MODE: &str = "promptMode";

/// 系统提示词文件的键（config.json 键，对应 workbuddy2api 的 `prompt.file`）。
///
/// 空串 / 缺失 = 用内置默认提示词（`core::prompt::BUILT_IN_PROMPT`）；
/// 否则读该路径（UTF-8 文本）。只在 `custom` / `append` 模式下有意义 ——
/// `passthrough` 不读文件。
pub const KEY_PROMPT_FILE: &str = "promptFile";

/// **界面里直接编辑**的系统提示词正文（config.json 键）。
///
/// 非空白 = **以它为准**，优先级高于 [`KEY_PROMPT_FILE`] 与内置默认；空串 /
/// 缺失 = 回到「文件 > 内置默认」的老路径。逐家的项里也是这个名字（与
/// `promptMode` / `promptFile` 一样，全局与逐家共用一套键名）。
///
/// ── 为什么要有它（与提示词文件的关系）────────────────────────
/// 文件路径适合「我有一份自己维护的提示词」；改一个字要去编辑器里开文件、
/// 存盘、再切回设置页，对「只想补一句『回答用中文』」这种需求太重。界面正文
/// 是**就地编辑的那一份**，保存即生效（`set_prompt` 会重跑解析，下一个请求
/// 就用新文本）。两者不互相替代：界面正文清空后，文件与内置默认照旧生效 ——
/// 用户不必为了试一句话就把文件路径先删掉。
pub const KEY_PROMPT_TEXT: &str = "promptText";

/// **按提供商**覆盖系统提示词设置的键（config.json 键）。
///
/// 形状：`{"<providerId>": {"promptMode": "...", "promptFile": "..."}}` ——
/// 项里的键名与全局那两个**逐字相同**（三处只有一套名字：配置、接口载荷、
/// 接口响应），值是**稀疏**的 ——
/// 只写想单独配置的那几家，其余一律沿用上面两个全局键。删除某家 = 把这个键从
/// 对象里去掉（接口侧传 `null`）。
///
/// ── 为什么需要它（与全局键的关系）────────────────────────────
/// 「用哪份提示词」本来就是**按上游**不同的问题：一家的内容审核按逐字指纹拦截、
/// 另一家（ZCode 活动套餐通道）只认它自己的官方身份块，拿同一份提示词套所有家
/// 不是过严就是过松。全局键保留为**默认值**（不写这个键时行为与改造前逐字相同），
/// 逐家的差异写在这里。
pub const KEY_PROMPT_PROVIDERS: &str = "promptProviders";

/// **网关自带提示词**的逐家开关（config.json 键）：`{"<providerId>": false}`。
///
/// 上面那个键管的是**客户端 system 怎么处理**；这一项管的是**网关自己要不要装
/// 它那段内置文本**（今天只有 ZCode 活动套餐通道的官方三段身份块，见
/// `zcode::OFFICIAL_PROMPT_NOTE` 的实测记录）。
///
/// ── 为什么单独一张表，而不并进 `promptProviders` ──────────────
/// 两者的生效条件与默认值都不一样：`promptProviders` 的项是「这家**有**自己的
/// 模式 / 文件」（缺省 = 跟随全局），而这一项是「这家要不要装网关的内置段」
/// （缺省 = **装**，因为那是上游当下的硬性要求）。并进同一项里，用户只想拨一下
/// 开关就得连带把模式 / 文件一起落成显式值 —— 于是「今天关掉官方段」会顺手把
/// 这家的模式钉死在当时的全局值上，之后改全局它不再跟随：一个动作产生两个后果，
/// 而且第二个后果用户看不见。分表之后两者互不干扰，各自的缺省语义也说得清。
///
/// 值存 `true` / `false`（用户明确拨过的那一侧）；**键缺失 = 默认（装）**。
/// 接口传 `null` = 删键、回到默认（见 `/api/prompt` 的载荷说明）—— 留着用户
/// 拨过一次的 `true` 是有意的：配置里一眼看得出「这家被明确确认过要装」，
/// 与「从来没动过」区分开，排障时少一次猜测。
pub const KEY_PROMPT_GATEWAY: &str = "promptGateway";

/// **网关自带提示词的正文覆盖**（config.json 键）：
/// `{"<providerId>": {"identity": "...", "stable": "...", "dynamic": "..."}}`。
///
/// 上面那个键管的是「装不装」，这一项管的是「装的那段长什么样」—— 用户改过的
/// 那一段以配置里的文本为准（逐段合并：只写改过的那几段即可，缺的段用官方原文，
/// 见 `core::prompt::GatewayBlocks::or`）。段名就是三段的名字：身份句 / 稳定段 /
/// 动态段 —— 三段各自成块是上游的结构要求，所以不提供「合成一整段」的编辑方式。
///
/// 动态段里的 `{cwd}` / `{platform}` / `{shell}` / `{os_version}` / `{git}` /
/// `{provider}` / `{model}` 是**占位符**：发请求时才换成真实运行值（工作目录、
/// 平台、模型名……）。官方原文里本来就带 `{provider}` / `{model}` 两个，这里只是
/// 把 Environment 段那几行也变成同样的写法，用户想改哪一行都行、想删也可以。
///
/// 删掉某家 = 把这个键从对象里去掉（接口侧传 `null`）= 回到官方原文。
pub const KEY_PROMPT_GATEWAY_TEXT: &str = "promptGatewayText";

/// 插件侧读「网关自带提示词开关」时用的**约定键名**（`settings.get` 的 `key`）。
///
/// ── 为什么插件不能直接读 `KEY_PROMPT_GATEWAY` ────────────────
/// `settings.get` 的默认口径是「读 `plugin.<provider>.<key>` 这条**插件私有**
/// 配置」，而提示词开关是网关自己的用户配置（存在顶层 `promptGateway` 表里、
/// 按 provider id 索引）。给这两个键名开一条专用回答，插件就能读到同一份用户
/// 配置 —— 否则界面上拨了开关、实际发出去的请求不变。
pub const PLUGIN_SETTING_GATEWAY_PROMPT: &str = "gatewayPrompt";

/// 插件侧读「网关自带提示词正文覆盖」时用的约定键名（与
/// [`PLUGIN_SETTING_GATEWAY_PROMPT`] 同一处置）。
///
/// 回答的形状是 `{identity, stable, dynamic}`（只含用户改过的段，缺的段回
/// `Null` 表示「用官方原文」）。
pub const PLUGIN_SETTING_GATEWAY_PROMPT_TEXT: &str = "gatewayPromptText";

/// 写入**某一家**的提示词覆盖时的载荷（`set_prompt_provider` 的入参）。
///
/// 字段与 [`ProviderPrompt`] 前三项一一对应；用独立类型而不是元组，是为了
/// 将来加字段时不必再挨个改调用点的解构。
#[derive(Clone, Debug)]
pub struct ProviderPromptPatch {
    /// 模式（透传 / 替换 / 追加）
    pub mode: crate::server::core::prompt::PromptMode,
    /// 提示词文件（`None` / 空白 = 用内置默认提示词）
    pub file: Option<String>,
    /// 界面里编辑的正文（`None` / 空白 = 没有这一份，回落文件 / 内置默认）
    pub inline: Option<String>,
}

/// 系统提示词设置（设置页「网关 → 系统提示词」）。
///
/// 与 `RetrySettings` 同一取舍：几个值总是一起用（转发层逐请求取一次、
/// 接口一起返回），打包成一个值让调用方一次拿到，不必多次读锁。
/// 与另外几个设置不同，这个**不是 `Copy`**：`text` 是提示词全文（可能几百行），
/// 逐请求克隆它纯属浪费 —— 转发层拿的是借用视图（`core::prompt::PromptPlan`）。
#[derive(Clone, Debug)]
pub struct PromptSettings {
    /// 模式（透传 / 替换 / 追加）
    pub mode: crate::server::core::prompt::PromptMode,
    /// 用户指定的提示词文件（`None` = 未指定）
    pub file: Option<String>,
    /// 界面里编辑的正文（`None` = 没编辑过这一份；有值时它是**生效文本的来源**）
    pub inline: Option<String>,
    /// **实际生效**的提示词文本：`custom` / `append` 下是界面正文 / 文件内容 /
    /// 内置默认；`passthrough` 下**没有生效的正文**，但会把用户存下的界面正文
    /// 带出来（设置页的编辑框要看得见它，见 `resolve_choice` 的说明）
    pub text: String,
    /// 文本来源（界面与日志要能回答「这次用的到底是哪一份」）
    pub source: crate::server::core::prompt::PromptSource,
    /// 指定了文件但读不到时的原因（`None` = 没这回事）；读失败时 `text`
    /// 回落成内置默认 —— 与「写坏回落」的既有取向一致：桌面应用不能因为
    /// 一个提示词文件的问题启动不了或转发不了
    pub file_error: Option<String>,
    /// **按提供商**的覆盖（`KEY_PROMPT_PROVIDERS`）；不在这张表里的家走上面那五项。
    /// `BTreeMap` 而不是 `HashMap`：界面与接口响应都要有稳定顺序（同一份配置
    /// 每次渲染的行序不同，用户会以为设置被改动过）
    pub providers: BTreeMap<String, ProviderPrompt>,
    pub rules: Vec<crate::server::core::prompt::rules::CompiledRule>,
    /// 显式空列表也具有权威性，不能重新启用旧的提供商覆盖。
    pub rules_configured: bool,
    pub rules_error: Option<String>,
    /// **网关自带提示词的逐家开关**（`KEY_PROMPT_GATEWAY`）：`false` = 这一家不装，
    /// 不在表里 = 装（默认）。与 `providers` 分开的两点理由见那个键的说明。
    pub gateway: BTreeMap<String, bool>,
    /// **网关自带提示词的逐家正文覆盖**（`KEY_PROMPT_GATEWAY_TEXT`）：只含被改过的
    /// 家；不在表里 = 用官方原文。与开关分两张表：改文本与拨开关是两件事。
    pub gateway_text: BTreeMap<String, crate::server::core::prompt::GatewayBlocks>,
}

impl Default for PromptSettings {
    fn default() -> Self {
        Self {
            mode: crate::server::core::prompt::PromptMode::default(),
            file: None,
            inline: None,
            text: String::new(),
            source: crate::server::core::prompt::PromptSource::None,
            file_error: None,
            providers: BTreeMap::new(),
            rules: Vec::new(),
            rules_configured: false,
            rules_error: None,
            gateway: BTreeMap::new(),
            gateway_text: BTreeMap::new(),
        }
    }
}

/// 单一提供商上的提示词覆盖（`KEY_PROMPT_PROVIDERS` 的每一项）。
///
/// 字段与 [`PromptSettings`] 的前六项**逐一同构**：解析口径也只有一处
/// （`prompt_from` 里那个 `resolve_choice`），于是「全局默认怎么解析、逐家就怎么
/// 解析」不会分叉成两套。不存在「这家没配 file 于是继承全局 file」这种半继承
/// 语义：某家一旦出现在 map 里，它的 mode / file / inline **都**以自己这份为准
/// （`file: None` = 用内置默认提示词）—— 半继承是最容易让用户看不懂的模式，
/// 界面上「这家配了什么」与「实际用了什么」必须一眼对得上。
#[derive(Clone, Debug)]
pub struct ProviderPrompt {
    /// 模式（透传 / 替换 / 追加）
    pub mode: crate::server::core::prompt::PromptMode,
    /// 用户指定的提示词文件（`None` = 未指定，用内置默认）
    pub file: Option<String>,
    /// 界面里编辑的正文（`None` = 没编辑过这一份）
    pub inline: Option<String>,
    /// **实际生效**的提示词文本（`passthrough` 下同全局那份：没有生效正文，
    /// 但有界面正文就带出来）
    pub text: String,
    /// 文本来源
    pub source: crate::server::core::prompt::PromptSource,
    /// 指定了文件但读不到时的原因（`None` = 没这回事）
    pub file_error: Option<String>,
}

/// 三档保留天数的默认值（缺失时用它们）。
///
/// 请求日志与按天聚合的默认是 99999 天（约 274 年）：效果上等于「全量保留」，
/// 同时界面仍是一个普通的天数输入框 —— 想清理历史数据的用户可以把它改小，
/// 不必再专程去各页面找「清空」入口（旧「全量保留」版本的行为仍是兜底：
/// 清空 / 按筛选删除的入口保留）。
pub const DEFAULT_LOG_RETENTION_DAYS: i64 = 30;
pub const DEFAULT_REQUEST_RETENTION_DAYS: i64 = 99999;
pub const DEFAULT_DAILY_RETENTION_DAYS: i64 = 99999;
pub const DEFAULT_LOG_RETENTION_COUNT: i64 = 10_000;
pub const DEFAULT_REQUEST_RETENTION_COUNT: i64 = 1_000_000;
pub const DEFAULT_REQUEST_LOG_ENABLED: bool = true;
pub const RETENTION_MIN_COUNT: i64 = 1;
pub const RETENTION_MAX_COUNT: i64 = 100_000_000;

/// **历史**路由优先级键：`{"workbuddy": 10, "raccoon": 20}`。
///
/// provider 路由优先级已随「账号全局一条队列」下线（先用哪一家由账号优先级
/// 决定）。这个键只在账号存储的启动迁移里读一次（`legacy_provider_route`），
/// 用来把旧版「按家分队」的号码按旧的实际顺序合并成全局队列；不再有写侧，
/// 文件里残留的值也不会被抹掉（未知字段全量保留）。
pub const KEY_PROVIDER_ROUTE: &str = "providerRoute";

/// 保留天数的合法范围：下限 1 天（保留 0 天等于什么都不存，不是有效配置），
/// 上限即「近似无限」的默认值 99999 天 —— 再往上没有语义（99999 天已约 274 年），
/// 又能防手改 config.json 写个天文数字让裁剪逻辑空转。
///
/// **写侧（`stats_api::parse_retention_value`）与读侧（`days_field`）共用这两个常量**：
/// 若两边各写一套数字，手改文件与走接口设值就会出现两套口径
/// （比如接口拒绝 5000 而读侧接受它）。两侧的处理方式不同是有意的：
/// 走接口的非法值给 400（用户当场能改），手改文件的非法值回落到默认（不打扰）。
pub const RETENTION_MIN_DAYS: i64 = 1;
pub const RETENTION_MAX_DAYS: i64 = 99999;

/// 数据保留设置。日志与请求明细同时受天数和数量限制，按天聚合只按天数保留。
/// 保存后立即裁剪；缩减请求明细不会重算或删除按天聚合。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionSettings {
    /// 事件日志保留天数
    pub log_days: i64,
    pub log_count: i64,
    /// 请求日志保留天数
    pub request_days: i64,
    pub request_count: i64,
    /// 按天聚合保留天数
    pub daily_days: i64,
    /// 是否记录逐条请求日志明细（默认 true）
    pub request_log_enabled: bool,
}

impl Default for RetentionSettings {
    fn default() -> Self {
        Self {
            log_days: DEFAULT_LOG_RETENTION_DAYS,
            log_count: DEFAULT_LOG_RETENTION_COUNT,
            request_days: DEFAULT_REQUEST_RETENTION_DAYS,
            request_count: DEFAULT_REQUEST_RETENTION_COUNT,
            daily_days: DEFAULT_DAILY_RETENTION_DAYS,
            request_log_enabled: DEFAULT_REQUEST_LOG_ENABLED,
        }
    }
}

/// 保留期的**部分**更新入参（PUT /api/retention 允许只传其中几项）。
/// `None` = 这一项不动（对应「允许部分字段」的契约）。
#[derive(Clone, Copy, Debug, Default)]
pub struct RetentionPatch {
    pub log_days: Option<i64>,
    pub log_count: Option<i64>,
    pub request_days: Option<i64>,
    pub request_count: Option<i64>,
    pub daily_days: Option<i64>,
    pub request_log_enabled: Option<bool>,
}

// ─── 定时任务设置的键名与边界（config.json 里的字段名**就是契约**）─────
//
// 间隔型任务（凭证维护 / 模型刷新 / 软件版本检查 / 两个前端自动刷新）打包在
// `scheduledTasks` 对象下；自动签到不在其中 —— 它是**每天定点**型，时刻与上次
// 执行结果由 `core::auto_checkin` 自己管（`autoCheckin` 字段），本模块不重复持有。
// 余额查询已退役成每账号各自配置的自动查询（`core::usage_query`），不在其中。
// 页面上的这些间隔型任务是「同一个形状」，所以配置也写成同一形状，
// 免得读侧要按任务名各写一套解析。

/// 间隔型任务的配置对象键
pub const KEY_SCHEDULED_TASKS: &str = "scheduledTasks";
/// 凭证自动维护在 `scheduledTasks` 下的子键
pub const KEY_CREDENTIAL_MAINTENANCE: &str = "credentialMaintenance";
/// 模型目录定时刷新在 `scheduledTasks` 下的子键
pub const KEY_MODEL_REFRESH: &str = "modelRefresh";
/// 日志页自动刷新在 `scheduledTasks` 下的子键（**前端**定时器，后端只存配置）
pub const KEY_LOGS_AUTO_REFRESH: &str = "logsAutoRefresh";
/// 请求日志页自动刷新在 `scheduledTasks` 下的子键（同上）
pub const KEY_REQUESTS_AUTO_REFRESH: &str = "requestsAutoRefresh";
/// 报表页自动刷新在 `scheduledTasks` 下的子键（同上）
pub const KEY_REPORT_AUTO_REFRESH: &str = "reportAutoRefresh";
/// 软件版本检查在 `scheduledTasks` 下的子键（后端定时向官网查最新发布版本）
pub const KEY_UPDATE_CHECK: &str = "updateCheck";
/// Magpie 插件清单与更新检查在 `scheduledTasks` 下的子键
pub const KEY_MAGPIE_PLUGIN_CHECK: &str = "magpiePluginCheck";

/// 凭证维护默认间隔（分钟）：与改造前的硬编码 600 秒一致
pub const DEFAULT_CREDENTIAL_MAINTENANCE_MINUTES: i64 = 10;
/// 模型目录定时刷新默认间隔（分钟）。
///
/// 保守取值：WorkBuddy 的 `/v3/config` 拉取**没有 TTL 早退**，每一轮都是真打
/// 上游（见 `providers::workbuddy` 的 `refresh_models`），间隔太密等于给上游
/// 添无谓的负载。一小时的粒度对「模型清单变了没」这个问题足够。
pub const DEFAULT_MODEL_REFRESH_MINUTES: i64 = 60;
/// 两个前端自动刷新的默认间隔（秒）：放缓为 5 秒作为兜底/节流节拍；
/// 日志与请求日志页优先由增量事件驱动按需刷新，空闲期不再每秒轮询数据库。
pub const DEFAULT_LOGS_AUTO_REFRESH_SECONDS: i64 = 5;
pub const DEFAULT_REQUESTS_AUTO_REFRESH_SECONDS: i64 = 5;
/// 报表聚合默认间隔（秒）：避免在大体量请求表上每秒重算全量 7 天汇总与热力图。
pub const DEFAULT_REPORT_AUTO_REFRESH_SECONDS: i64 = 15;
/// 默认软件更新自动检查间隔（分钟）：60 分钟（1 小时）。
///
/// 更新策略与发布列表优先走静态 CDN，默认每 60 分钟检查一次（可通过设置界面调整），
/// 兼顾软件更新与跟随其间隔的社区插件热修复时效，同时避免过于频繁的后台唤醒与空跑记录。
/// **这个默认值只影响「没配过间隔」的情形**：已经保存过
/// `scheduledTasks.updateCheck.interval` 的配置按原值跑（`interval_field`
/// 只在键缺失或越界时才回落到默认），所以调整它不会改写老用户的设置。
pub const DEFAULT_UPDATE_CHECK_MINUTES: i64 = 60;
/// Magpie 插件清单与更新检查默认间隔（分钟）：30 分钟。
pub const DEFAULT_MAGPIE_PLUGIN_CHECK_MINUTES: i64 = 30;

/// 间隔型任务的取值范围。上下限分两套（分钟 / 秒），因为两类任务的合理区间
/// 差着量级：后端维护任务按分钟（1 分钟～1 天），前端刷新按秒（1 秒～10 分钟）。
///
/// 秒级下限放到 1 秒：这两条任务是**页面可见才跑**的本地轮询（不出网、不打上游），
/// 密一点最坏是「多读几次本地库里的一页数据」，不会给任何外部服务添负担。
/// 原来的 5 秒下限没有技术理由，只是照着改造前的 10 秒兜底值随手划的。
///
/// 与保留期同样：**写侧（`scheduled_tasks::parse_interval`）与读侧
/// （`interval_field`）共用这些常量**，否则会出现「接口拒绝 60 而手改文件接受它」。
pub const INTERVAL_MIN_MINUTES: i64 = 1;
pub const INTERVAL_MAX_MINUTES: i64 = 1440;
pub const INTERVAL_MIN_SECONDS: i64 = 1;
pub const INTERVAL_MAX_SECONDS: i64 = 600;

/// 一个间隔型任务的配置：开关 + 间隔（单位由任务定义决定）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntervalTask {
    pub enabled: bool,
    /// 间隔值，单位见任务定义（分钟或秒）
    pub interval: i64,
}

/// 六条间隔型任务的配置（设置页「定时任务」区域）。
///
/// 与 `RetentionSettings` 同一取舍：几个值总是一起用（GET 一次返回、各自循环
/// 各取所需），打包成一个 `Copy` 值让调用方一次拿到、不必多次读锁。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduledSettings {
    pub credential_maintenance: IntervalTask,
    pub model_refresh: IntervalTask,
    pub logs_auto_refresh: IntervalTask,
    pub requests_auto_refresh: IntervalTask,
    pub report_auto_refresh: IntervalTask,
    pub update_check: IntervalTask,
    pub magpie_plugin_check: IntervalTask,
}

impl Default for ScheduledSettings {
    fn default() -> Self {
        Self {
            credential_maintenance: IntervalTask {
                enabled: true,
                interval: DEFAULT_CREDENTIAL_MAINTENANCE_MINUTES,
            },
            model_refresh: IntervalTask {
                enabled: true,
                interval: DEFAULT_MODEL_REFRESH_MINUTES,
            },
            logs_auto_refresh: IntervalTask {
                enabled: true,
                interval: DEFAULT_LOGS_AUTO_REFRESH_SECONDS,
            },
            requests_auto_refresh: IntervalTask {
                enabled: true,
                interval: DEFAULT_REQUESTS_AUTO_REFRESH_SECONDS,
            },
            report_auto_refresh: IntervalTask {
                enabled: true,
                interval: DEFAULT_REPORT_AUTO_REFRESH_SECONDS,
            },
            update_check: IntervalTask {
                enabled: true,
                interval: DEFAULT_UPDATE_CHECK_MINUTES,
            },
            magpie_plugin_check: IntervalTask {
                enabled: true,
                interval: DEFAULT_MAGPIE_PLUGIN_CHECK_MINUTES,
            },
        }
    }
}

/// 一条间隔型任务的**部分**更新入参（`None` = 该项不动）。
#[derive(Clone, Copy, Debug, Default)]
pub struct IntervalTaskPatch {
    pub enabled: Option<bool>,
    pub interval: Option<i64>,
}

// ─── 请求重试设置的键名与边界（config.json 里的字段名**就是契约**）─────
//
// 转发层的退避重试读这三个值（见 `upstream::provider_loop::send_with_retry`
// 与 `attempt_queue`）。
//
// ── 为什么分两档次数（同账号原地重发 / 换账号）──────────────
// 一次转发失败后的处置有两条路，代价与收益完全不同：
//   - **在同一个账号上原地重发**：便宜，可能只是瞬时抖动或敏感词误拦，
//     等一个间隔再发一次往往就好了 —— 这是 `retryCount`；
//   - **换一个账号再试**：换号要走另一份额度与限流，还可能是另一家，
//     用户往往希望「先在当前账号多试几次，实在不行再换号」—— 这是
//     `retryCrossProviderCount`。
//
// 判定口径（`provider_loop::attempt_queue` 记账）：
//   - 请求**首次选中的那个账号**用 `retryCount`，原地重发几次；
//   - **每换一个账号**（不分是同家的下一个还是另一家的）扣一次
//     `retryCrossProviderCount`，扣满就带着最后一次的错误收尾，
//     不再往下顺延。
//
// ── 第二档为什么按「账号」而不是按「提供商」（2026-09 修正）────
// 旧实现按提供商分段：同一家名下的所有账号算一段、共用一份原地重发预算，
// 只有跨家才重新给一份。这有两个后果，都与用户对这个数字的预期不符：
//   - 「能换几个账号」根本没有任何设置管 —— 只受队列里账号总数限制，
//     某家囤了 9 个账号时，一次请求会一路试到第 10 个（用户实测截图）；
//   - 用户填的 5 只在「跨家之后」生效，而跨家本身已经是队列走完的副产品，
//     等到那时往往早就没有可用账号了。
// 现在改成「换账号次数」：不管换到哪一家，换一次扣一次。键名保留
// `retryCrossProviderCount` 不变（改名会让老配置读不到、回落默认值，
// 得额外做迁移，不划算）—— 键名是历史包袱，语义以本节为准。

/// **同一账号内**的原地重发次数（0 = 失败立即换号，不重发）
pub const KEY_RETRY_COUNT: &str = "retryCount";
/// **换账号**的次数（0 = 不换号，直接收尾）。
///
/// ── 常量名与 JSON 键名为什么对不上 ─────────────────────────
/// 键名（`retryCrossProviderCount`）是**配置契约**：改名会让改了名的老配置
/// 读不到、静默回落成默认值，还得额外做一次迁移，不划算 —— 所以字符串
/// 原样冻结。常量名（Rust 侧标识符）说的才是真语义：**按账号计，不分家**，
/// 换到同家的下一个账号与换到另一家都算一次。语义详见本节开头的说明。
pub const KEY_RETRY_ACCOUNT_SWITCH_COUNT: &str = "retryCrossProviderCount";
/// 两次重试之间的等待秒数
pub const KEY_RETRY_INTERVAL_SECONDS: &str = "retryIntervalSeconds";

/// 同一账号的原地重发次数默认值：失败后再试 3 次（连同首发共 4 次发送）
pub const DEFAULT_RETRY_COUNT: i64 = 3;
/// 换账号的次数默认值：失败后最多换 32 个账号（账号多的部署最高可调到 100）。
///
/// 比原地重发那档更宽是刻意的：换号的成本主要在「等到下一个可用账号」，
/// 而一个账号失败往往说明它这份额度确实不通，多换几个比快速失败更符合预期。
pub const DEFAULT_RETRY_SWITCH_COUNT: i64 = 32;
/// 重试间隔默认值：5 秒
pub const DEFAULT_RETRY_INTERVAL_SECONDS: i64 = 5;

/// 「指定错误码直接换号」的配置键（值是 HTTP 状态码数组，如 `[402, 429]`）。
///
/// 键名里的 `NoRetry` 是历史措辞（最早的语义是「命中即报错」），行为后来
/// 改成了「不在同一账号重发、直接换下一个账号」—— 键名是配置契约，改名
/// 会让老配置读不到，保留至今。命中名单的上游失败跳过本账号：原地重发与
/// 同账号补救（内容拦截换提示词 / 401 刷新）都不做，按队列换下一个账号
/// 继续试，换满仍失败才把错误给客户端。
pub const KEY_RETRY_NO_RETRY_CODES: &str = "noRetryStatusCodes";
/// 默认名单：402（WorkBuddy 积分不足）。余额问题重发结论不变，
/// 客户端拿到 402 才能如实体感「这个账号没钱了」。
pub const DEFAULT_NO_RETRY_CODES: &[u16] = &[402];
/// 名单里状态码的合法范围：HTTP 状态码本身就定义在 100–599
pub const RETRY_CODE_MIN: u16 = 100;
pub const RETRY_CODE_MAX: u16 = 599;
/// 名单长度上限：状态码总共就 500 个，50 项足够表达任何配置，
/// 也防止一次粘贴把界面和 config.json 撑爆
pub const RETRY_MAX_NO_RETRY_CODES: usize = 50;

/// 次数与间隔的合法范围。
///
/// 上限 10 次 / 300 秒：次数过多或间隔过长都会让客户端干等（重试是「再发一次」，
/// 换号也是「换个人再发一次」，都不是把请求拆成多次）。下限 0：次数 0 = 关闭
/// 该档（不重发 / 不换号），间隔 0 = 立即重发。
pub const RETRY_MIN_COUNT: i64 = 0;
pub const RETRY_MAX_COUNT: i64 = 10;
/// 「换账号次数」的上界：与转发层 `MAX_ROUTE_ATTEMPTS`（100）对齐。
pub const RETRY_MAX_SWITCH_COUNT: i64 = 100;
pub const RETRY_MIN_INTERVAL_SECONDS: i64 = 0;
pub const RETRY_MAX_INTERVAL_SECONDS: i64 = 300;

/// 请求重试设置（设置页「通用 → 请求重试」区域）。
///
/// 与 `RetentionSettings` 同一取舍：几个值总是一起用（转发层每次重试判定
/// 都取），打包成一个快照值让调用方一次拿到、不必多次读锁。
/// 曾经是 `Copy` 的；`no_retry_codes` 加进来后共享列表只能 `Clone`
/// （`Arc` 本身不是 Copy）—— 快照克隆只多一次指针自增，热路径无感。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetrySettings {
    /// **同一账号内**的原地重发次数（0 = 失败立即换号）
    pub count: i64,
    /// **换账号**的次数上限（0 = 不换号，直接收尾）。
    ///
    /// 字段名保留了旧措辞、JSON 键名也没变（见
    /// [`KEY_RETRY_ACCOUNT_SWITCH_COUNT`]）—— 键名是配置契约，改名会让老配置
    /// 读不到。此处标识符说的是真语义：**按账号计，不分家**，换到同家的下一个
    /// 账号与换到另一家都算一次。
    pub account_switch_count: i64,
    /// 两次重试之间的间隔（秒）
    pub interval_seconds: i64,
    /// **指定错误码直接换号**名单（[`KEY_RETRY_NO_RETRY_CODES`]）。
    ///
    /// 为什么是 `Arc<[u16]>` 而不是 `Vec<u16>`：快照被逐失败请求取用，
    /// `Arc` 让克隆只付一次指针自增；判定（`no_retry`）读的是共享切片，
    /// 不需要任何锁。
    pub no_retry_codes: Arc<[u16]>,
}

impl RetrySettings {
    /// 间隔的毫秒形态（转发层的 sleep 直接用）
    pub fn delay_ms(&self) -> u64 {
        self.interval_seconds.max(0) as u64 * 1000
    }

    /// 同一账号的原地重发预算（与 [`Self::switch_budget`] 是两个独立的口径）。
    ///
    /// 负值按 0 处理：`bounded_int_field` 已保证范围，这里是防御性的
    /// （负数转 `usize` 会回绕成天文数字，那会让重试变成死循环）。
    pub fn resend_budget(&self) -> usize {
        self.count.max(0) as usize
    }

    /// 换账号的次数上限（换一次扣一次，扣满即收尾）。
    pub fn switch_budget(&self) -> usize {
        self.account_switch_count.max(0) as usize
    }

    /// 这个上游状态码是否命中「直接换号」名单。
    pub fn no_retry(&self, status: u16) -> bool {
        self.no_retry_codes.contains(&status)
    }
}

impl Default for RetrySettings {
    fn default() -> Self {
        Self {
            count: DEFAULT_RETRY_COUNT,
            account_switch_count: DEFAULT_RETRY_SWITCH_COUNT,
            interval_seconds: DEFAULT_RETRY_INTERVAL_SECONDS,
            no_retry_codes: Arc::from(DEFAULT_NO_RETRY_CODES),
        }
    }
}

/// 请求重试的**部分**更新入参（`None` = 该项不动）。
#[derive(Clone, Debug, Default)]
pub struct RetryPatch {
    pub count: Option<i64>,
    pub account_switch_count: Option<i64>,
    pub interval_seconds: Option<i64>,
    pub no_retry_codes: Option<Vec<u16>>,
}

// ─── 上游请求超时（四个阶段，对应 OmniProxy 的同名设置）──────────────

/// 连接超时：建立上游 TCP/TLS 连接或代理隧道的最大等待时间（秒）
pub const KEY_TIMEOUT_CONNECT_SECONDS: &str = "connectTimeoutSeconds";
/// 等待响应超时：请求发出后等待上游响应头的最大时间（秒）
pub const KEY_TIMEOUT_HEADERS_SECONDS: &str = "headersTimeoutSeconds";
/// 流式响应空闲超时：流式响应相邻数据之间允许的最大空闲时间（秒），收到新数据后重新计时
pub const KEY_TIMEOUT_STREAM_IDLE_SECONDS: &str = "streamIdleTimeoutSeconds";
/// 非流式响应超时：读取完整非流式响应体允许的最大时间（秒）
pub const KEY_TIMEOUT_BODY_SECONDS: &str = "bodyTimeoutSeconds";

/// 连接超时默认值：30 秒（与 egress 里原先的硬编码值一致）
pub const DEFAULT_TIMEOUT_CONNECT_SECONDS: i64 = 30;
/// 等待响应超时默认值：300 秒（与 request.rs 原先的 HEADERS_TIMEOUT_MS 一致）
pub const DEFAULT_TIMEOUT_HEADERS_SECONDS: i64 = 300;
/// 流式空闲超时默认值：300 秒（与 OmniProxy 的 stream_idle_timeout 一致）
pub const DEFAULT_TIMEOUT_STREAM_IDLE_SECONDS: i64 = 300;
/// 非流式响应超时默认值：300 秒（与 OmniProxy 的 body_timeout 一致）
pub const DEFAULT_TIMEOUT_BODY_SECONDS: i64 = 300;

/// 四项超时的合法范围（秒）：与 OmniProxy 的 1~3600 逐字一致。
///
/// 下限 1 而不是 0：0 在这里没有合理语义（「立即超时」等于禁用转发，
/// 想禁用某一阶段保护的人其实要的是把它调大到上限）。
pub const TIMEOUT_MIN_SECONDS: i64 = 1;
pub const TIMEOUT_MAX_SECONDS: i64 = 3600;

/// 下游流式连接心跳保活开关（SSE / WebSocket；默认开）。
pub const KEY_STREAM_KEEPALIVE_ENABLED: &str = "streamKeepaliveEnabled";
/// 心跳间隔秒数（默认 15，合法 1~300）。
pub const KEY_STREAM_KEEPALIVE_SECONDS: &str = "streamKeepaliveSeconds";
pub const DEFAULT_STREAM_KEEPALIVE_SECONDS: i64 = 15;
pub const MIN_STREAM_KEEPALIVE_SECONDS: i64 = 1;
pub const MAX_STREAM_KEEPALIVE_SECONDS: i64 = 300;

/// 上游请求超时（设置页「通用 → 请求超时」区域）。
///
/// 四个阶段各一个值，与 OmniProxy 的 connect / headers / stream_idle / body
/// 一一对应；转发层逐请求取一次快照（`Copy`，四个 i64）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeoutSettings {
    /// 建连（含到代理的那一段）
    pub connect_seconds: i64,
    /// 请求发出 → 响应头到达
    pub headers_seconds: i64,
    /// 流式响应相邻数据之间的最大空闲
    pub stream_idle_seconds: i64,
    /// 非流式响应体读完的总预算
    pub body_seconds: i64,
}

impl TimeoutSettings {
    /// 负数 / 0 按最小值兜底（防御性：读侧已由 bounded_int_field 保证范围，
    /// 转 `u64` 前必须挡住，否则回绕成天文数字）
    fn ms(seconds: i64) -> u64 {
        seconds.max(TIMEOUT_MIN_SECONDS) as u64 * 1000
    }

    pub fn connect_ms(&self) -> u64 {
        Self::ms(self.connect_seconds)
    }

    pub fn headers_ms(&self) -> u64 {
        Self::ms(self.headers_seconds)
    }

    pub fn stream_idle_ms(&self) -> u64 {
        Self::ms(self.stream_idle_seconds)
    }

    pub fn body_ms(&self) -> u64 {
        Self::ms(self.body_seconds)
    }

    /// 传输层 read_timeout 的后备上限：取「等响应头」与「流空闲」两者的大者。
    ///
    /// reqwest 的 `read_timeout` 作用于每一次读（既覆盖首包前、也覆盖数据块
    /// 之间），而这两个阶段是分开的旋钮 —— 后备值取大者，保证它**永不**成为
    /// 哪个旋钮的隐藏天花板（真正的判定在各阶段自己的计时器，见
    /// `upstream::request` 与 `upstream::ForwardStream`）。
    pub fn read_timeout_backstop_ms(&self) -> u64 {
        self.headers_ms().max(self.stream_idle_ms())
    }
}

impl Default for TimeoutSettings {
    fn default() -> Self {
        Self {
            connect_seconds: DEFAULT_TIMEOUT_CONNECT_SECONDS,
            headers_seconds: DEFAULT_TIMEOUT_HEADERS_SECONDS,
            stream_idle_seconds: DEFAULT_TIMEOUT_STREAM_IDLE_SECONDS,
            body_seconds: DEFAULT_TIMEOUT_BODY_SECONDS,
        }
    }
}

/// 四项超时的**部分**更新入参（`None` = 该项不动）。
#[derive(Clone, Copy, Debug, Default)]
pub struct TimeoutPatch {
    pub connect_seconds: Option<i64>,
    pub headers_seconds: Option<i64>,
    pub stream_idle_seconds: Option<i64>,
    pub body_seconds: Option<i64>,
}

// ─── 排队等待（走排队制的上游：目前只有 Qoder 的免费模型）─────────────

/// 排队时最多等待几次（0 = 不等待，直接把排队态作为错误返回）
pub const KEY_QUEUE_MAX_WAITS: &str = "queueMaxWaits";
/// 单次排队等待的秒数（0 = 跟随上游建议值）
pub const KEY_QUEUE_WAIT_SECONDS: &str = "queueWaitSeconds";
/// 本地账号并发排队最长等待秒数（0 = 持续排队 / 不超时）
pub const KEY_ACCOUNT_QUEUE_WAIT_SECONDS: &str = "accountQueueWaitSeconds";
/// 本地账号并发最大排队请求数（0 = 不排队，并发满立即返回 503）
pub const KEY_ACCOUNT_QUEUE_MAX_REQUESTS: &str = "accountQueueMaxRequests";

/// 默认等待次数：2 次。
///
/// 与参考实现（CLIProxyAPI 的 qoder2api 插件 `queue_max_waits` 默认值）取同一
/// 档：上游给的建议间隔实测 9～30 秒，两次最多等一分钟 —— 落在「用户还能接受
/// 的首字等待」与「默认 300 秒的等待响应超时」之间。
pub const DEFAULT_QUEUE_MAX_WAITS: i64 = 2;
/// 默认单次等待秒数：0 = 跟随上游建议（上游没给建议时适配器退到 15 秒）
pub const DEFAULT_QUEUE_WAIT_SECONDS: i64 = 0;
/// 本地账号并发排队默认等待上限：60 秒（0 = 持续排队 / 不超时）
pub const DEFAULT_ACCOUNT_QUEUE_WAIT_SECONDS: i64 = 60;
/// 本地账号并发排队默认最大排队请求数：64（0 = 不排队）
pub const DEFAULT_ACCOUNT_QUEUE_MAX_REQUESTS: i64 = 64;

/// 等待次数的合法范围 0~10：0 = 关闭等待（排队即报错）。上限 10 是因为
/// 「等一会儿再发」等得太多次不如让客户端自己决定重试 —— 它会收到一条写清
/// 「排队中、不是登录态或额度问题」的错误，而不是一个看不出所以然的超时。
pub const QUEUE_MIN_MAX_WAITS: i64 = 0;
pub const QUEUE_MAX_MAX_WAITS: i64 = 10;
/// 单次等待秒数的合法范围 0~120（0 = 跟随上游建议）
pub const QUEUE_MIN_WAIT_SECONDS: i64 = 0;
pub const QUEUE_MAX_WAIT_SECONDS: i64 = 120;
/// 本地账号并发排队等待秒数范围 0~3600（0 = 持续排队 / 不超时）
pub const ACCOUNT_QUEUE_MIN_WAIT_SECONDS: i64 = 0;
pub const ACCOUNT_QUEUE_MAX_WAIT_SECONDS: i64 = 3600;
/// 本地账号并发排队人数上限范围 0~2048（0 = 不排队）
pub const ACCOUNT_QUEUE_MIN_MAX_REQUESTS: i64 = 0;
pub const ACCOUNT_QUEUE_MAX_MAX_REQUESTS: i64 = 2048;

/// 排队等待设置（设置页「网关 → 排队等待」区域）。
///
/// 包含两类互不混淆的排队策略：
/// - 上游排队制等待（`max_waits` / `wait_seconds`）：走排队制的上游（如 Qoder 免费模型）；
/// - 本地账号并发排队（`account_wait_seconds` / `account_max_requests`）：本地账号达到并发上限时的 FIFO 排队。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueSettings {
    /// 最多等待次数（0 = 不等待）
    pub max_waits: i64,
    /// 单次等待秒数（0 = 跟随上游建议值）
    pub wait_seconds: i64,
    /// 本地账号并发排队最长等待秒数（0 = 持续排队 / 不超时）
    pub account_wait_seconds: i64,
    /// 本地账号并发最大排队请求数（0 = 不排队）
    pub account_max_requests: i64,
}

impl QueueSettings {
    /// 等待次数预算（负值按 0：读侧已保证范围，这里是防御性的）
    pub fn wait_budget(&self) -> usize {
        self.max_waits.clamp(QUEUE_MIN_MAX_WAITS, QUEUE_MAX_MAX_WAITS) as usize
    }

    /// 强制单次等待时长（毫秒）；`None` = 跟随上游建议
    pub fn forced_wait_ms(&self) -> Option<u64> {
        let seconds = self.wait_seconds.clamp(QUEUE_MIN_WAIT_SECONDS, QUEUE_MAX_WAIT_SECONDS);
        if seconds > 0 {
            Some(seconds as u64 * 1000)
        } else {
            None
        }
    }

    /// 本地账号并发排队等待上限（秒）；`None` = 持续排队 / 不超时。
    pub fn account_wait_budget(&self) -> Option<u64> {
        let seconds = self
            .account_wait_seconds
            .clamp(ACCOUNT_QUEUE_MIN_WAIT_SECONDS, ACCOUNT_QUEUE_MAX_WAIT_SECONDS);
        if seconds > 0 {
            Some(seconds as u64)
        } else {
            None
        }
    }

    /// 本地账号并发最大排队请求数（0 = 不排队）。
    pub fn account_max_queue(&self) -> usize {
        self.account_max_requests
            .clamp(ACCOUNT_QUEUE_MIN_MAX_REQUESTS, ACCOUNT_QUEUE_MAX_MAX_REQUESTS) as usize
    }
}

impl Default for QueueSettings {
    fn default() -> Self {
        Self {
            max_waits: DEFAULT_QUEUE_MAX_WAITS,
            wait_seconds: DEFAULT_QUEUE_WAIT_SECONDS,
            account_wait_seconds: DEFAULT_ACCOUNT_QUEUE_WAIT_SECONDS,
            account_max_requests: DEFAULT_ACCOUNT_QUEUE_MAX_REQUESTS,
        }
    }
}

/// 排队等待的**部分**更新入参（`None` = 该项不动）。
#[derive(Clone, Copy, Debug, Default)]
pub struct QueuePatch {
    pub max_waits: Option<i64>,
    pub wait_seconds: Option<i64>,
    pub account_wait_seconds: Option<i64>,
    pub account_max_requests: Option<i64>,
}

// ─── ZCode 验证码令牌池（活动套餐通道的补货节奏，见 api/zcode_captcha）──

/// 令牌池的库存目标（`zcodeCaptchaPoolTarget`）：库存低于它前端铸造器才补铸。
pub const KEY_CAPTCHA_POOL_TARGET: &str = "zcodeCaptchaPoolTarget";
/// 铸造器轮询库存的间隔毫秒（`zcodeCaptchaPoolPollMs`）。
pub const KEY_CAPTCHA_POOL_POLL_MS: &str = "zcodeCaptchaPoolPollMs";
/// 铸造器一轮最多铸几个（`zcodeCaptchaPoolMaxPerRound`）。
pub const KEY_CAPTCHA_POOL_MAX_PER_ROUND: &str = "zcodeCaptchaPoolMaxPerRound";

/// 默认库存目标：3 个（原 `POOL_TARGET` 硬编码值）。一个够「下一条请求立刻
/// 有得用」，又不至于铸一堆在 120 秒 TTL 内用不掉的（白白烧阿里云风控配额）。
pub const DEFAULT_CAPTCHA_POOL_TARGET: i64 = 3;
/// 默认轮询间隔：2500 毫秒（原 `POLL_MS` 硬编码值），「库存见底到补上」的平滑窗口。
pub const DEFAULT_CAPTCHA_POOL_POLL_MS: i64 = 2_500;
/// 默认单轮铸造上限：1 个（原 `MAX_PER_ROUND` 硬编码值）。SDK 同一实例连着
/// 铸会互相干扰，默认一轮一个最稳。
pub const DEFAULT_CAPTCHA_POOL_MAX_PER_ROUND: i64 = 1;

/// 库存目标的合法范围 1~10：上限取「吸收突发」够用的量级 —— 目标越大，
/// 无流量时过期作废的令牌越多（120 秒 TTL），烧的是阿里云风控配额。
pub const CAPTCHA_POOL_MIN_TARGET: i64 = 1;
pub const CAPTCHA_POOL_MAX_TARGET: i64 = 10;
/// 轮询间隔的合法范围 1000~30000 毫秒：下限以下纯浪费本地往返，上限以上
/// 「缺货到补上」的窗口会长到失去意义。轮询只读库存不铸造，太快不会多铸。
pub const CAPTCHA_POOL_MIN_POLL_MS: i64 = 1_000;
pub const CAPTCHA_POOL_MAX_POLL_MS: i64 = 30_000;
/// 单轮铸造上限的合法范围 1~5：连铸之间固定隔 500ms，5 个已是一轮连铸
/// 半分多钟都不到的量；再大单轮触发上游风控的风险显著上升。
pub const CAPTCHA_POOL_MIN_MAX_PER_ROUND: i64 = 1;
pub const CAPTCHA_POOL_MAX_MAX_PER_ROUND: i64 = 5;

/// ZCode 验证码令牌池的补货节奏（设置页「网关 → 验证码令牌池」区域）。
///
/// 与 `QueueSettings` 同一取舍：铸造器每轮轮询 stats、转发层每条活动套餐
/// 请求都要判一次「库存够不够」，取一份 `Copy` 快照即可。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptchaPoolSettings {
    /// 库存目标（低于它前端才补铸）
    pub target: i64,
    /// 铸造器轮询间隔（毫秒）
    pub poll_ms: i64,
    /// 铸造器一轮最多铸几个
    pub max_per_round: i64,
}

impl Default for CaptchaPoolSettings {
    fn default() -> Self {
        Self {
            target: DEFAULT_CAPTCHA_POOL_TARGET,
            poll_ms: DEFAULT_CAPTCHA_POOL_POLL_MS,
            max_per_round: DEFAULT_CAPTCHA_POOL_MAX_PER_ROUND,
        }
    }
}

/// 验证码令牌池的**部分**更新入参（`None` = 该项不动）。
#[derive(Clone, Copy, Debug, Default)]
pub struct CaptchaPoolPatch {
    pub target: Option<i64>,
    pub poll_ms: Option<i64>,
    pub max_per_round: Option<i64>,
}

// ─── 会话图片压缩（转发前把内嵌 base64 大图压小，设置页「网关 → 图片压缩」）──

/// 图片压缩总开关（`imageCompressEnabled`，**默认开**）。
///
/// 解析口径：**只有字面 `false` 才算关**（见 `parse::image_compress_from`），
/// 键缺失或写成别的值都按开 —— 于是升级上来的老配置（没有这个键）一启动就是
/// 开启状态。
///
/// 为什么默认开：它改的是**发给上游的字节**，收益（更小的请求体、更低的上游
/// 计费）对绝大多数对话都成立，属于「默认就该有」的能力；本项目有「自定义
/// 提供商透传」这类把请求体原样送出的家，压过之后未必符合每个用户的预期，
/// 所以把它做成**默认开、可一键关**的开关，关掉即回到「请求体一个字节都不动」。
pub const KEY_IMAGE_COMPRESS_ENABLED: &str = "imageCompressEnabled";
/// 图片长边像素上限（`imageCompressMaxEdge`）：超过则等比缩小。
pub const KEY_IMAGE_COMPRESS_MAX_EDGE: &str = "imageCompressMaxEdge";
/// JPEG 重编码质量（`imageCompressQuality`，40~95）。
pub const KEY_IMAGE_COMPRESS_QUALITY: &str = "imageCompressQuality";
/// 触发阈值 KB（`imageCompressThresholdKb`）：解码后小于它保持原样（0 = 全部处理）。
pub const KEY_IMAGE_COMPRESS_THRESHOLD_KB: &str = "imageCompressThresholdKb";

/// 长边上限默认值：2048（**照抄 OmniProxy 的默认值**）。
///
/// 多数视觉模型推荐的长边上限量级；默认取值口径与 OmniProxy 逐字一致，
/// 用户要更省流量可在设置页调小（参考 CatPaw 上游限制用的 1568）。
pub const DEFAULT_IMAGE_COMPRESS_MAX_EDGE: i64 = 2048;
/// 重编码质量默认值：80（照抄 OmniProxy）。
pub const DEFAULT_IMAGE_COMPRESS_QUALITY: i64 = 80;
/// 触发阈值默认值：512 KB（照抄 OmniProxy）—— 解码后小于 512KB 的图不处理。
pub const DEFAULT_IMAGE_COMPRESS_THRESHOLD_KB: i64 = 512;

/// 长边上限的合法范围 256~8192：下限以下缩得连图看不清，上限以上等于不缩。
pub const IMAGE_COMPRESS_MIN_MAX_EDGE: i64 = 256;
pub const IMAGE_COMPRESS_MAX_MAX_EDGE: i64 = 8192;
/// 质量范围 40~95：低于 40 画面明显劣化，高于 95 体积收益几乎为零。
pub const IMAGE_COMPRESS_MIN_QUALITY: i64 = 40;
pub const IMAGE_COMPRESS_MAX_QUALITY: i64 = 95;
/// 触发阈值范围 0~10240 KB：0 = 不设阈值、全部候选图都过一遍。
pub const IMAGE_COMPRESS_MIN_THRESHOLD_KB: i64 = 0;
pub const IMAGE_COMPRESS_MAX_THRESHOLD_KB: i64 = 10240;

/// 会话图片压缩设置（设置页「网关 → 图片压缩」区域）。
///
/// 与 `QueueSettings` 同一取舍：四个值总是一起用（每次发送前取一份快照），
/// 打包成一个 `Copy` 值让调用方一次拿到 —— 转发链把这份快照随请求借下去。
///
/// ── 它作用在哪 ──────────────────────────────────────────────
/// 只在**对话链路**（chat / responses / anthropic 三个入口归一后的 Chat 请求体）
/// 生效；生图与图片编辑走独立分支，在 `send_body` 里提前返回，天然不经过这里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageCompressSettings {
    /// 总开关（关 = 出站请求体一个字节都不动）
    pub enabled: bool,
    /// 长边像素上限（超过等比缩小，不放大）
    pub max_edge: i64,
    /// JPEG 重编码质量
    pub quality: i64,
    /// 触发阈值（KB，解码后小于它保持原样）
    pub threshold_kb: i64,
}

impl Default for ImageCompressSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_edge: DEFAULT_IMAGE_COMPRESS_MAX_EDGE,
            quality: DEFAULT_IMAGE_COMPRESS_QUALITY,
            threshold_kb: DEFAULT_IMAGE_COMPRESS_THRESHOLD_KB,
        }
    }
}

/// 会话图片压缩的**部分**更新入参（`None` = 该项不动）。
///
/// 形状与 `AutoContinuePatch` 相同（开关 + 若干有界整数一起写），理由也一样：
/// **一次 PUT 只落一次盘**，避免出现「开关开了、参数还是旧的」半套状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageCompressPatch {
    /// 开关（`None` = 该项不动）
    pub enabled: Option<bool>,
    /// 长边上限（`None` = 该项不动）。调用方须先按
    /// `IMAGE_COMPRESS_MIN_MAX_EDGE..=IMAGE_COMPRESS_MAX_MAX_EDGE` 校验过。
    pub max_edge: Option<i64>,
    /// 质量（`None` = 该项不动）。调用方须先按
    /// `IMAGE_COMPRESS_MIN_QUALITY..=IMAGE_COMPRESS_MAX_QUALITY` 校验过。
    pub quality: Option<i64>,
    /// 触发阈值 KB（`None` = 该项不动）。调用方须先按
    /// `IMAGE_COMPRESS_MIN_THRESHOLD_KB..=IMAGE_COMPRESS_MAX_THRESHOLD_KB` 校验过。
    pub threshold_kb: Option<i64>,
}

// ─── 账号路由（策略 / 会话粘性 / 失败退避 / 限流垫底 / 熔断）─────────

/// 路由策略：候选账号怎么排序（`routingStrategy`）。
///
///   - `Order`：队列位次（优先级数字）就是一切 —— 现状行为；
///   - `Rotate`：每条请求轮换到下一位（新会话的起点由位次决定），均摊用量；
///   - `Usage`：用量占比最低的先用（没有读数的账号按位次排在有读数的后面）。
///
/// 智能按窗口重置、手动固定两档讨论后**不做**（用户拍板：只留三种）。
pub const KEY_ROUTING_STRATEGY: &str = "routingStrategy";
/// 会话粘性：同一会话尽量跟住答过它的账号（`routingSticky`）。
///
///   - `Auto`：跟住，直到上游缓存不值得续（约 5 分钟无往来）；
///   - `Session`：跟住更久（6 小时内同会话同账号）；
///   - `Turn`：只在单条请求内不换号（与转发既有行为一致，跨请求不粘）；
///   - `Off`：每条请求独立选。
pub const KEY_ROUTING_STICKY: &str = "routingSticky";
/// 生效优先级：会话粘滞与消耗顺序冲突时谁先生效（`routingPriority`）。
///
///   - `Sticky`（默认）：会话粘滞 > 消耗顺序（同一会话继续留在原账号）；
///   - `Consumption`：消耗顺序 > 会话粘滞（队列首位变化时立即切到新首位）。
pub const KEY_ROUTING_PRIORITY: &str = "routingPriority";
/// 主力满载策略：有主次顺序的路由下主力提供商暂时满载时如何调度（`routingBusyPolicy`）。
///
///   - `Switch`（默认）：立即切换其他空闲提供商/账号；
///   - `QueuePrimary`：先在主力提供商内排队，队满、超时或故障/冷却时再溢流至备用。
pub const KEY_ROUTING_BUSY_POLICY: &str = "routingBusyPolicy";
/// 失败退避：转发失败的账号休息一会儿再回来（`routingFailoverBackoff`，默认开）
pub const KEY_ROUTING_FAILOVER_BACKOFF: &str = "routingFailoverBackoff";
/// 限流垫底（Sink）：还有额度时被 429 的账号排到队尾，**30 分钟后自动回到队列**，
/// 或提前成功转发一次即解除（`routingSink`，默认开）。
///
/// 数值以 `route_state::SINK_TTL_MS` 为准，别在这里写一个具体数字：从前这里是
/// 「轮一圈才回来」，而那个语义正是自锁的成因（429 沉底 → 排到队尾 → 轮不到 →
/// 没机会成功 → 永远解不开；实测国际版 11 个账号被逐个撞完后全部永久沉底）。
pub const KEY_ROUTING_SINK: &str = "routingSink";
/// 熔断开关（`routingBreakerEnabled`，默认关）
pub const KEY_ROUTING_BREAKER_ENABLED: &str = "routingBreakerEnabled";
/// 熔断阈值：连续失败多少次后熔断（`routingBreakerThreshold`）
pub const KEY_ROUTING_BREAKER_THRESHOLD: &str = "routingBreakerThreshold";
/// 熔断时长（秒）：熔断后过多久放行试一次（`routingBreakerTimeoutSeconds`）
pub const KEY_ROUTING_BREAKER_TIMEOUT: &str = "routingBreakerTimeoutSeconds";
/// 恢复阈值：熔断放行后要连续成功几次才算恢复（`routingBreakerSuccessThreshold`）
pub const KEY_ROUTING_BREAKER_SUCCESS: &str = "routingBreakerSuccessThreshold";
/// 供应商前缀模型名定向路由开关（`providerPrefixedModels`，默认关）
pub const KEY_ROUTING_PROVIDER_PREFIXED_MODELS: &str = "providerPrefixedModels";

pub const ROUTING_STRATEGY_ORDER: &str = "order";
pub const ROUTING_STRATEGY_ROTATE: &str = "rotate";
/// 家内轮询（`provider`）：家之间按优先级，同一家内部轮流用各账号。
///
/// 与「负载均衡」的差别在**轮转的边界**：这里家的先后固定（由优先级定），
/// 只有家内换人 —— 适合「想优先用某几家、又不愿把某一家的某个账号焊死」。
pub const ROUTING_STRATEGY_PROVIDER: &str = "provider";

pub const STICKY_OFF: &str = "off";
pub const STICKY_TURN: &str = "turn";
pub const STICKY_SESSION: &str = "session";
pub const STICKY_AUTO: &str = "auto";

pub const ROUTING_PRIORITY_STICKY: &str = "sticky";
pub const ROUTING_PRIORITY_CONSUMPTION: &str = "consumption";

pub const ROUTING_BUSY_POLICY_SWITCH: &str = "switch";
pub const ROUTING_BUSY_POLICY_QUEUE_PRIMARY: &str = "queue_primary";

/// 熔断阈值合法范围：1~20 次
pub const ROUTING_BREAKER_MIN_THRESHOLD: i64 = 1;
pub const ROUTING_BREAKER_MAX_THRESHOLD: i64 = 20;
/// 熔断时长合法范围：10~600 秒
pub const ROUTING_BREAKER_MIN_TIMEOUT: i64 = 10;
pub const ROUTING_BREAKER_MAX_TIMEOUT: i64 = 600;
/// 恢复阈值合法范围：1~10 次
pub const ROUTING_BREAKER_MIN_SUCCESS: i64 = 1;
pub const ROUTING_BREAKER_MAX_SUCCESS: i64 = 10;

/// 路由策略（`RouteStrategy` 的 Rust 形态；配置里存 `as_str`）
///
/// 三档：顺序优先（队列第 1 位接走所有请求）、负载均衡（逐请求轮换）、
/// 家内轮询（家之间按优先级、同一家内部轮流用各账号）。
/// 「余额优先（usage）」已下线（2026-10，按用户要求移除）—— 见 `from_id` 的兜底说明。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteStrategy {
    Order,
    Rotate,
    /// 家内轮询（本仓新增，上游没有）：轮转的边界收在「家」里面
    Provider,
}

impl RouteStrategy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Order => ROUTING_STRATEGY_ORDER,
            Self::Rotate => ROUTING_STRATEGY_ROTATE,
            Self::Provider => ROUTING_STRATEGY_PROVIDER,
        }
    }

    /// 配置值 → 策略。**未知值一律回落顺序优先**（与旧行为一致）。
    ///
    /// 已下线的 `"usage"`（余额优先）单独归到**负载均衡**而不是默认档：那种配置是
    /// 用户当初显式选的「谁空谁上」，语义上最接近的是「把负载摊开」（rotate），
    /// 静默退回「排第 1 的接走所有请求」会与他的本意相反。
    pub fn from_id(value: &str) -> Self {
        match value {
            ROUTING_STRATEGY_PROVIDER => Self::Provider,
            ROUTING_STRATEGY_ROTATE | "usage" => Self::Rotate,
            _ => Self::Order,
        }
    }
}

/// 会话粘性档位（`StickyMode`）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StickyMode {
    Off,
    Turn,
    Session,
    Auto,
}

impl StickyMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => STICKY_OFF,
            Self::Turn => STICKY_TURN,
            Self::Session => STICKY_SESSION,
            Self::Auto => STICKY_AUTO,
        }
    }

    pub fn from_id(value: &str) -> Self {
        match value {
            STICKY_SESSION => Self::Session,
            STICKY_TURN => Self::Turn,
            STICKY_OFF => Self::Off,
            _ => Self::Auto,
        }
    }

    /// 粘性记录的存活时长（毫秒）；`None` = 不粘（Off / Turn）
    pub fn ttl_ms(&self) -> Option<i64> {
        match self {
            Self::Auto => Some(5 * 60 * 1000),
            Self::Session => Some(6 * 60 * 60 * 1000),
            Self::Off | Self::Turn => None,
        }
    }
}

/// 生效优先级档位（`RoutingPriority`）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutingPriority {
    Sticky,
    Consumption,
}

impl RoutingPriority {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Sticky => ROUTING_PRIORITY_STICKY,
            Self::Consumption => ROUTING_PRIORITY_CONSUMPTION,
        }
    }

    pub fn from_id(value: &str) -> Self {
        match value {
            ROUTING_PRIORITY_CONSUMPTION => Self::Consumption,
            _ => Self::Sticky,
        }
    }

    /// 会话粘滞是否高于消耗顺序
    pub fn sticky_beats_order(&self) -> bool {
        matches!(self, Self::Sticky)
    }
}

/// 主力满载策略（`RoutingBusyPolicy`）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutingBusyPolicy {
    Switch,
    QueuePrimary,
}

impl RoutingBusyPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Switch => ROUTING_BUSY_POLICY_SWITCH,
            Self::QueuePrimary => ROUTING_BUSY_POLICY_QUEUE_PRIMARY,
        }
    }

    pub fn from_id(value: &str) -> Self {
        match value {
            ROUTING_BUSY_POLICY_QUEUE_PRIMARY => Self::QueuePrimary,
            _ => Self::Switch,
        }
    }

    /// 主力满载时是否先在主力内排队再溢流备用
    pub fn prefers_primary_queue(&self) -> bool {
        matches!(self, Self::QueuePrimary)
    }
}

/// 独立路由内单个提供商的账号消耗顺序来源（跟随提供商组 / 本路由手动）。
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AccountOrderMode {
    FollowGroup,
    Manual,
}

/// 账号路由设置（账号页「路由」区域）。转发层逐请求取一次快照
/// （`Copy`），改完设置下一个请求立即生效 —— 与超时 / 重试同一模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoutingSettings {
    pub strategy: RouteStrategy,
    pub sticky: StickyMode,
    pub priority: RoutingPriority,
    pub busy_policy: RoutingBusyPolicy,
    pub failover_backoff: bool,
    pub sink: bool,
    pub breaker_enabled: bool,
    pub breaker_threshold: i64,
    pub breaker_timeout_seconds: i64,
    pub breaker_success_threshold: i64,
    pub provider_prefixed_models: bool,
}

impl Default for RoutingSettings {
    fn default() -> Self {
        Self {
            strategy: RouteStrategy::Order,
            sticky: StickyMode::Auto,
            priority: RoutingPriority::Sticky,
            busy_policy: RoutingBusyPolicy::Switch,
            failover_backoff: true,
            sink: true,
            breaker_enabled: false,
            breaker_threshold: 5,
            breaker_timeout_seconds: 60,
            breaker_success_threshold: 2,
            provider_prefixed_models: false,
        }
    }
}

/// 路由设置的**部分**更新入参（`None` = 该项不动）
#[derive(Clone, Copy, Debug, Default)]
pub struct RoutingPatch {
    pub strategy: Option<RouteStrategy>,
    pub sticky: Option<StickyMode>,
    pub priority: Option<RoutingPriority>,
    pub busy_policy: Option<RoutingBusyPolicy>,
    pub failover_backoff: Option<bool>,
    pub sink: Option<bool>,
    pub breaker_enabled: Option<bool>,
    pub breaker_threshold: Option<i64>,
    pub breaker_timeout_seconds: Option<i64>,
    pub breaker_success_threshold: Option<i64>,
    pub provider_prefixed_models: Option<bool>,
}

// ─── 长度截断的自动续写（autoContinue / autoContinueMaxRounds）─────────
//
// 判据、执行链与代价口径都在 `core::upstream::continuation`（六条判据、两道停机
// 条件都写在那个模块头），这里只存「开不开」与「最多续几轮」两个数。
//
// ── 为什么是两个键，而不是一个 off/1/3/8 的档位 ──────────────
// 「要不要续」与「最多问几轮」是两个独立的选择：只想多问一次（省额度）与
// 愿意问满，都发生在「要开」这个前提之下。合成一个枚举会把「关掉」这个**默认态**
// 塞进某个数字里 —— 于是配置里出现两种表达同一件事的写法（0 与 off），
// 而它们将来各走各的路只是时间问题。

/// 「上游说到一半就停、网关自己把它问完」开关的键（config.json 键，判据见
/// `core::upstream::continuation`）。
///
/// **默认关闭**，与 `stripNewlineKeepalive` 同一取向，但代价的方向不同：那条
/// 丢帧改的是「客户端看到哪些字节」，本条多花的是**真金白银的上游往返** ——
/// 续写的每一轮都带着前几轮的全部历史，一轮的成本不覆盖前一轮（合并口径见
/// `core::upstream::continuation` 的模块头）。改可观测行为 + 花额度，两条各自
/// 都够格让默认值取关。
///
/// 开着时是否真的续，还要过六条判据（**工具轮永不续**排在最前，那是客户端的
/// 执行权）；关掉时调用侧根本不包装，下发字节与接入前逐字一致。留一个在线开关
/// 的理由与 `/api/keepalive-strip` 相同 —— 「在真流量上验一次、不对立刻撤回」
/// 不该需要重新构建镜像（见 `api::auto_continue`）。
///
/// 部署级兜底：配置里没有这个键时读环境变量 `AGENT2API_AUTO_CONTINUE`
/// （`1` / `true` / `on` 才算开启，其余含空值都算关，判据与
/// `AGENT2API_STRIP_NEWLINE_KEEPALIVE` 共用同一份实现，见
/// `parse::env_auto_continue`）—— Docker 部署想从第一次启动就打开的，
/// 不必先进面板点一次开关。
pub const KEY_AUTO_CONTINUE: &str = "autoContinue";

/// 自动续写的**轮数上限**（config.json 键）：一次请求最多「再问一次」几回。
///
/// 两道停机条件里它是**硬保险**：另一道（相似度闸）判的是「续出来的这段是不是
/// 上一段的复读」，阈值 0.5 是软判据，卡在边缘上的文本照样过得去。上限本身就是
/// 那条续写链的次数，所以设多大都不构成死循环 —— 这个数管的只是一件成本问题
/// （见 [`AUTO_CONTINUE_MAX_ROUNDS`]），分工见 `core::upstream::continuation` 的模块头。
///
/// 环境变量兜底 `AGENT2API_AUTO_CONTINUE_MAX`：非整数或越界都算「没配」，
/// 与文件侧同一口径（**回落默认而不是夹紧**，理由见 `parse` 模块头）。
pub const KEY_AUTO_CONTINUE_MAX_ROUNDS: &str = "autoContinueMaxRounds";

/// 轮数上限默认值：3 轮 —— 参考实现（社区件 Trae2api-cn 的 `continuation.py`）
/// 的默认值，也符合「一次腰斩通常一问就补完」的实测形状；与
/// `DEFAULT_RETRY_COUNT` 那个「先试三次」是同一个量级的取向。
pub const DEFAULT_AUTO_CONTINUE_MAX_ROUNDS: i64 = 3;

/// 轮数下限：1，**不收 0**。
///
/// 开着开关却一轮都不续，与「关掉开关」是同一件事；把这个状态留在配置里只会
/// 让人以为功能生效了。想关就去关 [`KEY_AUTO_CONTINUE`]，不要用数字表达关闭
/// （与 `retryCount` 那档相反：那里的 0 是「不重发、直接换号」的真实行为）。
pub const AUTO_CONTINUE_MIN_ROUNDS: i64 = 1;

/// 轮数上限：8。
///
/// 每多一轮都是一次完整的上游往返（含前几轮全部历史的 prompt），第 9 轮起
/// 边际收益远低于代价；而「续到第八轮还没说完」实际意味着这条链在复读，
/// 该停的是它而不是继续加预算。
pub const AUTO_CONTINUE_MAX_ROUNDS: i64 = 8;

/// 自动续写的**部分**更新入参（`None` = 该项不动）。
///
/// 形状与 `RoutingPatch` 相同（开关 + 若干个有界整数一起写），存在的理由是
/// **一次 PUT 只落一次盘**：两项各写一次会留出「开关已开、上限还是旧值」的
/// 半套状态，而这两项要一起读才有意义。
#[derive(Clone, Copy, Debug, Default)]
pub struct AutoContinuePatch {
    /// 开关（`None` = 该项不动）
    pub enabled: Option<bool>,
    /// 轮数上限（`None` = 该项不动）。调用方须先按
    /// `AUTO_CONTINUE_MIN_ROUNDS..=AUTO_CONTINUE_MAX_ROUNDS` 校验过。
    pub max_rounds: Option<i64>,
}
