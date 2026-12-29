use serde_json::{Map, Value};

use super::*;

/// 运行期生效的配置快照。
///
/// 字段是「本切片真正会用到的」子集，其余未知字段留在 `raw` 里原样保留，
/// 写盘时一起回写。
#[derive(Clone, Debug, Default)]
pub struct RuntimeConfig {
    /// 顶层旧字段 `apiKey` 的**磁盘原值**（从本轮改造起可能是 `enc1:` 信封）。
    /// 唯一读者是 `masked_api_key`，解密也在那里 —— 为什么不在快照构建期解，
    /// 见那个函数的说明。
    pub(super) api_key: Option<String>,
    pub(super) locale: String,
    pub(super) default_model: String,
    pub(super) last_request_model: Option<String>,
    /// 保留期设置（只剩事件日志一项；请求日志 / 按天聚合已全量保留）。
    ///
    /// 为什么解析进字段而不是让调用方每次去 `raw` 里翻：保留期要被**每次写日志**
    /// 取用（回调形式），从 `Value` 里逐个取值要处理类型不符、缺字段、范围夹紧，
    /// 放在这里解析一次即可；`raw` 仍是写盘时的唯一底稿。
    pub(super) retention: RetentionSettings,
    /// 六条间隔型定时任务的开关与间隔（设置页「定时任务」区域）。
    ///
    /// 与保留期同一理由：凭证维护与模型刷新的循环**每一轮都要重读**它
    /// （改完设置下一轮生效，不重启进程），从 `Value` 里翻一次要处理一堆
    /// 类型与范围判定，解析一次存下来最省事。
    pub(super) scheduled: ScheduledSettings,
    /// 请求重试的次数与间隔（设置页「通用 → 请求重试」区域）。
    ///
    /// 与保留期同一理由：转发层**每次重试判定**都要取它（改完设置下一个
    /// 失败请求就用新值，不重启进程），解析一次存下来最省事。
    pub(super) retry: RetrySettings,
    pub(super) error_policy: std::sync::Arc<error_policy::ErrorPolicySnapshot>,
    pub(super) parallel_policy: std::sync::Arc<parallel_policy::ParallelPolicySnapshot>,
    /// 上游请求的四项超时（设置页「通用 → 请求超时」区域）。
    ///
    /// 与 retry 同一理由：转发层**每次发送 / 每次分片**都要取它（改完设置
    /// 下一个请求就用新值，不重启进程），解析一次存下来最省事。
    pub(super) timeouts: TimeoutSettings,
    /// 排队等待的次数与单次时长（设置页「通用 → 排队等待」区域）。
    ///
    /// 与 timeouts 同一理由：走排队制的适配器**每次遇到排队**都要取它
    /// （改完设置下一个请求就用新值，不重启进程），解析一次存下来最省事。
    pub(super) queue: QueueSettings,
    /// ZCode 验证码令牌池的补货节奏（设置页「网关 → 验证码令牌池」区域）。
    ///
    /// 与 queue 同一理由：stats 端点**每次被铸造器轮询**都要取它（改完设置
    /// 下一轮就生效，不重启进程），解析一次存下来最省事。
    pub(super) captcha_pool: CaptchaPoolSettings,
    /// 会话图片压缩（设置页「网关 → 图片压缩」区域）。
    ///
    /// 与 timeouts 同一理由：转发层**每次发送前**都要取它（改完设置下一个
    /// 请求就生效，不重启进程），解析一次存下来最省事。默认开，见
    /// `KEY_IMAGE_COMPRESS_ENABLED` 的取舍说明。
    pub(super) image_compress: ImageCompressSettings,
    /// 余额自动查询全局调度策略（设置页「网关 → 余额自动查询调度」与账号页快捷入口）。
    pub(super) usage_schedule: UsageScheduleSettings,
    /// 账号路由的策略 / 粘性 / 退避 / 垫底 / 熔断（账号页「路由」区域）。
    ///
    /// 与 timeouts 同一理由：转发层**每次选路**都要取它（改完设置下一个
    /// 请求就生效，不重启进程），解析一次存下来最省事。
    pub(super) routing: RoutingSettings,
    pub(super) routing_profiles: std::sync::Arc<RoutingProfiles>,
    pub(super) compact_routes: std::sync::Arc<compact_routes::CompactRoutesSnapshot>,
    pub(super) safeguards: std::sync::Arc<safeguards::SafeguardsSettings>,
    pub(super) runtime_capacity: std::sync::Arc<runtime_capacity::CapacitySnapshot>,
    pub(super) title_routes: std::sync::Arc<title_routes::TitleRoutesSnapshot>,
    pub(super) client_identification: std::sync::Arc<client_identification::ClientIdentificationSnapshot>,
    pub(super) vision_compat: std::sync::Arc<vision_compat::VisionSnapshot>,
    pub(super) account_sort: std::sync::Arc<AccountSortSettings>,
    pub(super) provider_groups: std::sync::Arc<ProviderGroupsSettings>,
    pub(super) model_rules: std::sync::Arc<crate::server::core::model_rules::ModelRules>,
    pub(super) custom_providers: std::sync::Arc<Vec<Value>>,
    /// 事件日志的保存目录（原始配置值；None = 未设置，用配置目录）。
    /// 低频字段（启动 + 设置页读写），不值得为它发明解析层，存原始值即可。
    pub(super) log_dir: Option<String>,
    /// 请求日志的保存目录（原始配置值；None = 未设置）
    pub(super) request_stats_dir: Option<String>,
    /// 调试模式原始报文的保存目录（原始配置值；None = 未设置）
    pub(super) debug_dir: Option<String>,
    /// 调试模式档位（关闭 / 仅错误 / 全部）。
    pub(super) debug_mode: DebugMode,
    /// 规则在配置读取 / 保存时编译，请求间共享，同一次转发使用完整快照。
    pub(super) sanitize: SanitizeSettings,
    pub(super) privacy: privacy_config::PrivacyConfigSnapshot,
    /// 开发者角色兼容开关（设置页「网关 → 开发者角色兼容」）。
    ///
    /// 与 `sanitize_fingerprints` 同一理由：转发层**每次发送前**都要判一次
    /// （改完开关下一个请求就生效，不重启进程），解析一次存下来最省事。
    /// 语义与默认值见 `KEY_DEVELOPER_ROLE_COMPAT`。
    pub(super) developer_role_compat: bool,
    /// 第三方模型回答完自动折叠过程开关（设置页「网关 → 第三方模型回答完自动折叠过程」）。
    ///
    /// 与 `developer_role_compat` 同一理由：协议重建层在每次下发 Responses 事件前
    /// 判一次（改完下一个请求就生效，不重启进程），解析一次存下来最省事。
    /// 语义与默认值见 `KEY_THIRD_PARTY_REASONING_COLLAPSE`。
    pub(super) third_party_reasoning_collapse: bool,
    /// **Cline 转发头的逐键覆盖**（设置页「Cline 伪装头」）。
    ///
    /// 存的只是**用户改过的键**（覆盖表），默认值硬编码在
    /// `core::providers::cline::headers`（与官方客户端形态对齐的那一套）。
    /// 与 `debug_mode` 同一理由：Cline 适配器**每次构造上游请求**都要取它
    /// （改完下一个请求就生效，不重启进程），解析一次存下来最省事。
    /// 值语义：非空 = 按键覆盖/新增；空串 = 这个头不发（显式删除）。
    pub(super) cline_upstream_headers: std::collections::BTreeMap<String, String>,
    /// 网关面（`/v1/*`）跨域访问开关（设置页「安全 → 网关跨域访问」）。
    ///
    /// 与 `debug_mode` 同一理由：CORS 中间件逐请求判一次（改完开关下一个请求就
    /// 生效，不重启进程），解析一次存下来最省事。默认 `false`，见 `KEY_CORS_ENABLED`。
    /// 只作用于网关面，面板路由不受它影响。
    pub(super) cors_enabled: bool,
    /// 配额查询 API 是否允许访问，默认 `false`，见 `KEY_QUOTA_API_ENABLED`。
    pub(super) quota_api_enabled: bool,
    /// 管理员登录开启后是否允许不受限 API Key 访问普通管理接口，默认 `false`。
    pub(super) allow_api_key_management: bool,
    /// AI 助手配置（助手页「助手设置」抽屉：默认行为 / 系统提示词 / 工具勾选）。
    ///
    /// 与 `prompt` 同一模式：低频读取 + 整块进出（只有助手页的设置抽屉与对话
    /// 入口取它），解析一次存下来即可。整块存在一个配置键下（见
    /// `assistant_config` 模块头）。
    pub(super) assistant: AssistantConfig,
    /// 「丢弃保活换行分片」开关（`/api/keepalive-strip`，默认关）。
    ///
    /// 与 `sanitize_fingerprints` 同一理由：装配下发策略时每轮都要问一次，
    /// 解析一次存下来最省事。**它不替代能力位**：真正丢不漏是
    /// 「适配器声明 × 本开关」两者相与（见
    /// [`crate::server::core::upstream::sse::FramePolicy::assembled`]）。
    pub(super) strip_newline_keepalive: bool,
    /// 「长度截断自动续写」开关（`/api/auto-continue`，默认关）。
    ///
    /// 与 `strip_newline_keepalive` 同一理由：转发层**每个请求**都要问一次
    /// 「这一轮要不要包装成续写链」（改完下一个请求就生效，不重启进程），
    /// 解析一次存下来最省事。判据与代价口径在
    /// [`crate::server::core::upstream::continuation`]，本模块只存取开关。
    pub(super) auto_continue: bool,
    /// 续写的轮数上限（`autoContinueMaxRounds`，默认 3、合法 1~8）。
    ///
    /// 与 `auto_continue` 同一理由（逐请求取一次），且**必须与开关一起解析**：
    /// 续写链两道停机里这是那道硬保险（相似度闸是软判据），读侧越界回落默认
    /// （不夹紧），写侧由 `api::auto_continue` 拦成 400 —— 两侧共用
    /// `AUTO_CONTINUE_MIN/MAX_ROUNDS`。
    ///
    /// 出厂值只由 `build()` 给：本结构的 `Default` 是派生的，那个 0 与
    /// `locale` / `default_model` 那两条派生的空串一样，**都不是出厂值**，
    /// 只服务 `Debug` 与占位构造（真正读默认值请走 `auto_continue_max_rounds()`
    /// 那条轻量读取，未初始化时它自己会走 `parse` 的兜底）。
    pub(super) auto_continue_max_rounds: i64,
    /// 面板机器人校验开关（设置页「账户 → 机器人校验」，ALTCHA proof-of-work）。
    ///
    /// 与 `debug_mode` 同一理由：登录 / 注册端点逐请求判一次（改完开关下一个
    /// 请求就生效），解析一次存下来最省事。默认 `true`，见 `KEY_CAPTCHA_ENABLED`；
    /// 配置项缺失时可由环境变量 `AGENT2API_CAPTCHA_ENABLED` 兜底（默认 1 开、0 关）。
    ///
    /// **分两端的两个值**：桌面壳与 headless 共用同一个后端，但暴露面不同 ——
    /// 桌面端是本机（可能外加局域网），headless 是真实网络。两个开关各自独立，
    /// 调用方按 `ServerState.local_panel` 取对应的那一个。
    pub(super) captcha_desktop: bool,
    pub(super) captcha_web: bool,
    /// models.dev 模型元数据开关（设置页「通用 → models.dev 模型元数据」）。
    ///
    /// 它是「这个模型的能力/档位能不能由社区库补」的**联网**总闸，默认 `true`
    /// （见 `KEY_MODELS_DEV_ENABLED`）。低频读取（只在模型元数据刷新发起时问
    /// 一次），与 `captcha_enabled` 同一模式解析一次存下来。
    pub(super) models_dev_enabled: bool,
    /// 系统提示词设置（设置页「网关 → 系统提示词」）。
    ///
    /// 与 `sanitize_fingerprints` 同一理由（转发层逐请求取一次，改完下一个请求
    /// 生效），另外多一件事：**提示词文件在构造快照时就读完**（见 `prompt_from`），
    /// 于是转发热路径上一次磁盘 IO 都没有；文件读不到时这里已经是「内置默认 +
    /// 一条原因」的形态，转发层不必再处理失败路径。
    pub(super) prompt: PromptSettings,
    /// 「软件更新」的出网线路（`updateProxy`：None = 直连，默认）。
    ///
    /// 存的是归一后的配置对象（与账号代理同一形状），解析交给
    /// `core::proxies::resolve_account_proxy`（同一条路）。低频字段（每次
    /// 检查 / 下载发起时读一次），不值得为它发明解析层，存原始值即可。
    pub(super) update_proxy: Option<Value>,
    /// 正式版与 beta 的关注策略；与当前安装版本无关。
    pub(super) update_channels: UpdateChannels,
    /// 磁盘上那份 JSON 对象（含未知字段），写盘时的全量底稿
    pub(super) raw: Map<String, Value>,
}

impl RuntimeConfig {
    pub(crate) fn error_policy_snapshot(&self) -> std::sync::Arc<error_policy::ErrorPolicySnapshot> {
        self.error_policy.clone()
    }

    pub(crate) fn parallel_policy_snapshot(&self) -> std::sync::Arc<parallel_policy::ParallelPolicySnapshot> {
        self.parallel_policy.clone()
    }

    /// 当前是否存在启用的 Key 配置（含旧字段和环境变量）；不表示模型可免鉴权。
    pub fn api_key_set(&self) -> bool {
        !self.active_api_keys().is_empty()
    }

    /// 当前启用的 Key 配置；保留不可解密记录，防止管理准入误判为无 Key。
    pub fn active_api_keys(&self) -> Vec<String> {
        crate::server::core::api_keys::active_keys_from(&self.raw)
    }

    /// 计费接口语言（Accept-Language）
    pub fn locale(&self) -> &str {
        &self.locale
    }

    /// 默认模型
    pub fn default_model(&self) -> &str {
        &self.default_model
    }

    /// 最近一次实际转发的模型（账号页「模型」筛选的默认值）
    pub fn last_request_model(&self) -> Option<&str> {
        self.last_request_model.as_deref()
    }

    /// 调试模式是否开启（`errors_only` 或 `all` 均返回 true，兼容旧布尔口径）
    pub fn debug_mode(&self) -> bool {
        self.debug_mode.is_enabled()
    }

    /// 当前调试模式三档（关闭 / 仅错误 / 全部）
    pub fn debug_mode_level(&self) -> DebugMode {
        self.debug_mode
    }

    /// 出站指纹脱敏是否开启（转发层每次发送前判一次，见字段说明）
    pub fn sanitize_fingerprints(&self) -> bool {
        self.sanitize.enabled
    }

    /// 开发者角色兼容是否开启（转发层每次发送前判一次，见字段说明）
    pub fn developer_role_compat(&self) -> bool {
        self.developer_role_compat
    }

    /// 第三方模型回答完自动折叠过程是否开启（协议重建层每次下发前判一次，见字段说明）
    pub fn third_party_reasoning_collapse(&self) -> bool {
        self.third_party_reasoning_collapse
    }

    /// 会话图片压缩设置（转发层每次发送前取一份 `Copy` 快照，见字段说明）
    pub fn image_compress_settings(&self) -> &ImageCompressSettings {
        &self.image_compress
    }

    /// 网关面（`/v1/*`）跨域访问是否开启（CORS 中间件逐请求判一次，见字段说明）
    pub fn cors_enabled(&self) -> bool {
        self.cors_enabled
    }

    /// 配额查询 API 是否允许访问（默认关闭）。
    pub fn quota_api_enabled(&self) -> bool {
        self.quota_api_enabled
    }

    /// 持久化配置中是否允许不受限 API Key 访问普通管理接口（默认关闭）。
    pub fn allow_api_key_management(&self) -> bool {
        self.allow_api_key_management
    }

    /// 「丢弃保活换行分片」开关（与能力位相与后才生效，见字段说明）
    pub fn strip_newline_keepalive(&self) -> bool {
        self.strip_newline_keepalive
    }

    /// 「长度截断自动续写」开关（判据见
    /// [`crate::server::core::upstream::continuation`]，见字段说明）
    pub fn auto_continue(&self) -> bool {
        self.auto_continue
    }

    /// 自动续写的轮数上限（解析时已按 `AUTO_CONTINUE_MIN_ROUNDS..=AUTO_CONTINUE_MAX_ROUNDS`
    /// 收口，见字段说明）
    pub fn auto_continue_max_rounds(&self) -> i64 {
        self.auto_continue_max_rounds
    }

    /// 面板机器人校验开关（登录 / 注册端点逐请求判一次）。
    ///
    /// `local_panel = true` 取桌面端那项，否则取网页端那项 —— 与
    /// `ServerState.local_panel` 的语义一致（桌面壳恒 true，headless 恒 false）。
    pub fn captcha_enabled(&self, local_panel: bool) -> bool {
        if local_panel {
            self.captcha_desktop
        } else {
            self.captcha_web
        }
    }

    /// 两端各自的开关（设置页渲染两张开关用）。
    pub fn captcha_settings(&self) -> (bool, bool) {
        (self.captcha_desktop, self.captcha_web)
    }

    /// models.dev 模型元数据的**联网刷新**开关（`core::model_meta::refresh` 读）。
    pub fn models_dev_enabled(&self) -> bool {
        self.models_dev_enabled
    }

    /// 系统提示词设置（界面 / 日志用；转发层要的是下面的借用视图）
    pub fn prompt_settings(&self) -> &PromptSettings {
        &self.prompt
    }

    /// 转发层要的**提示词决定**：全局默认 + 各家覆盖的借用视图。
    ///
    /// 借用而不是克隆：文本可能有几百行，而本方法在**每个请求**上调用一次
    /// （`upstream::forward` 取快照），克隆一份纯属浪费。生命周期绑在
    /// `&self` 上 —— 调用方必须让快照活过整条转发链（见 `upstream::forward`
    /// 里那个 `config` 局部变量的说明）。
    pub fn prompt_plan(&self) -> crate::server::core::prompt::PromptPlan<'_> {
        crate::server::core::prompt::PromptPlan::new(
            crate::server::core::prompt::PromptChoice {
                mode: self.prompt.mode,
                text: &self.prompt.text,
                source: self.prompt.source,
            },
            &self.prompt.providers,
            &self.prompt.rules,
            self.prompt.rules_configured,
        )
    }

    /// 掩码后的 API Key，格式照抄 server.mjs 920 行：前 6 后 4。
    /// 短 key 会前后重叠 —— Node 的 slice(0,6)/slice(-4) 也是这样，保持一致。
    ///
    /// ── 为什么在**这里**解密，而不在快照构建期或写侧 ─────────────
    /// `apiKey` 从本轮改造起可能是 `enc1:` 信封（顶层旧字段的原地加密迁移见
    /// `core::legacy_api_key`），所以掩码前必须先按 `api_keys` 的口径解出明文 ——
    /// 直接掩码密文，界面上会显示成 `enc1:b...xxxx`，看起来像 Key 被换掉了。
    /// 位置放在掩码这一层而不是 `build`：`build` 在 `config::init` 里跑，那时
    /// 日志库还没装（见 `save_raw` 的说明），「密钥文件丢了、这把 Key 解不开」那条
    /// 一次性降级告警只会落在控制台上（桌面形态下用户根本看不到）；本方法由界面
    /// （GET /api/config）调用，那时日志已入库。顺带让启动极早期不做任何解密动作。
    pub fn masked_api_key(&self) -> Option<String> {
        let stored = self.api_key.as_ref().filter(|key| !key.is_empty())?;
        let key = crate::server::core::api_keys::stored_plaintext(stored);
        let head: String = key.chars().take(6).collect();
        let total = key.chars().count();
        let tail: String = key.chars().skip(total.saturating_sub(4)).collect();
        Some(format!("{head}...{tail}"))
    }

    /// 原始 JSON 底稿（后续切片读自定义字段用）
    pub fn raw(&self) -> &Map<String, Value> {
        &self.raw
    }
}

