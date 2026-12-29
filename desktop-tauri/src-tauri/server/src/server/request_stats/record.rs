//! 请求统计的数据类型与 JSON 契约（唯一事实来源）。
//!
//! ── 字段名为什么逐个写 `#[serde(rename)]` ─────────────────────
//! 前端的统计报表与「模型请求日志」直接读这些键名，所以字段名**就是契约**。
//! 这里不用 `rename_all = "camelCase"` 而是逐字段显式写出：改动字段名时
//! diff 里必然出现 `rename` 那一行，不会因为「顺手调整 rename 策略」而
//! 静默改掉线上格式。
//!
//! ── `RequestEntry` 的序列化用途变了，但键名契约没变 ──────────
//! 改造前它整体序列化成 JSONL 的一行落盘；现在明细进 `requests` 表的**列**
//! （每字段一列，见 `db/schema.rs`），序列化只剩两个用途：
//!   - `report::entry_json` 把它转成 `/api/stats/requests` 的响应行
//!     （前端读的就是这套键名，所以 `rename` 一个都不能少）；
//!   - 迁移项解析**旧文件**（`parse_requests_jsonl`）反序列化回来。
//! 换句话说：它现在是「API 契约 + 旧格式解析器」，不再是落盘格式。
//!
//! ── 为什么读入侧全字段带 `default` ───────────────────────────
//! 两个地方要靠它容错，都还在生效：
//!   - **旧文件解析**（迁移项）：旧文件里的行可能跨好几个版本，
//!     缺少新字段的旧行必须还能读进来（缺的按 0 / 空算），否则升级一次
//!     就会把用户已有的曲线整段丢掉；
//!   - **聚合的三个 JSON 列**（`model_tokens` / `provider_stats` /
//!     `account_stats`）：整体读写，条目结构也可能随版本增加列，
//!     `default` 让「多一个键」不至于让整列解析失败。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::source::{ApiKeyAccum, ClientAccum, ClientIpAccum, RequestSource, SOURCE_STATS_VERSION};

/// `request_raw` 的留存条数上限；正文完整保存，仅淘汰最旧的记录。
pub const MAX_RAW_ROWS: usize = 1000;

/// 查询分页的默认条数与上限。
/// 两个常量都被 `RequestStats::query_requests`（路由 `/api/stats/requests`）
/// 与 `api::stats_api` 的 `limit` 解析使用。
pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 500;

/// 模型名的长度上限（字符数）。
///
/// 两处用同一个数，缺一不可：
///   - **入口**：请求体的 `model` 超过它直接 400（`api::pipeline::resolve_model`），
///     不进路由组 / 目录 / 相近模型提示（后者是 O(n·m) 的编辑距离），也不往转发层送；
///   - **入库**：没走那道门的写入方（本机直连采集、插件上报的用量……）由
///     `NewRequestEntry::normalize` 截到它。
///
/// 为什么必须有：网关面关了 `DefaultBodyLimit`，而 `model` 原样进 `requests` 的
/// 两个名列与当天聚合行 —— 没有上限时，一条被拒的请求也能把任意长的串写进统计库，
/// 此后每次记账都要把带着它的聚合行整行读出再写回。256 与
/// `config::routing_profiles::normalize_model` 的模型名上限同值；真实模型 id 一般
/// 几十个字符（自定义提供商的模型 id 上限是 128，见 `core::custom_providers`）。
pub const MAX_MODEL_CHARS: usize = 256;

/// 一条请求日志。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestEntry {
    /// 请求发起时刻（毫秒 Unix 时间戳）
    pub ts: i64,
    /// 本条请求的关联 id（调试模式的原始报文按它关联，见 `core::debug_traffic`）。
    ///
    /// 旧行没有这个键（本字段引入前落盘的），`default` 读成空串 ——
    /// 前端据此不显示「详情」入口。
    #[serde(default)]
    pub id: String,
    pub model: String,
    #[serde(rename = "accountId", default)]
    pub account_id: String,
    #[serde(rename = "accountName", default)]
    pub account_name: String,
    /// HTTP 状态码；还没发出请求就失败时用 0
    #[serde(default)]
    pub status: i64,
    #[serde(rename = "durationMs", default)]
    pub duration_ms: i64,
    /// 上游首帧到达相对请求开始的耗时（毫秒）。
    ///
    /// 与 OmniProxy 请求日志的 `ttfb_ms` 同义：把「等上游出首字」与「生成
    /// 完整段内容」两段耗时分开 —— 只有 durationMs 时，一个 30 秒的请求
    /// 看不出是上游慢还是内容长。
    ///
    /// ── 为什么是 `Option`（null）而不是 0 ─────────────────────────
    /// 「没测到」与「测到了 0ms」是两回事。None 只出现在「全程没有任何帧
    /// 到达」的请求上（转发前就失败）；中途断流的失败请求**照记** ——
    /// 它确实收到过首帧，首响与「这条是不是失败」无关（首响是计时，
    /// 不是消耗，与「失败清零 token」的口径不同）。
    /// 旧版本写出的行没有这个键，`default` 读成 None，前端显示「-」。
    #[serde(rename = "firstResponseMs", default)]
    pub first_response_ms: Option<i64>,
    /// 尝试次数（含首次），恒 ≥1
    #[serde(default = "one")]
    pub attempts: i64,
    /// 错误摘要，成功为 null
    #[serde(default)]
    pub error: Option<String>,
    #[serde(rename = "promptTokens", default)]
    pub prompt_tokens: i64,
    #[serde(rename = "completionTokens", default)]
    pub completion_tokens: i64,
    #[serde(rename = "totalTokens", default)]
    pub total_tokens: i64,
    #[serde(rename = "cacheReadTokens", default)]
    pub cache_read_tokens: i64,
    /// 上游按请求上报的**积分消耗**（例如 WorkBuddy 的 `usage.credit`）。
    ///
    /// 与 token 四列的差别：这是**计费读数**而不是整数计数，可以为小数
    /// （实测 WorkBuddy 在 0.03～0.31 之间），所以存储成可空的 REAL。
    /// `None` = 这一家没上报（旧行、不提供该读数的提供商，或失败的请求），
    /// 与「上报了 0」是两件事 —— 前端对前者显示「—」，对后者显示「0」。
    #[serde(rename = "credit", default)]
    pub credit: Option<f64>,
    /// 实际承载本次请求的 provider id（架构文档 §3.6）。
    ///
    /// ── 为什么是 `String` + 空串而不是 `Option<String>` ─────────
    /// 与 `accountId` / `accountName` 同一套「空串就是没有」的存储契约：
    /// 「旧版本写出的行没有这个键」「转发链一次都没发出去（选路前就失败）」
    /// 这两种情况在语义上都是「不知道是哪家承载的」，让它们收敛成同一个值，
    /// 下游（按 provider 聚合、API 透出、前端降级）就不必分三路判断。
    /// 空串在聚合层归入「未知」组，展示层显示「—」，**不给旧数据猜值**
    /// （旧数据全部来自单上游时代也不许补 workbuddy：那是猜，不是事实）。
    ///
    /// ── 为什么没有 `rename` 而只加 `default` ────────────────────
    /// 序列化出来的键名就是 `provider`，与字段名相同（本文件的 `rename` 都出现在
    /// 两者不一致的字段上）。`default` 保证缺键的旧行照常读入；空值**照给**
    /// （与 `accountId` / `accountName` 同一形态：键恒在、空串表示没有），
    /// 于是「有没有这个键」不再是前端要判的第三种情况。
    #[serde(default)]
    pub provider: String,
    /// **下游请求的**模型名（客户端请求体里的原值，映射 / 默认注入生效前；
    /// 空串 = 客户端没点名，或该行来自还没有此字段的旧版本）。
    ///
    /// 请求日志用它与 `upstreamModel` 分两行展示「⬆️ 转发的什么 / ⬇️ 请求的
    /// 什么」。**不要**把它与 `model` 混用：`model` 是请求侧的解析名（默认回落
    /// 已生效；映射不改写它 —— 映射语义重做后改写下沉到发送侧按家进行，见
    /// `pipeline::resolve_model` 的说明），客户端点名映射别名时它就是别名本身。
    #[serde(rename = "clientModel", default)]
    pub client_model: String,
    /// 实际发给上游的模型名（映射 + 备援按家改写后的最终值；空串 =
    /// 一次都没发出去就失败了，或该行来自还没有此字段的旧版本）。
    ///
    /// 与 `model` 的差别只在「改写发生过」时出现：下游请求 `gpt-4o` 映射到
    /// `deepseek-v4-pro`、或请求名经备援落到别家时，`model` 记请求侧解析名，
    /// 这里记上游真正收到、也真正认识的名字。
    ///
    /// **报表按模型聚合以本字段为统计键**（空串回落 `model`，见
    /// `fold_into_daily` 的 `model_stat_key`）：映射只是代名，实际请求的仍是
    /// 上游那一个模型，用量要记在真名名下 —— 否则同一个上游模型会在
    /// 「模型用量」里拆成「真名 + 各家别名」好几行。
    #[serde(rename = "upstreamModel", default)]
    pub upstream_model: String,
    /// **下游请求体里**客户端显式指定的思考等级（如 `max`；空串 = 没指定，
    /// 或该行来自还没有此列的旧版本）。识别键与归一规则见
    /// `core::model_rules::reasoning::read_client_level`。
    ///
    /// 请求日志的模型列用它给下游模型名带上 `(等级)` 后缀；与 `upstream_reasoning`
    /// 分开记，是因为「客户端要的档位」与「实际发给上游的档位」是两个读数
    /// （客户端没指定时映射绑定可以补一个；承载家也可能归并档位）。
    #[serde(rename = "clientReasoning", default)]
    pub client_reasoning: String,
    /// **实际随上游请求发出**的思考等级（空串 = 没有等级随行：客户端没指定且
    /// 映射没绑、「关闭思考」档、或一次都没发出去就失败了；或该行来自还没有
    /// 此列的旧版本）。客户端显式指定的等级字段原样随发送体上行（网关不删
    /// 客户端字段），对每一家都算「实际随请求发出的等级」。采集口径见
    /// `core::upstream::payload::send_body` —— 与 `upstream_model` 同点同时采集。
    #[serde(rename = "upstreamReasoning", default)]
    pub upstream_reasoning: String,
    /// **每一次上游尝试的明细**（`[{provider, status, error}]`，按发生顺序）。
    ///
    /// ── 与 `attempts` 的关系（这是本字段存在的全部理由）────────────
    /// `attempts` 只回答「试了几次」，`provider` 只回答「最后是谁扛的」——
    /// 中间那几轮换了谁、为什么换，在改造前**没有任何落点**，所以请求日志的
    /// 「重试」列只能显示一个没有信息量的「重试」标记。本字段就是那段历史。
    ///
    /// 条数上限：采集侧保证 `attempt_details.len() <= attempts`，而 `attempts`
    /// 的上界是 `MAX_ROUTE_ATTEMPTS + 1`（100+1）。采集侧另有
    /// `MAX_ATTEMPT_DETAILS`（24）的体积闸 —— 截断时明细会比 `attempts` 短，
    /// 前端据此显示「只保留前 N 条」（见 requests-panel）。
    ///
    /// ── 为什么存 JSON 文本列而不是拆表 ──────────────────────────
    /// 它是「一条明细的附属历史」，**整体读写**（写入时整份给、读取时整份取），
    /// 没有任何按单次尝试查询的需求。拆一张 `request_attempts` 表要引入
    /// 外键、级联删除与分页 join，而收益只是「能 SQL 查某一次尝试」——
    /// 那是排障场景，`sqlite3` 里对 JSON 列用 `json_each` 一样能查。
    /// 与 `request_daily` 的三个 `*Stats` JSON 列同一取舍（见 schema.rs）。
    ///
    /// ── 旧行怎么办 ──────────────────────────────────────────────
    /// `default` 读成空表：旧行没有这个键，空表是「不知道明细」，与「一次都没试」
    /// 不是一回事，但展示层对两者的处理相同（重试链为空时该列只在有敏感词命中
    /// 时才有内容）。与 `provider` 的空串同一约定：**不给旧数据猜值**。
    #[serde(rename = "attemptDetails", default)]
    pub attempt_details: Vec<AttemptDetail>,
    /// **选路决策快照**（`{strategy, sticky, stickyHit, picked, ordered[], blocked[]}`）。
    ///
    /// 「路由回放」的数据源：请求详情页按它画「当时为什么这么排」—— 与
    /// `attemptDetails` 互补，那边回答「试了谁、成没成」，这边回答「候选怎么
    /// 排、为什么是它先上」。采集点在选路层（`rotate::select_target_account`
    /// 产出、telemetry 槽位承载、记账点搬运），与敏感词同一「有采集才有值」。
    ///
    /// 旧行没有这个键，`default` 读成 Null；展示层对 Null 与缺失一视同仁
    /// （不渲染那一段）。存 JSON 与 attemptDetails 同一取舍（整体读写，不拆表）。
    #[serde(rename = "route", default)]
    pub route: Value,
    /// **本次请求命中的敏感词**（`[{word, count}]`，按次数降序；空表 = 没命中）。
    ///
    /// 结构与 `core::upstream::usage::SensitiveHit` **逐字段相同**（`word` /
    /// `count`）：那是它的产生处，这里只是落库的镜像。两处刻意不做类型别名、
    /// 各自独立定义 —— `request_stats` 是存储层，不该为了省一次转换就依赖
    /// `core::upstream` 的运行时类型（那样这个存储契约会被一个与存储无关的
    /// 模块绑住，将来转发层重构会牵动库格式）。
    ///
    /// 展示位置：请求日志「重试」列里的紫色标签（悬停看命中项），与 OmniProxy
    /// 的 `SensitiveMaskedTag` 同形。命中**不在**「日志」页展示 —— 逐条请求
    /// 有了这里的直接落点之后，日志页那层间接展示（曾靠模块自己打的应用日志）
    /// 整体移除。
    ///
    /// ── `word` 里装的是什么（随规则集更换而变）───────────────────
    /// 改造前是「命中的敏感词」（可维护词表里的词条）；现在是**命中的脱敏
    /// 规则标签**（如 `11128` / `cc_*=` / 模板句原文，见 `core::sanitize`）。
    /// 字段名与形状一字未改，前端的标签与悬停面板照常工作。
    ///
    /// 要排查「上游因为内容策略拒绝了这条请求」，看本字段 + 调试
    /// 模式的原始报文（请求日志的「详情」列）比看那行日志更完整。
    #[serde(rename = "sensitiveHits", default)]
    pub sensitive_hits: Vec<SensitiveHit>,
    #[serde(rename = "privacyHits", default)]
    pub privacy_hits: Vec<PrivacyHit>,
    /// **在途请求当前所处的转发阶段**（`connecting` / `waiting` / `streaming` /
    /// `retrying` / `queued`；空串 = 不在途 —— 终态行、旧行、转发前就失败的行）。
    ///
    /// 取值是 `core::upstream::usage::LogPhase::as_str()` 的字面量，与 OmniProxy
    /// 的 `LogPhase` 逐字相同；前端按它选文案（连接中 / 等待响应 / 响应中 /
    /// 重试中）与配色。
    ///
    /// ── 为什么与 status=0 同进同退 ──────────────────────────────
    /// 阶段只在转发期间存在：收尾（成功、失败、断连兜底、僵尸清扫）一律把它
    /// 清成空串。所以「有没有阶段」可以当「这一行还在跑」的第二个读数，但
    /// 判据仍是 `status` 那一列（前端 `isRunning`）—— 阶段是**读数**，不是判据：
    /// 库里万一出现「status=0 而阶段为空」的行（更早的版本写入），展示层回落成
    /// 通用的「进行中」，不会因此把它当成终态。
    ///
    /// ── 为什么在结构体末尾 ──────────────────────────────────────
    /// 与 `REQUEST_COLUMNS` / `decode_request` 的列序一致：这两个字段是 schema v6
    /// 加的列，只有排在最后才不牵动前面所有 `row.get(n)` 的序号（那条纪律见
    /// sql.rs 的列常量说明）。
    #[serde(default)]
    pub phase: String,
    /// **进入当前阶段**的时刻（毫秒时间戳，与 `ts` 同一口径；None = 不在途）。
    ///
    /// 本身不直接展示：`/api/stats/requests` 的响应里带的是**派生字段**
    /// `phaseElapsedMs`（现算「现在 - 这里」，见 `report::entry_json`，
    /// 与 `providerLabel` 同一手法）—— 让阶段计时与服务端时钟同源，
    /// 浏览器时钟偏了也不会算出离谱的读数。
    #[serde(rename = "phaseStartedAt", default)]
    pub phase_started_at: Option<i64>,
    /// **这条请求是不是模型测试发起的**（schema v7 加的列；旧行 `default` 读成
    /// false = 真实流量）。
    ///
    /// ── 为什么不是「猜出来」的 ─────────────────────────────────
    /// 测试请求与真实请求走的是同一条转发链路，明细里的一切读数（模型、账号、
    /// 状态码、用量）都真实且同形 —— 唯一的分野是「谁发起的」，而那只有入口
    /// （`api::model_test`）知道，所以它必须作为一列存下来。
    ///
    /// 用途只有两处，且方向相反：报表聚合**排除**它（人工反复发起的样本混进
    /// 趋势图会把真实流量读歪），请求日志**照常显示**并给它一枚「测试」标记
    /// （要能对照、要能翻查）。任何别的地方都不该读这一列 —— 尤其不要用它
    /// 来过滤转发或选路：它描述的是一次请求的来源，不是账号或模型的状态。
    ///
    /// 与 `phase` 同一位置纪律：新加的列排在结构体末尾，不牵动前面所有
    /// `row.get(n)` 的序号。
    #[serde(rename = "isTest", default)]
    pub is_test: bool,
    /// 请求发生时的统计分类与识别依据；旧行没有依据，不重新猜测来源。
    #[serde(flatten)]
    pub source: RequestSource,
    #[serde(rename = "cacheCreationTokens", default)]
    pub cache_creation_tokens: i64,
    #[serde(rename = "cacheCreation1hTokens", default)]
    pub cache_creation_1h_tokens: i64,
    #[serde(rename = "costUsd", default)]
    pub cost_usd: Option<f64>,
    #[serde(default = "default_origin")]
    pub origin: String,
    #[serde(rename = "clientProtocol", default)]
    pub client_protocol: String,
    #[serde(rename = "upstreamProtocol", default)]
    pub upstream_protocol: String,
    /// 是否为流式响应（`None` = v39 前的历史记录或本机直连未采样）。
    #[serde(rename = "isStream", default)]
    pub is_stream: Option<bool>,
    /// 上游单报的思考 token 数（未单报或失败为 0）。
    #[serde(rename = "reasoningTokens", default)]
    pub reasoning_tokens: i64,
    /// 精准测速的有效分子（输出或正文 token 数；`None` = 不具备可靠测速条件）。
    #[serde(rename = "decodeTokens", default)]
    pub decode_tokens: Option<i64>,
    /// 精准测速的有效分母（首内容到尾内容毫秒数；`None` = 不具备可靠测速条件）。
    #[serde(rename = "decodeMs", default)]
    pub decode_ms: Option<i64>,
    /// 测速状态与具体不可测速原因（`exact` / `estimated` / `non_stream` / `too_short` /
    /// `upstream_burst` / `hidden_reasoning` / `no_data`，空串 = v44 前历史记录）。
    #[serde(rename = "decodeStatus", default)]
    pub decode_status: String,
    /// 下游请求头里的 x-request-id / cf-ray（含来源头名）。
    #[serde(rename = "downstreamRequestId", default)]
    pub downstream_request_id: String,
    /// 上游响应头里的 x-request-id / cf-ray；展示时优先于下游。
    #[serde(rename = "upstreamRequestId", default)]
    pub upstream_request_id: String,
}

pub(crate) const ORIGIN_GATEWAY: &str = "gateway";
pub(crate) const ORIGIN_LOCAL_DIRECT: &str = "local_direct";

pub(super) fn default_origin() -> String {
    ORIGIN_GATEWAY.to_string()
}

pub(super) fn normalize_origin_value(raw: &str) -> String {
    if raw.trim() == ORIGIN_LOCAL_DIRECT {
        ORIGIN_LOCAL_DIRECT.to_string()
    } else {
        ORIGIN_GATEWAY.to_string()
    }
}

/// 一个被命中的敏感词及其次数（存储契约）。
///
/// 与 `core::upstream::usage::SensitiveHit` 同形但各自独立定义，理由见
/// `RequestEntry::sensitive_hits`。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SensitiveHit {
    /// 命中的词
    #[serde(default)]
    pub word: String,
    /// 本次请求里命中的次数
    #[serde(default)]
    pub count: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrivacyHit {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub count: i64,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub restored: i64,
}

/// 单次上游尝试的明细（存储契约）。
///
/// 与 `core::upstream::usage::AttemptDetail` 同形但各自独立定义，理由同上。
/// `provider` 空串表示「这一轮没记下承载者」—— 采集侧保证它非空
/// （`note_attempt_started` 的入参就是 provider_id），所以空串只可能来自
/// 手工改过的库，展示层照常给占位文案。
///
/// ── `account` / `retries` / `notice` 是 schema v3 之前就有的吗 ──────
/// 不是：它们与 `account` 一起在「逐请求日志收敛」这次改造里加入，仍走
/// `attemptDetails` 那个 **JSON 文本列**，所以**不需要动数据库 schema**
/// （列本身早就存在，加的是 JSON 内部的键）。旧行的 JSON 里没有这三个键，
/// `default` 读成空串 / 空表 / None，展示层一视同仁地不渲染那几行。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttemptDetail {
    /// 这一轮实际发送的 provider id
    #[serde(default)]
    pub provider: String,
    /// 这一轮承载的账号展示名（空串 = 该轮没有账号记录）
    #[serde(default)]
    pub account: String,
    #[serde(rename = "accountId", default)]
    pub account_id: String,
    #[serde(rename = "candidateId", default)]
    pub candidate_id: String,
    #[serde(rename = "memberId", default)]
    pub member_id: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub reason: String,
    #[serde(rename = "stickyHit", default)]
    pub sticky_hit: bool,
    #[serde(rename = "startedAt", default)]
    pub started_at: Option<i64>,
    #[serde(rename = "responseAt", default)]
    pub response_at: Option<i64>,
    #[serde(rename = "finishedAt", default)]
    pub finished_at: Option<i64>,
    /// 这一轮的 HTTP 状态码（None = 未定论或传输层失败，见采集侧的说明）
    #[serde(default)]
    pub status: Option<i64>,
    /// 这一轮的失败摘要（成功时为 None）
    #[serde(default)]
    pub error: Option<String>,
    /// 这一轮**内部**的退避重试（空表 = 没重试过，见采集侧的说明）
    #[serde(default)]
    pub retries: Vec<RetryEvent>,
    /// 这一轮的提示（目前只有代理回退直连）
    #[serde(default)]
    pub notice: Option<String>,
    /// 这一轮实际发给上游的体字节数（None = 没发出去过）。采集侧的来由与
    /// 「只记体积不记内容」的口径见 `core::upstream::usage::AttemptDetail::body_bytes`。
    #[serde(rename = "bodyBytes", default)]
    pub body_bytes: Option<i64>,
    #[serde(rename = "errorPolicy", default, skip_serializing_if = "Option::is_none")]
    pub error_policy: Option<Value>,
    /// 并发请求批次标签（例如 "首发 #1" / "补位 #1" / "超时补发"）
    #[serde(rename = "parallelBatch", default, skip_serializing_if = "Option::is_none")]
    pub parallel_batch: Option<String>,
    /// 并发请求单路结果（"winner" / "cancelled" / "failed"）
    #[serde(rename = "parallelOutcome", default, skip_serializing_if = "Option::is_none")]
    pub parallel_outcome: Option<String>,
    /// 这一轮实际使用的出口代理模式（"direct" / "global" / "account"）
    #[serde(rename = "proxyMode", default, skip_serializing_if = "Option::is_none")]
    pub proxy_mode: Option<String>,
    /// 这一轮实际使用的出口代理名称
    #[serde(rename = "proxyLabel", default, skip_serializing_if = "Option::is_none")]
    pub proxy_label: Option<String>,
    /// 这一轮实际使用的出口代理地址（脱敏，不含账号密码）
    #[serde(rename = "proxyAddr", default, skip_serializing_if = "Option::is_none")]
    pub proxy_addr: Option<String>,
}

/// 一次尝试内部的退避重试（存储契约，与采集侧同形各自定义）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RetryEvent {
    /// 重试原因
    #[serde(default)]
    pub reason: String,
    /// 触发重试的 HTTP 状态码（None = 传输层失败）
    #[serde(default)]
    pub status: Option<i64>,
    /// 退避时长（毫秒）
    #[serde(rename = "delayMs", default)]
    pub delay_ms: u64,
    /// 触发重试时的上游原始错误摘要
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `attempts` 的 serde 默认值（载入缺该字段的旧行时按 1 次算）
fn one() -> i64 {
    1
}

impl RequestEntry {
    /// 是否成功 —— 2xx **且**没有错误摘要。
    ///
    /// ── 为什么不能只看状态码 ───────────────────────────────────
    /// 流式请求的 HTTP 200 在「响应头已就绪」时就发出去了，之后上游断流、
    /// 上游错误帧、翻译失败都发生在响应体里（协议层把原因写进
    /// `RequestTelemetry::error`）。只按 2xx 判定会把这一类请求记成成功，
    /// 报表的成功率与按 provider 的成功数随之虚高 —— 这正是 CatPaw 有状态
    /// 流式分支暴露出来的问题。有错误摘要 = 这次请求没有完整成功。
    ///
    /// 非流式失败（4xx/5xx）状态码本身就不是 2xx，两条判定都命中，不冲突。
    /// 旧数据里没有 error 字段的行按 None 载入，2xx 仍算成功（口径不变）。
    pub(super) fn is_success(&self) -> bool {
        (200..300).contains(&self.status) && self.error.is_none()
    }

    /// 按**当前**口径归一后的副本：失败请求的 token 一律清零。
    ///
    /// ── 为什么需要它 ────────────────────────────────────────────
    /// 正常路径用不到 —— 明细进库前已经过 `NewRequestEntry::normalize`。
    /// 但**从旧文件导入的历史明细可能来自更早的版本**：1.x 的 `normalize` 只做
    /// 数值夹取，没有「失败清零」这一段，那时失败的请求也照记 token
    /// （旧文件里确有这类行：`status: 200` + 流未完整下发的摘要 + 六位数 token）。
    /// 回填聚合要拿这些旧行重算，必须先把它们过一遍今天的口径，
    /// 否则报表会把「失败也算用量」这个旧规则带进 token 曲线 ——
    /// 而当前契约是「失败的请求不产生用量」。
    ///
    /// 唯一调用点：`backfill::rebuild_legacy_days`（由**迁移项**在导入旧数据时
    /// 调用）。运行期不再有调用点 —— 库里的行都出自今天的 `normalize`。
    ///
    /// 幂等：已归一的条目再走一遍结果不变（失败的那几个字段恒为 0）。
    pub(super) fn normalized_for_aggregate(&self) -> Self {
        if self.is_success() {
            return self.clone();
        }
        let mut copy = self.clone();
        copy.prompt_tokens = 0;
        copy.completion_tokens = 0;
        copy.total_tokens = 0;
        copy.cache_read_tokens = 0;
        copy.cache_creation_tokens = 0;
        copy.cache_creation_1h_tokens = 0;
        copy.reasoning_tokens = 0;
        copy.decode_tokens = None;
        copy.decode_ms = None;
        copy.decode_status.clear();
        copy.credit = None;
        copy.cost_usd = None;
        copy
    }

    pub fn has_billable_tokens(&self) -> bool {
        self.prompt_tokens > 0
            || self.completion_tokens > 0
            || self.cache_read_tokens > 0
            || self.cache_creation_tokens > 0
    }
}

/// `record` 的入参。
///
/// 用结构体而非一长串参数：记账点在转发收尾处，字段会随切片增加
/// （错误分类、上游重试原因…），结构体加字段不破坏已有调用方。
/// `ts` 为 None 时取当前时间；数值字段都会夹到 ≥0，`attempts` 夹到 ≥1。
#[derive(Clone, Debug)]
pub struct NewRequestEntry {
    pub ts: Option<i64>,
    /// 本条请求的关联 id（调试模式原始报文的关联键；空串 = 不采）
    pub id: String,
    pub model: String,
    pub account_id: String,
    pub account_name: String,
    pub status: i64,
    pub duration_ms: i64,
    /// 上游首帧到达相对请求开始的耗时（采集点记绝对时刻，记账点做减法；
    /// `None` = 全程没有帧到达）。见 `RequestEntry::first_response_ms`。
    pub first_response_ms: Option<i64>,
    pub attempts: i64,
    pub error: Option<String>,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_creation_1h_tokens: i64,
    /// 上游按请求上报的积分消耗（可空：`None` = 没上报，不是 0；见
    /// `RequestEntry::credit`）
    pub credit: Option<f64>,
    /// 实际承载本次请求的 provider id（Agent2API 改造 W2b-T3 新增填入，
    /// W4 接上持久化：见 `normalize` 末尾的透传）。
    ///
    /// `None` = 一次都没发出去就失败了（请求体非法 / 模型不存在 / 无可用账号），
    /// 入库时归一成空串，聚合层归入「未知」组。
    pub provider: Option<String>,
    /// 下游请求的模型名（客户端原值；空串 = 未点名 / 未记录）
    pub client_model: String,
    /// 实际发给上游的模型名（空串 = 一次都没发出去 / 未记录）
    pub upstream_model: String,
    /// 下游请求显式指定的思考等级（空串 = 没指定；见 `RequestEntry::client_reasoning`）
    pub client_reasoning: String,
    /// 实际随上游请求发出的思考等级（空串 = 没有等级随行；见
    /// `RequestEntry::upstream_reasoning`）
    pub upstream_reasoning: String,
    /// 每一次上游尝试的明细（见 `RequestEntry::attempt_details`）。
    /// 空表 = 一次都没发出去（转发前就失败）或采集侧没记上。
    pub attempt_details: Vec<AttemptDetail>,
    /// 选路决策快照（见 `RequestEntry::route`）。Null = 没走到选路。
    pub route: Value,
    /// 本次请求命中的敏感词（见 `RequestEntry::sensitive_hits`）。空表 = 没命中。
    pub sensitive_hits: Vec<SensitiveHit>,
    pub privacy_hits: Vec<PrivacyHit>,
    /// 这条请求是不是模型测试发起的（见 `RequestEntry::is_test`；默认 false）。
    pub is_test: bool,
    /// 请求来源客户端（入口由 `User-Agent` 判别后带入，见 `RequestEntry::client`；
    /// 不采集的路径为空串）。模型测试没有下游 UA，保持空串 —— 「谁发起的」
    /// 那件事已经由 `is_test` 表达，这里不编一个 `test` 值出来。
    pub source: RequestSource,
    /// 来源通道：`"gateway"`（经本网关转发）或 `"local_direct"`（本地采集直连请求）。
    pub origin: String,
    /// 下游请求的协议（空串 = 未记录 / 非网关请求）。
    pub client_protocol: String,
    /// 实际发给上游的协议（空串 = 未发到上游 / 未记录）。
    pub upstream_protocol: String,
    /// 是否为流式响应（`None` = 本机直连等无网关流采样路径）。
    pub is_stream: Option<bool>,
    /// 上游单报的思考 token 数。
    pub reasoning_tokens: i64,
    /// 精准测速有效输出 token 数。
    pub decode_tokens: Option<i64>,
    /// 精准测速有效生成时长（毫秒）。
    pub decode_ms: Option<i64>,
    /// 测速判定状态或不可测原因。
    pub decode_status: String,
    /// 下游请求头里的 x-request-id / cf-ray（含来源头名）。
    pub downstream_request_id: String,
    /// 上游响应头里的 x-request-id / cf-ray（含来源头名）。
    pub upstream_request_id: String,
}

/// 把模型名截到 `MAX_MODEL_CHARS` 个字符以内（没超限零拷贝借用）。
///
/// 按字符而不是字节截：切在多字节字符中间会 panic，而 release 是 `panic=abort`；
/// 用 `.chars().nth(MAX_MODEL_CHARS)` 判定长度可在超长串上立即短路，不必扫描全串。
pub(super) fn clamp_model_cow(text: &str) -> std::borrow::Cow<'_, str> {
    if text.chars().nth(MAX_MODEL_CHARS).is_none() {
        std::borrow::Cow::Borrowed(text)
    } else {
        std::borrow::Cow::Owned(text.chars().take(MAX_MODEL_CHARS).collect())
    }
}

fn clamp_model_name(text: &str) -> String {
    clamp_model_cow(text).into_owned()
}

impl NewRequestEntry {
    /// 用最少的必填项起头，其余字段直接改结构体字段补 ——
    /// 记账点早期可能只有模型/状态码，token 数要等上游响应解包后才有。
    pub fn new(model: impl Into<String>, status: i64) -> Self {
        Self {
            ts: None,
            model: model.into(),
            account_id: String::new(),
            account_name: String::new(),
            status,
            duration_ms: 0,
            first_response_ms: None,
            attempts: 1,
            error: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
            cache_creation_1h_tokens: 0,
            credit: None,
            provider: None,
            client_model: String::new(),
            upstream_model: String::new(),
            client_reasoning: String::new(),
            upstream_reasoning: String::new(),
            id: String::new(),
            // 两条都是「有采集才有值」：转发前就失败的请求走 `record_early_failure`，
            // 那里构造的 telemetry 是空的，于是两个空表如实表达「没发生过尝试 /
            // 没命中过词」—— 而不是留一个需要读侧再判一次的 None
            attempt_details: Vec::new(),
            // 没走到选路时保持 Null（与旧行同一形态，展示层不渲染）
            route: Value::Null,
            sensitive_hits: Vec::new(),
            privacy_hits: Vec::new(),
            // 默认是真实流量；模型测试那一条由 `api::model_test` 显式改成 true
            // （`RecordContext::is_test` 一路带过来）
            is_test: false,
            // 客户端同样「有采集才有值」：入口取到 UA 才填（见 `RequestEntry::client`），
            // 拿不到 UA 的路径保持空串，前端显示占位符
            source: RequestSource::default(),
            origin: ORIGIN_GATEWAY.to_string(),
            client_protocol: String::new(),
            upstream_protocol: String::new(),
            is_stream: None,
            reasoning_tokens: 0,
            decode_tokens: None,
            decode_ms: None,
            decode_status: String::new(),
            downstream_request_id: String::new(),
            upstream_request_id: String::new(),
        }
    }

    /// 归一化成可入库的条目。
    ///
    /// 时间补全与数值夹取都集中在这里，于是 `record` 只处理「已合法」的数据。
    ///
    /// 普通失败沿用清零口径；辅助识图保留已报告的消耗，因为识读不完整不代表上游未计费。
    pub(super) fn normalize(self) -> RequestEntry {
        let ts = self.ts.unwrap_or_else(super::clock::now_ms);
        // 「失败」= 非 2xx **或**带了错误摘要（与 `RequestEntry::is_success` 同一
        // 口径）：流式请求的 HTTP 200 在响应头阶段就发出去了，之后的上游断流/
        // 错误帧只能靠 `error` 表达。空串摘要按没有错误算（下面 filter 同口径）。
        let failed = !(200..300).contains(&self.status)
            || self.error.as_deref().is_some_and(|text| !text.is_empty());
        // 路由快照保留口径：非 2xx 失败留全量供排障；2xx（含已吐响应头后的断流）落精简摘要，减少写放大。
        let route_failed = !(200..300).contains(&self.status);
        // 辅助识图即使被截断或拒答也可能已计费，只保留其实际报告的读数。
        let measured_vision = self.route.pointer("/visionCompatibility/mode").and_then(Value::as_str) == Some("assist_call");
        let discard_usage = failed && !measured_vision;
        let token = |value: i64| if discard_usage { 0 } else { value.max(0) };
        // 积分与 token 同一「失败清零」口径：失败的请求在日志里不展示用量
        // （`usageCell` 对失败行给「-」），留着半截积分读数会让这一列与
        // 「失败请求不记录用量」的既有说明自相矛盾。非有限值 / 负数只可能
        // 来自手改的库或上游溢出，按「没上报」处理而不是记成 0。
        let credit = if discard_usage {
            None
        } else {
            self.credit.filter(|value| value.is_finite() && *value >= 0.0)
        };
        // provider 从入参透传到记账条目（W2b 留的丢弃点在此接上）。
        // `None`（转发链没走到选路就失败）与空串（上游返回了空 id）都归一成
        // **空串**：两者在报表语义上都是「未知承载者」，多一种表示只会让
        // 聚合与前端各写一遍「None 也算空」。trim 一下，避免旧文件或异常
        // 写入带进来的空白造出一个看不见的独立分组。
        let provider = self
            .provider
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .unwrap_or_default();
        let cw = token(self.cache_creation_tokens);
        let cw1h = token(self.cache_creation_1h_tokens);
        let prompt_norm = token(self.prompt_tokens);
        let completion_norm = token(self.completion_tokens);
        let cache_read_norm = token(self.cache_read_tokens);
        let cost_usd = if discard_usage {
            None
        } else {
            let um = self.upstream_model.trim();
            let tier_obj = self.route.get("serviceTier").and_then(Value::as_object);
            let requested_tier = tier_obj.and_then(|o| o.get("requested")).and_then(Value::as_str);
            let outbound_tier = tier_obj.and_then(|o| o.get("outbound")).and_then(Value::as_str);
            let response_tier = tier_obj.and_then(|o| o.get("response")).and_then(Value::as_str);
            let effective_tier = crate::server::core::service_tier::effective_billing_tier(
                outbound_tier.or(requested_tier),
                response_tier,
            );
            crate::server::core::model_pricing::calc::calc_request_cost_detail_with_tier(
                &crate::server::core::model_pricing::settings(),
                &provider,
                &self.model,
                um,
                ts,
                prompt_norm,
                completion_norm,
                cache_read_norm,
                cw,
                cw1h,
                (effective_tier != "default").then_some(effective_tier),
            )
            .flatten()
            .map(|detail| detail.cost_usd)
        };
        RequestEntry {
            ts,
            // 关联 id 透传（trim 的理由同 provider）：空串 = 没生成 / 旧行
            id: self.id.trim().to_string(),
            // 三个模型名列夹到 MAX_MODEL_CHARS：入口那道 400 管不到的写入方
            // 也走这里，统计库里不留超长的名字
            model: clamp_model_name(&self.model),
            account_id: self.account_id,
            account_name: self.account_name,
            status: self.status,
            duration_ms: self.duration_ms.max(0),
            // 首响透传：负值（时钟回拨造成的理论值）夹成 0 在记账点已做，
            // 这里只管「有没有」，None（没测到）原样保留
            first_response_ms: self.first_response_ms,
            attempts: self.attempts.max(1),
            error: self.error.filter(|text| !text.is_empty()),
            prompt_tokens: token(self.prompt_tokens),
            completion_tokens: token(self.completion_tokens),
            total_tokens: token(self.total_tokens),
            cache_read_tokens: token(self.cache_read_tokens),
            credit,
            provider,
            // 双名透传（trim 的理由与 provider 相同：空白不该造出一个
            // 「看起来不同的名字」）；空串语义 = 没有点名 / 没有发出去
            client_model: clamp_model_name(self.client_model.trim()),
            upstream_model: clamp_model_name(self.upstream_model.trim()),
            // 两个等级列同一口径：trim 后透传，空串 = 没有等级
            client_reasoning: self.client_reasoning.trim().to_string(),
            upstream_reasoning: self.upstream_reasoning.trim().to_string(),
            // 请求 id 同一口径：规整控制字符并限长，空串 = 旧行或没采到
            downstream_request_id: crate::server::core::upstream::usage::clamp_request_id(&self.downstream_request_id),
            upstream_request_id: crate::server::core::upstream::usage::clamp_request_id(&self.upstream_request_id),
            // 决策快照：非 2xx 保留全量，2xx 落精简摘要（保留全部会话、并发、改写与路由组摘要字段）
            route: stored_route(self.route, route_failed),
            // ── 两个明细字段的归一（本次改造）───────────────────────
            // 都做「清掉空项 + 夹到合理形状」，让读侧（SQL false 编码、前端渲染）
            // 拿到的永远是可直接消费的表：
            //   · provider 空串的明细项**保留**（它表达「这一轮没记下是谁」，
            //     与前缀字段 `provider` 的空串语义一致，读侧本来就要处理）；
            //   · error 空串收敛成 None（与 `error` 字段同一口径：空串不是错误）；
            //   · 敏感词的 count 夹到 ≥0（负数只可能来自手改的库，展示层不该
            //     为它写分支）；word 空的项**丢弃**（一个没有词的命中项没有
            //     任何信息量，留着只会渲染出一行「× 3」）。
            attempt_details: self
                .attempt_details
                .into_iter()
                .map(|item| AttemptDetail {
                    provider: item.provider.trim().to_string(),
                    // 账号名 trim 的理由与 provider 相同（空白不该造出一个
                    // 「看起来不同的名字」）；空串语义 = 该轮没有账号记录
                    account: item.account.trim().to_string(),
                    account_id: item.account_id.trim().to_string(),
                    candidate_id: item.candidate_id,
                    member_id: item.member_id,
                    model: item.model.trim().to_string(),
                    reasoning: item.reasoning.trim().to_string(),
                    reason: item.reason,
                    sticky_hit: item.sticky_hit,
                    started_at: item.started_at,
                    response_at: item.response_at,
                    finished_at: item.finished_at,
                    status: item.status,
                    error: item.error.filter(|text| !text.is_empty()),
                    // 重试链：reason 为空的项丢弃（同敏感词的 word 空项 ——
                    // 「重试了但不知道为什么」对读侧没有价值，只会多一行噪音），
                    // delay_ms 的负数（手改的库）夹成 0
                    retries: item
                        .retries
                        .into_iter()
                        .filter(|retry| !retry.reason.trim().is_empty())
                        .map(|retry| {
                            let reason = retry.reason.trim().to_string();
                            let error = retry
                                .error
                                .map(|text| text.trim().to_string())
                                .filter(|text| !text.is_empty() && text != &reason);
                            RetryEvent {
                                reason,
                                status: retry.status,
                                delay_ms: retry.delay_ms,
                                error,
                            }
                        })
                        .collect(),
                    // notice 空串收敛成 None，理由同 error
                    notice: item.notice.filter(|text| !text.is_empty()),
                    // 体字节数原样透传（None = 这一轮没发出去；采集侧的理由见 usage 的字段说明）
                    body_bytes: item.body_bytes,
                    error_policy: item.error_policy,
                    parallel_batch: item.parallel_batch.filter(|text| !text.trim().is_empty()),
                    parallel_outcome: item.parallel_outcome.filter(|text| !text.trim().is_empty()),
                    proxy_mode: item.proxy_mode.filter(|text| !text.trim().is_empty()),
                    proxy_label: item.proxy_label.filter(|text| !text.trim().is_empty()),
                    proxy_addr: item.proxy_addr.filter(|text| !text.trim().is_empty()),
                })
                .collect(),
            sensitive_hits: self
                .sensitive_hits
                .into_iter()
                .map(|hit| SensitiveHit {
                    word: hit.word.trim().to_string(),
                    count: hit.count.max(0),
                })
                .filter(|hit| !hit.word.is_empty())
                .collect(),
            privacy_hits: self
                .privacy_hits
                .into_iter()
                .map(|hit| PrivacyHit {
                    kind: hit.kind.trim().to_string(),
                    count: hit.count.max(0),
                    action: hit.action.trim().to_string(),
                    restored: hit.restored.max(0),
                })
                .filter(|hit| !hit.kind.is_empty() && (hit.count > 0 || hit.restored > 0))
                .collect(),
            // 终态行的两个阶段列恒为空：阶段是**在途**读数（合法值只有
            // `LogPhase` 的四个字面量），一条已经收尾的行没有「当前阶段」——
            // 写入侧不给值，读侧也就不必为「终态行带着阶段」写分支
            phase: String::new(),
            phase_started_at: None,
            // 来源标记原样透传（不做任何推导）：它是调用方（入口 handler）
            // 才知道的事实，存储层只负责把它带进库里
            is_test: self.is_test,
            // 分类在入口定稿，收尾时不因设置变动重新归类。
            source: self.source.normalized(),
            cache_creation_tokens: cw,
            cache_creation_1h_tokens: cw1h,
            cost_usd,
            origin: normalize_origin_value(&self.origin),
            client_protocol: crate::server::core::upstream::usage::normalize_protocol(&self.client_protocol),
            upstream_protocol: crate::server::core::upstream::usage::normalize_protocol(&self.upstream_protocol),
            is_stream: self.is_stream,
            reasoning_tokens: token(self.reasoning_tokens),
            decode_tokens: if discard_usage {
                None
            } else {
                match (self.decode_tokens, self.decode_ms) {
                    (Some(tokens), Some(ms)) if tokens > 0 && ms > 0 => Some(tokens),
                    _ => None,
                }
            },
            decode_ms: if discard_usage {
                None
            } else {
                match (self.decode_tokens, self.decode_ms) {
                    (Some(tokens), Some(ms)) if tokens > 0 && ms > 0 => Some(ms),
                    _ => None,
                }
            },
            decode_status: if discard_usage {
                String::new()
            } else {
                normalize_decode_status(
                    &self.decode_status,
                    self.decode_tokens.zip(self.decode_ms).is_some_and(|(t, m)| t > 0 && m > 0),
                )
            },
        }
    }
}

/// 2xx 摘要里保留的 `ordered` / `blocked` 条数。
const ROUTE_SUMMARY_ENTRIES: usize = 3;

/// 落库前的 `route` 瘦身：非 2xx 保留全量，2xx（含已响应后的断流）只保留精简摘要。
///
/// 刻意保留读侧 SQL、路由流画布、路由回放、辅助识图计费和并发展示所需的全部字段，
/// 仅截短大候选数组（`ordered` / `blocked`）并省去 `configSnapshot.members` 冗长成员明细。
fn stored_route(route: Value, keep_full: bool) -> Value {
    if keep_full || !route.is_object() {
        return route;
    }
    let Some(object) = route.as_object() else {
        return route;
    };
    let mut kept = serde_json::Map::new();
    for key in [
        "scope", "strategy", "sticky", "priority", "stickyHit", "picked", "pickedCandidate",
        "sessionId", "stickyId", "sessionSource",
        "orderedTotal", "blockedTotal", "queuedTotal", "blockedByReason",
        "localQueueWaitMs", "localQueueReason", "localQueueOutcome",
        "visionCompatibility", "compactRoute", "titleRoute", "errorPolicyConfig", "parallel",
        "serviceTier",
    ] {
        if let Some(value) = object.get(key) {
            kept.insert(key.to_string(), value.clone());
        }
    }
    if let Some(snapshot) = object.get("configSnapshot").and_then(Value::as_object) {
        let mut compact_snapshot = serde_json::Map::new();
        for key in [
            "groupId", "groupName", "capturedAt", "scope", "strategy", "sticky",
            "priority", "providerScope", "accountCount", "providerCount",
        ] {
            if let Some(value) = snapshot.get(key) {
                compact_snapshot.insert(key.to_string(), value.clone());
            }
        }
        if !compact_snapshot.is_empty() {
            kept.insert("configSnapshot".into(), Value::Object(compact_snapshot));
        }
    }
    if let Some(list) = object.get("ordered").and_then(Value::as_array) {
        let picked = object.get("picked").and_then(Value::as_str).unwrap_or("");
        let mut summary: Vec<Value> = list.iter().take(ROUTE_SUMMARY_ENTRIES).cloned().collect();
        if !picked.is_empty() && !summary.iter().any(|item| item.get("id").and_then(Value::as_str) == Some(picked)) {
            if let Some(found) = list.iter().find(|item| item.get("id").and_then(Value::as_str) == Some(picked)) {
                if summary.len() >= ROUTE_SUMMARY_ENTRIES {
                    summary.pop();
                }
                summary.push(found.clone());
            }
        }
        kept.insert("ordered".into(), Value::Array(summary));
    }
    if let Some(list) = object.get("blocked").and_then(Value::as_array) {
        kept.insert(
            "blocked".into(),
            Value::Array(list.iter().take(ROUTE_SUMMARY_ENTRIES).cloned().collect()),
        );
    }
    kept.insert("compact".into(), Value::Bool(true));
    Value::Object(kept)
}

fn normalize_decode_status(raw: &str, has_metrics: bool) -> String {
    let trimmed = raw.trim();
    if has_metrics {
        return if trimmed == "estimated" {
            "estimated".to_string()
        } else {
            "exact".to_string()
        };
    }
    match trimmed {
        "non_stream" | "too_short" | "upstream_burst" | "hidden_reasoning" | "no_data" => {
            trimmed.to_string()
        }
        _ => String::new(),
    }
}

/// 一条「进行中」行的**在途**字段（转发期间就已经确定、收尾前就该显示的那些）。
///
/// ── 为什么与 `NewRequestEntry` 分开 ──────────────────────────
/// 两者的写入时机与语义完全不同：
///   - `NewRequestEntry` 是**终态**：一次请求只写一次，补全所有列，失败清零
///     token 之类的口径都在 `normalize` 里；
///   - 这里是**在途快照**：一次请求会写若干次（每次状态真的变化时），只覆盖
///     转发期间就确定的那几列，且**绝不碰** status / error —— 那两列一旦有值，
///     前端就不再把这一行当成「进行中」（判据见 `ui/requests-panel.js` 的
///     `isRunning`），而转发中途的一次尝试失败只是换号前的插曲。
///
/// 字段全是转发链路上现成的读数（`core::upstream::usage` 的 telemetry 槽），
/// 采集侧一有值就回写：提供商与账号在选路那一刻、上游模型名在发送体定稿那一刻、
/// 尝试明细在每一轮尝试起头与定局时、首响在上游第一个字节到达时、脱敏命中在
/// 发送体处理时。
///
/// ── 覆盖式（最后一次为准）───────────────────────────────────
/// 与 telemetry 的 `note_attempt` 同一口径：429 换号之后真正承载请求的是最后
/// 那个账号，进行中行显示的也该是它，而不是第一次选中的那个。整份结构每次
/// **整体覆盖**写入这几列，不做增量（增量会让「换了谁」变成两次读数的拼合）。
///
/// ── 为什么没有 token 四件套 ─────────────────────────────────
/// 进行中行在前端**不显示用量**（`usageCell` 对进行中的行给空），而 usage 通常
/// 只在上游最后一个 chunk 才出现 —— 为一次看不见的更新多写一遍库没有意义，
/// 终态记账会把它们一次补齐。
#[derive(Clone, Debug)]
pub struct RunningProgress {
    /// 到此刻为止承载这一轮的 provider id（空串 = 还没走到选路）
    pub provider: String,
    /// 承载账号 id / 展示名（空串 = 走默认登录态，或还没选路）
    pub account_id: String,
    pub account_name: String,
    /// 实际发给上游的模型名（发送体定稿后才有值，空串 = 还没发出去）
    pub upstream_model: String,
    /// 实际随上游请求发出的思考等级（与 `upstream_model` 同点同时采集，
    /// 空串 = 还没有等级随行；口径见 `RequestEntry::upstream_reasoning`）
    pub upstream_reasoning: String,
    /// 实际发给上游的协议（空串 = 尚未确定）
    pub upstream_protocol: String,
    /// 下游请求头采集到的 Request ID（空串 = 没采到）
    pub downstream_request_id: String,
    /// 上游响应头采集到的 Request ID（覆盖式，空串 = 还没拿到或本次响应无追踪头）
    pub upstream_request_id: String,
    /// 到此刻为止**已经发出去**的账号数（口径同 `TelemetrySnapshot::attempts`，
    /// 恒 ≥1；前端「重试」列的标签与悬停面板的「共 N 次尝试」读它）
    pub attempts: i64,
    /// 首响：上游首帧到达相对请求开始的毫秒数（None = 首帧还没到）
    pub first_response_ms: Option<i64>,
    /// 当前阶段（`connecting` / `waiting` / `streaming` / `retrying` / `queued`，
    /// 见 `RequestEntry::phase`）—— 转发链路每换一个阶段回写一次。
    ///
    /// 为什么回收写**一定**带阶段：阶段是「现在在哪一步」的读数，它必须跟着
    /// 同一次状态变化一起落库；拆成两次写（先写阶段的几列、再写别的）会让读侧
    /// 有机会看到「上一轮的数据 + 这一轮的阶段」这种不存在的组合。
    pub phase: String,
    /// 进入当前阶段的时刻（毫秒时间戳）。除「连接中」之外，每次换阶段都有值；
    /// 「连接中」的起点是**请求开始时刻**，由在途回写用记账点的 `started_at`
    /// 兜底（见 `api::pipeline::live_row_sink`）。
    pub phase_started_at: Option<i64>,
    /// 到此刻为止的尝试明细（含**还没定局**的那一轮：`status` / `error` 都为空
    /// —— 前端据此把最后一条渲染成「进行中」，见 `ui/request-hover.js`）
    pub attempt_details: Vec<AttemptDetail>,
    pub route: Option<Value>,
    /// 本次请求命中的脱敏规则（空表 = 没命中）
    pub sensitive_hits: Vec<SensitiveHit>,
    pub privacy_hits: Vec<PrivacyHit>,
}

/// 按天聚合行（契约字段名与任务约定逐字一致）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DailyEntry {
    /// 本地时区自然日 `YYYY-MM-DD`
    pub date: String,
    #[serde(default)]
    pub requests: i64,
    #[serde(default)]
    pub successful: i64,
    #[serde(default)]
    pub tokens: i64,
    /// 命中缓存的输入 token 数
    #[serde(rename = "cacheHitTokens", default)]
    pub cache_hit_tokens: i64,
    /// 计入缓存口径的输入 token 数（命中率的分母）
    #[serde(rename = "cacheInputTokens", default)]
    pub cache_input_tokens: i64,
    /// 当天的按模型累计（**契约之外的补充字段**）。
    ///
    /// 为什么必须存在：`topModel` 要按区间跨天累计，而报表侧只从明细取近
    /// 7 天窗口（`SUMMARY_WINDOW_MS`），`"all"` / `"month"` 这类跨年区间
    /// 只能靠聚合行算模型占比；没有它，全年 tokens 冠军就只剩最近一周看得见。
    /// 前端只读自己认识的键，多一个 `modelTokens` 不影响既有契约。
    /// 单天无模型明细时整键省略（`skip_serializing_if`）——
    /// 这条在**旧文件解析**时仍生效（迁移读的就是旧格式），入库时那三个列由
    /// `sql::encode_accum` 统一写成 JSON 文本（空表则是 `[]`，
    /// 与 DDL 的默认值同形）。
    #[serde(rename = "modelTokens", default, skip_serializing_if = "Vec::is_empty")]
    pub model_tokens: Vec<ModelAccum>,
    /// 当天的按 provider 累计（**契约之外的补充字段**，W4 新增）。
    ///
    /// 为什么不复用 `modelTokens` 的容器：provider 维度要多两个列
    /// （成功数 / 失败数），塞进 `ModelAccum` 会让模型那侧多出两个永远没人读的
    /// 字段，也让「模型累计」这个概念的读者要自己分辨哪几个字段有意义。
    ///
    /// 与 `modelTokens` 同理，这份累计必须存在：`topModel` 之外的任何区间级
    /// 分组统计都要跨过报表读明细的窗口（`SUMMARY_WINDOW_MS`，`all` / `month`
    /// 可能跨年），只靠明细算会少掉一大段。
    /// 键名不沿用 `*Tokens` 是因为它承载的语义比 tokens 宽（请求数与成功数）。
    #[serde(rename = "providerStats", default, skip_serializing_if = "Vec::is_empty")]
    pub provider_stats: Vec<ProviderAccum>,
    /// 当天的按账号累计（**契约之外的补充字段**）。
    ///
    /// 与 `providerStats` 同一理由：区间级的账号用量排行要跨过报表读明细的
    /// 窗口，只有明细的话 `all` / `month` 会少掉一大段。
    #[serde(rename = "accountStats", default, skip_serializing_if = "Vec::is_empty")]
    pub account_stats: Vec<AccountAccum>,
    #[serde(rename = "clientStats", default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::server::request_stats) client_stats: Vec<ClientAccum>,
    #[serde(rename = "clientIpStats", default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::server::request_stats) client_ip_stats: Vec<ClientIpAccum>,
    #[serde(rename = "apiKeyStats", default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::server::request_stats) api_key_stats: Vec<ApiKeyAccum>,
    /// 来源维度回填版本，旧行默认 0；用于一次性修正历史回填口径。
    #[serde(rename = "sourceStatsVersion", default)]
    pub source_stats_version: i64,
    #[serde(rename = "costUsd", default)]
    pub cost_usd: f64,
    #[serde(rename = "unpricedRequests", default)]
    pub unpriced_requests: i64,
}

impl DailyEntry {
    /// 空格子（新建某一天时用）
    pub(super) fn new(date: String) -> Self {
        Self {
            date,
            requests: 0,
            successful: 0,
            tokens: 0,
            cache_hit_tokens: 0,
            cache_input_tokens: 0,
            model_tokens: Vec::new(),
            provider_stats: Vec::new(),
            account_stats: Vec::new(),
            client_stats: Vec::new(),
            client_ip_stats: Vec::new(),
            api_key_stats: Vec::new(),
            source_stats_version: SOURCE_STATS_VERSION,
            cost_usd: 0.0,
            unpriced_requests: 0,
        }
    }

    /// 把模型维度夹回有界：当天总表与每把 Key 的分表各过一遍 [`bound_model_accum`]。
    ///
    /// 由 `aggregate::fold_into_daily` 在每条明细累加完之后调用 —— 那是聚合行在
    /// 运行期唯一的累加入口（记账、整行重算、各路回填都从它走）。不经它直接写
    /// 聚合行的只有一次性导入旧聚合文件、以及按明细重建后的回写，两者的输入要么
    /// 是历史数据、要么已经过这里。
    pub(super) fn bound_model_lists(&mut self) {
        bound_model_accum(&mut self.model_tokens);
        for client in &mut self.client_stats {
            bound_model_accum(&mut client.models);
        }
        for key in &mut self.api_key_stats {
            bound_model_accum(&mut key.models);
        }
        bound_client_ip_accum(&mut self.client_ip_stats);
    }
}

/// 单日/区间内按客户端 IP 汇总的条目上限（与接口返回上限一致，避免异常高频随机 IP 撑爆聚合列）。
const MAX_CLIENT_IP_ENTRIES: usize = 200;

pub(super) fn bound_client_ip_accum(list: &mut Vec<ClientIpAccum>) {
    if list.len() <= MAX_CLIENT_IP_ENTRIES {
        return;
    }
    list.sort_by(|left, right| {
        right
            .usage
            .tokens
            .cmp(&left.usage.tokens)
            .then(right.usage.requests.cmp(&left.usage.requests))
            .then(left.ip.cmp(&right.ip))
    });
    list.truncate(MAX_CLIENT_IP_ENTRIES);
}

/// 一张按模型累计的表（当天的 `model_tokens`、每把 Key 的 `models` 分表）的条目上限。
///
/// 这张表每遇到一个**新名字**就长一条，而名字来自请求体。200 与筛选下拉的候选
/// 上限（`MAX_FILTER_OPTIONS`）同口径：真实使用的模型名在几十个量级。
const MAX_MODEL_ENTRIES: usize = 200;

/// 同一张表序列化后的字节预算。
///
/// 条数没到上限，长名字一样能把一列撑大（名字上限 256 个字符，汉字是 3 字节）。
/// 聚合行每次记账都要整行读出、累加、再整行写回，这两个数就是那笔开销的上界。
const MAX_MODEL_TOKENS_BYTES: usize = 64 * 1024;

/// 超出上限的条目并入的桶。
const OVERFLOW_MODEL: &str = "其他";

/// 「其他」桶连同数组括号在内序列化后的字节上界（键名、标点与四个数值合计不到 160）。
const OVERFLOW_BUCKET_BYTES: usize = 256;

/// 一个模型条目序列化后的字节**上界**：键名与标点 65 字节、四个数值最多 84 字节，
/// 模型名每个字符转义后最多 6 字节（`\u00XX`）—— 留出余量按
/// `160 + 6 × 名字字节数` 估，外加数组括号与逗号。
///
/// 只用来让记账热路径免掉一次序列化：上界没过预算的表一定装得下。
fn model_accum_ceiling(list: &[ModelAccum]) -> usize {
    list.iter().map(|item| item.model.len() * 6 + 160).sum::<usize>() + list.len() + 1
}

/// 把一张按模型累计的表夹回有界。
///
/// 条数与序列化字节数都没超限就原样返回（记账每次都走这里，常态下一次序列化都
/// 不做；表里已带「其他」桶时允许 `MAX_MODEL_ENTRIES + 1` 条，避免触发归并后当日
/// 后续每次正常请求都重复重排）。超了则先摘出已有的「其他」桶，再将真实模型按
/// 「有真实 token 消耗优先 → 请求数 → token 数降序、名字升序」排一遍 —— 避免
/// 大量 0-token 的 400/404 失败请求挤占名额 —— 保留排在前面、装得下的那些，其余
/// 四个累计字段一并归入「其他」桶，各维之和仍等于总量。
pub(super) fn bound_model_accum(list: &mut Vec<ModelAccum>) {
    let has_overflow = list.iter().any(|item| item.model == OVERFLOW_MODEL);
    let max_entries = MAX_MODEL_ENTRIES + usize::from(has_overflow);
    if list.len() <= max_entries
        && (model_accum_ceiling(list) <= MAX_MODEL_TOKENS_BYTES
            || serde_json::to_vec(list).is_ok_and(|bytes| bytes.len() <= MAX_MODEL_TOKENS_BYTES))
    {
        return;
    }
    let mut overflow = ModelAccum {
        model: OVERFLOW_MODEL.to_string(),
        requests: 0,
        tokens: 0,
        cost_usd: 0.0,
        unpriced_requests: 0,
    };
    let mut has_bucket_data = false;
    let mut idx = 0;
    while idx < list.len() {
        if list[idx].model == OVERFLOW_MODEL {
            let existing = list.swap_remove(idx);
            overflow.requests += existing.requests;
            overflow.tokens += existing.tokens;
            overflow.cost_usd += existing.cost_usd;
            overflow.unpriced_requests += existing.unpriced_requests;
            has_bucket_data = true;
        } else {
            idx += 1;
        }
    }
    list.sort_by(|left, right| {
        (right.tokens > 0)
            .cmp(&(left.tokens > 0))
            .then(right.requests.cmp(&left.requests))
            .then(right.tokens.cmp(&left.tokens))
            .then(left.model.cmp(&right.model))
    });
    // 字节数只算保留候选（排序后的前 MAX_MODEL_ENTRIES 个）：让位的那一段不参与预算
    let sizes: Vec<usize> = list
        .iter()
        .take(MAX_MODEL_ENTRIES)
        .map(|item| serde_json::to_vec(item).map_or(0, |bytes| bytes.len()))
        .collect();
    // 保留前 `keep` 个，其余并入「其他」；字节预算按「保留条目 + 桶 + 两者之间的逗号」算
    let mut keep = MAX_MODEL_ENTRIES.min(list.len());
    let mut used: usize = sizes[..keep].iter().sum();
    while keep > 0 && used + keep + OVERFLOW_BUCKET_BYTES > MAX_MODEL_TOKENS_BYTES {
        keep -= 1;
        used -= sizes[keep];
    }
    for item in list.drain(keep..) {
        overflow.requests += item.requests;
        overflow.tokens += item.tokens;
        overflow.cost_usd += item.cost_usd;
        overflow.unpriced_requests += item.unpriced_requests;
        has_bucket_data = true;
    }
    if has_bucket_data {
        list.push(overflow);
    }
}

/// 单个模型在某天的累计（聚合行的组成部分）
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelAccum {
    pub model: String,
    #[serde(default)]
    pub requests: i64,
    #[serde(default)]
    pub tokens: i64,
    #[serde(rename = "costUsd", default)]
    pub cost_usd: f64,
    #[serde(rename = "unpricedRequests", default)]
    pub unpriced_requests: i64,
}

/// 单个 provider 在某天的累计（聚合行的组成部分，W4 新增）。
///
/// 只存「成功数」而**不存失败数**：失败数 = `requests - successful`，
/// 存两份会出现「对手改过的库，两列对不上账」这种无法判定的状态，
/// 而报表要输出的 `failures` 由一次减法得出，没有信息损失。
///
/// `provider` 为空串表示当天有「未知承载者」的请求（旧版本写出的明细、
/// 或转发前就失败的请求）—— 与 `RequestEntry.provider` 同一口径。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderAccum {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub requests: i64,
    #[serde(default)]
    pub successful: i64,
    #[serde(default)]
    pub tokens: i64,
    #[serde(rename = "costUsd", default)]
    pub cost_usd: f64,
    #[serde(rename = "unpricedRequests", default)]
    pub unpriced_requests: i64,
}

/// 单个账号在某天的累计（聚合行的组成部分）。
///
/// 与 `ProviderAccum` 同形（requests / successful / tokens + 身份），
/// 因为两份累计回答的是同一个问题的两个视角：「谁承载的」与「哪个账号承载的」。
/// 失败数同样由减法得出，不另存一列（理由见 `ProviderAccum`）。
///
/// ── 为什么同时存 id 与 name ──────────────────────────────────
/// `accountId` 是身份、`accountName` 是**当时的展示名快照**：账号可以在账号页
/// 改名，名字变了不该把它拆成两行，所以身份只认 id（见 `push_account_accum`
/// 的匹配规则）；但名字也要一起留下 —— 账号被删除后（明细与聚合的寿命
/// 都长于账号记录）报表仍要显示一个可读的名字，而不是一串 id。
///
/// 两个字段都为空表示「不知道是谁承载的」：走默认登录态转发（未配置账号列表）
/// 或旧版本写出的行。与 provider 的空串同一口径，由展示层给占位文案。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccountAccum {
    #[serde(rename = "accountId", default)]
    pub account_id: String,
    #[serde(rename = "accountName", default)]
    pub account_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default)]
    pub requests: i64,
    #[serde(default)]
    pub successful: i64,
    #[serde(default)]
    pub tokens: i64,
    #[serde(rename = "costUsd", default)]
    pub cost_usd: f64,
    #[serde(rename = "unpricedRequests", default)]
    pub unpriced_requests: i64,
}

/// 统计摘要模式（供 `/api/stats/requests` 控制聚合代价）。
///
/// - `Full`：完整统计（含 `stream` / `costUsd`），保留给测试与全量摘要调用方；
/// - `Facets`：仅统计列表顶部快捷chips需要的计数（失败 / 进行中 / 非流式 / 重试 / 敏感词 / 隐私脱敏），
///   可完全命中局部覆盖索引，避免扫百万级请求表 heap；
/// - `None`：仅返回列表行与匹配计数（用于 1s/5s/20s 后台角标轮询及移动端列表）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SummaryMode {
    #[default]
    Full,
    Facets,
    None,
}

/// 明细查询条件（「模型请求日志」页用）——
/// 路由 `/api/stats/requests` 的查询串解析结果（见 `api::stats_api`）
#[derive(Clone, Debug, Default)]
pub struct RequestQuery {
    pub offset: usize,
    /// 默认 `DEFAULT_LIMIT`，夹在 `[1, MAX_LIMIT]`
    pub limit: Option<usize>,
    /// 精确匹配模型名（`model` 列 = 解析后的名字，报表按它聚合的历史口径）；
    /// None 不过滤
    pub model: Option<String>,
    /// 精确匹配 provider id（`provider` 列）；None 不过滤。
    ///
    /// 空 id 的行（一次都没发出去就失败的请求）**筛不到** —— 那不是某一家的问题，
    /// 用 `status=error` 看它们更直接。界面的下拉也只列出现过的非空 id。
    pub provider: Option<String>,
    /// Some("") 精确匹配未记录客户端，None 不过滤。
    pub client: Option<String>,
    /// 精确匹配客户端 IP（`client_ip` 列）；None 不过滤。
    pub client_ip: Option<String>,
    /// key:<id> / env / none / unknown，与报表的 filterValue 同口径。
    pub api_key: Option<String>,
    pub production_only: bool,
    pub completed_only: bool,
    /// `"ok"` = 2xx / `"error"` = 非 2xx / None 不过滤
    pub status: Option<String>,
    /// 起始毫秒时间戳（闭区间下界）
    pub start: Option<i64>,
    /// 结束毫秒时间戳（**开**区间上界）
    pub end: Option<i64>,
    /// 来源通道筛选：`"gateway"` / `"local_direct"` / None（全部）。
    pub origin: Option<String>,
    /// 传输方式筛选：`"stream"` / `"non_stream"` / None（全部）。
    pub stream: Option<String>,
    /// 网关处理事件筛选：`"retry"` / `"sensitive"` / `"privacy"` / None（全部）。
    pub event: Option<String>,
    /// `view=list` 时仅查询表格展示列与轻量标记，大字段（路由回放 / 重试链 / 脱敏词 / 证据）点开详情再查。
    pub list_only: bool,
    /// 摘要计算模式（由 `summary=0|facets|full` 控制，缺省为 `Full` 保持向后兼容）。
    pub summary_mode: SummaryMode,
}

/// 列表页轻量行结构：不解码 `route` / `attempt_details` / `sensitive_hits` / `client_evidence` 大字段，只保留摘要标记。
pub(super) struct RequestListRow {
    pub row_id: i64,
    pub id: String,
    pub ts: i64,
    pub model: String,
    pub account_id: String,
    pub account_name: String,
    pub status: i64,
    pub duration_ms: i64,
    pub first_response_ms: Option<i64>,
    pub attempts: i64,
    pub error: Option<String>,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_creation_1h_tokens: i64,
    pub cost_usd: Option<f64>,
    pub provider: String,
    pub client_model: String,
    pub upstream_model: String,
    pub client_reasoning: String,
    pub upstream_reasoning: String,
    pub phase: String,
    pub phase_started_at: Option<i64>,
    pub is_test: bool,
    pub client: String,
    pub api_key_id: String,
    pub api_key_name: String,
    pub api_key_source: String,
    pub credit: Option<f64>,
    pub has_route: bool,
    pub vision_mode: String,
    pub has_sensitive_hits: bool,
    pub sensitive_hit_count: i64,
    pub has_privacy_hits: bool,
    pub privacy_hit_count: i64,
    pub privacy_action: String,
    pub has_process_facts: bool,
    pub internal_retries: i64,
    pub has_client_evidence: bool,
    pub recorded_client_name: String,
    pub client_user_agent: String,
    pub origin: String,
    pub client_protocol: String,
    pub upstream_protocol: String,
    pub is_stream: Option<bool>,
    pub reasoning_tokens: i64,
    pub decode_tokens: Option<i64>,
    pub decode_ms: Option<i64>,
    pub decode_status: String,
    pub downstream_request_id: String,
    pub upstream_request_id: String,
    pub service_tier_json: String,
    pub client_ip: String,
    pub local_queue_wait_ms: Option<i64>,
}

#[cfg(test)]
mod route_summary_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stored_route_compacts_2xx_while_preserving_replay_and_flow_fields() {
        let route = json!({
            "strategy": "order",
            "sticky": "session",
            "priority": "sticky_first",
            "stickyHit": true,
            "sessionId": "sess-1",
            "stickyId": "sess-1",
            "sessionSource": "header",
            "picked": "a4",
            "ordered": [
                {"id": "a1"}, {"id": "a2"}, {"id": "a3"}, {"id": "a4"}, {"id": "a5"}
            ],
            "blocked": [
                {"id": "b1"}, {"id": "b2"}, {"id": "b3"}, {"id": "b4"}
            ],
            "orderedTotal": 5,
            "blockedTotal": 4,
            "queuedTotal": 1,
            "blockedByReason": {"cooldown": 4},
            "parallel": {"enabled": true, "concurrency": 2},
            "visionCompatibility": {"mode": "assist_call"},
            "serviceTier": {
                "requested": "priority",
                "outbound": "priority",
                "response": "priority",
                "adaptation": "passthrough"
            },
            "configSnapshot": {
                "groupId": "grp-1",
                "groupName": "Pro",
                "members": [{"id": "m1"}, {"id": "m2"}]
            }
        });
        let compact = stored_route(route.clone(), false);
        assert_eq!(compact["compact"], true);
        assert_eq!(compact["sessionId"], "sess-1");
        assert_eq!(compact["stickyId"], "sess-1");
        assert_eq!(compact["priority"], "sticky_first");
        assert_eq!(compact["parallel"]["concurrency"], 2);
        assert_eq!(compact["visionCompatibility"]["mode"], "assist_call");
        assert_eq!(compact["serviceTier"]["requested"], "priority");
        assert_eq!(compact["serviceTier"]["outbound"], "priority");
        assert_eq!(compact["serviceTier"]["response"], "priority");
        assert_eq!(compact["serviceTier"]["adaptation"], "passthrough");
        assert_eq!(compact["configSnapshot"]["groupId"], "grp-1");
        assert!(compact["configSnapshot"].get("members").is_none());
        let ordered = compact["ordered"].as_array().expect("ordered array");
        assert_eq!(ordered.len(), 3);
        assert!(ordered.iter().any(|item| item["id"] == "a4"), "最终选中的候选必须保留在摘要内");
        assert_eq!(compact["blocked"].as_array().expect("blocked array").len(), 3);

        let full = stored_route(route.clone(), true);
        assert_eq!(full, route, "非 2xx 失败必须保留完整路由快照");
    }
}
