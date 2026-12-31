//! HTTP 路由处理器（每个文件一组端点，与 Node 版的 route 模块一一对应）。
//!
//! 命名约定：`*_api.rs` 对应 Node 版 src/workbuddy-*-routes.mjs 形态的模块；
//! 单端点模块直接用端点名（health.rs / session.rs）。
//!
//! 现有模块：
//!   health.rs     GET /health
//!   session.rs    GET /api/session、/api/session/login/*、/api/session/refresh|logout、
//!                 POST /auth/login、POST /auth/logout
//!   config_api.rs GET/POST /api/config
//!   logs_api.rs   GET /api/logs、/api/logs/stats、/api/logs/download、DELETE /api/logs
//!   stats_api.rs  GET /api/stats/summary、/api/stats/requests、DELETE /api/stats/requests、
//!                 GET/PUT /api/retention
//!   retry_api.rs  GET/PUT /api/retry（请求重试设置，转发层退避的次数 / 间隔）
//!   queue_api.rs  GET/PUT /api/queue（排队等待：次数与单次时长）
//!   accounts.rs   /api/accounts*（对照 workbuddy-account-routes.mjs）
//!   proxies.rs    /api/proxies*（Clash 读取 + 出口测试）
//!   billing.rs    积分 / 签到 / 运营活动（对照 workbuddy-billing.mjs + server.mjs 871-911 行）
//!   chat.rs       POST /v1/chat/completions、GET /v1/models（对话主链路）
//!   models.rs     POST /api/models/refresh（手动刷新模型清单；管理 API，
//!                 与上一条的对外只读探针是两个分组，见该文件模块头）
//!   sanitize.rs   GET/PUT /api/sanitize（出站指纹脱敏开关）
//!   prompt.rs     GET/PUT /api/prompt（系统提示词模式 + 内容拦截降级状态）
//!   auto_checkin.rs /api/auto-checkin*（定时签到设置 / 手动执行）
//!   scheduled_tasks.rs /api/scheduled-tasks*（间隔型定时任务的开关 / 间隔 / 立即执行）
//!   update.rs     /api/update/*（软件更新检查 / 下载 / 进度 / 取消）
//!   storage_api.rs GET /api/storage（统一库的位置、大小与各表条数，只读）
//!   zcode_captcha.rs GET/POST /api/zcode/captcha（活动套餐通道的人机验证令牌池：
//!                 界面静默铸造后推入，转发层按请求取用）
//!   upgrade_api.rs GET /api/upgrade、POST /api/upgrade/run（旧数据 → SQLite 库）
//!
//! 管理 API 已全部就位（切片 1-6）。stats_api 是统计报表任务新增的唯一模块
//! （切片 7 之后的路由扩展），照同样的分工：新文件 + `http::router` 里登记，
//! 并保持与 Node 版一致的分组（需鉴权的一律挂 `protected`）。

// 「Agent」页：本机 AI 客户端配置接管（列表 / 保存 / 写入 / 预览 / 还原 / 导入）
pub mod agents;
pub mod advertisements;
pub mod vouchers;
pub mod docs;
pub mod agent_resources;
pub(crate) mod capacity_admission;
pub(crate) mod runtime_capacity;
pub mod accounts;
mod accounts_list;
mod account_import_setup;
pub mod accounts_batch;
mod accounts_export;
mod accounts_provider_groups;
mod accounts_sort;
// `/api/accounts/usage` 的查询与结果组装（从 accounts.rs 拆出：余额能力从
// 「只服务 workbuddy」扩到四家混查时新增，见该文件模块头）
pub mod accounts_usage;
pub(crate) mod accounts_usage_snapshot;
// AI 助手（GET/PUT /api/assistant/config + POST /api/assistant/chat）：
// 设置读写与流式对话转发。工具定义与执行都在前端，后端不认识任何工具，
// 见该文件模块头
pub mod assistant;
pub mod assistant_history;
pub mod assistant_images;
// 工具服务（「工具服务」页）：列表 / 开关 / 超时 / 上游提供商 / 视觉配置 /
// 本机接入的管理面，以及对外运行时端点（Skill / MCP / REST）。上游配置与
// 编排在 `core::tool_services`，见那两个文件模块头
pub mod tools;
pub mod transcriptions;
pub mod tts;
pub mod tools_custom;
pub mod tool_runtime;
pub mod tool_image_admin;
pub mod tool_images;
mod tool_image_results;
mod image_input;
// 整库备份 / 恢复（设置页「整库备份 / 恢复」，SQL 文本形态；核心在
// `db::backup`，替换语义与账号 JSON 导入的 merge 是两条独立通道）
pub mod backup_api;
pub mod auto_checkin;
// 长度截断的自动续写（开关 + 轮数上限）：`GET/PUT /api/auto-continue`。
// 判据与执行链在 `core::upstream::continuation`，这里只是那两个数的读写入口；
// 独立成文件而不是塞进 config_api —— 理由见该模块头。
pub mod auto_continue;
pub mod safeguards;
pub mod billing;
pub mod branding;
pub mod captcha;
pub mod chat;
// 签到中心的聚合快照（GET /api/checkin-center）：分组口径在后端唯一化，
// 资格类状态由前端按需惰性查询，见该文件模块头
pub mod checkin_center;
pub mod campaign_rewards;
// 云同步（设置页「数据 → 云同步」）：WebDAV / S3 兼容存储上的业务数据快照。
// 范围与密钥封装见 `core::cloud_sync` 的模块头
pub mod cloud_sync;
// 签到记录明细台账（GET/DELETE /api/checkin-records）：每账号一行的成败与
// 收益明细，记账点在 `core::billing::checkin::run_checkin`，见该文件模块头
pub mod checkin_records;
// 定时签到的**条目**（GET/POST /api/checkin-schedules + {id}/delete|run）：
// 总开关仍在 /api/auto-checkin，条目 CRUD 在这里，见该文件模块头
pub mod checkin_schedules;
pub mod cline_headers;
pub mod codearts_welfare;
pub mod compact_routes;
// 路由页「标题生成」的配置接口（GET/PUT /api/models/title-routes）
pub mod title_routes;
pub mod client_identification;
pub mod config_api;
// WorkBuddy 成长任务（查询 / 执行 / 开学季 / 猫猫旅行）：从参考项目
// workbuddy2api 的 task_runner.py 移植，见该文件模块头
pub mod growth;
// 猫猫旅行的**定时排程**管理接口（开关 / 时刻 / 立即巡检）：
// 调度体在 `core::growth_scheduler`，这里只是管理面
pub mod growth_schedule;
// 网关面（`/v1/*`）跨域访问开关：`GET/PUT /api/cors`（与 `/api/sanitize`
// 同形的单开关端点，见该文件模块头）
pub mod cors;
pub mod quota;
// 自定义提供商的管理接口（新建时顺带创建首个账号；存储与账号接入见
// `core::custom_providers` 与 `core::account_store::custom_accounts`）
pub mod custom_providers;
pub mod debug_api;
pub mod decisions;
mod date_range;
// 进行中行的断线兜底守卫（从 pipeline.rs 拆出：那边已近 1000 行，而它是
// 「handler 被 axum 取消时补 408 终态」这一件事的完整封装，见该文件模块头）
pub mod disconnect_guard;
pub mod embeddings;
pub mod gemini;
pub mod health;
// 「从其他工具导入」的扫描接口（当前来源：cc-switch；存储读取见
// `core::import_ccswitch`）
pub mod import_sources;
pub mod images;
mod image_assets;
mod image_output;
pub mod keys_api;
/// 保活换行丢弃开关（`/api/keepalive-strip`）：与 `/api/sanitize`、`/api/debug`
/// 同形的单开关端点，独立成文件而不是塞进 config_api —— 理由见该模块头。
pub mod keepalive;
pub mod logs_api;
pub mod maintenance;
pub mod model_manage;
pub(crate) mod model_access;
// models.dev 模型元数据（开关 / 状态 / 立即刷新）：与「逐家上游目录」的
// /api/models/refresh 分开，理由见该文件模块头
pub mod model_meta;
pub mod model_pricing;
// 模型测试（模型管理页操作列的「测试」）：挂管理面、走真实转发链路，
// 只把候选收窄到「这一家 × 这一个账号」并把流量标成测试，见该文件模块头
pub mod model_fingerprint;
pub mod model_test;
mod model_test_images;
pub mod models;
pub mod notifications;
// Ollama 兼容入口（Visual Studio Copilot Chat BYOM 等本地 Ollama 客户端）
pub mod ollama;
// Loomy 新手任务的查询 / 一键领取（签到后在界面弹窗），见该文件模块头
pub mod onboarding;
mod officeace_subscription;
pub mod panel;
pub mod panel_events;
pub mod panel_oauth;
pub mod pipeline;
mod live_progress;
mod record_persist;
// 提供商插件包的管理面（列表 / 安装 / 卸载 / 启停）：插件是用户安装的，
// 这一组端点就是「装插件」的唯一入口，见该文件模块头
pub mod plugins;
mod plugins_list;
pub mod plugin_tasks;
pub mod plugin_login;
pub mod plugin_helpers;
pub mod plugin_desktop_import;
pub mod plugin_desktop_launch;
pub mod plugin_permissions;
pub mod plugin_icons;
pub mod plugin_provider_settings;
pub mod plugin_third_party;
// 插件 UI 资源的托管（`/plugins/{pack}/ui/*`）：插件包可以带页面，由网关
// 出静态资源、客户端 iframe 嵌入。不挂 protected —— 见该文件模块头
pub mod plugin_ui;
// 插件页的设计令牌（`/plugins/theme.css`）：把宿主那份 `ui/css/tokens.css`
// 原样出给 iframe 里的插件页，让迁移过来的页面与宿主同一套色板 / 圆角 / 阴影
pub mod plugin_theme;
pub mod prompt;
pub mod privacy;
pub mod prompt_rules;
pub mod protocol;
mod queued_sse;
// `/v1/responses` 的 WebSocket 入口：复用 POST handler 产出的 SSE 帧，
// 连接内补齐 `previous_response_id`，见该文件模块头
pub mod responses_ws;
pub mod proxies;
pub mod qoder_umid;
pub mod queue_api;
// 会话图片压缩设置（GET/PUT /api/image-compress）：开关 + 长边 / 质量 / 阈值三项，
// 实施点在 `core::upstream::payload` 的 send_body（只作用在对话链路，生图不经过），
// 见该文件模块头
pub mod image_compress;
pub mod vision_compat;
pub mod web_tools;
mod vision_compat_record;
pub mod retry_api;
pub(crate) mod request_prepare;
// 开发者角色兼容开关（GET/PUT /api/developer-role-compat）：与 /api/sanitize
// 同形的单开关端点，转换实施点在 `core::upstream::payload` 的 send_body，
// 见该文件模块头
pub mod role_compat;
// 第三方模型回答完自动折叠过程开关（GET/PUT /api/reasoning-collapse）：与
// /api/developer-role-compat 同形的单开关端点，实施点在
// `core::protocol::responses` 的 Responses 事件重建层，见该文件模块头
pub mod reasoning_collapse;
pub mod rerank;
pub mod routing_errors;
pub mod routing_parallel;
pub mod routing_api;
pub mod routing_flow;
pub mod routing_groups;
pub mod routing_trace;
pub mod routing_workspace;
pub mod sanitize;
pub mod scheduled_tasks;
pub mod task_jobs;
pub mod task_plugins;
pub mod local_collectors;
pub mod session;
pub mod settings_bootstrap;
// 侧边栏布局（GET/PUT /api/sidebar-layout）：桌面壳与网页端两个 origin
// 共享同一份菜单布局，见该文件模块头
pub mod sidebar_layout;
pub mod stats_api;
pub mod storage_api;
pub mod stream_keepalive;
pub mod timeouts_api;
pub mod update;
pub mod upgrade_api;
// 余额自动查询全局调度策略（GET/PUT /api/usage-schedule）
pub mod usage_schedule;
// 活动套餐通道的人机验证令牌池（界面铸造 → 网关消费），见该文件模块头
pub mod zcode_captcha;
// 令牌池的**补货节奏**设置（目标 / 轮询间隔 / 单轮上限），见该文件模块头
pub mod zcode_captcha_pool;
pub mod zcode_claim;
pub mod zcode_claim_verification;
pub mod zcode_switch_import;
// 旧版客户端的设置地址兼容入口。
pub mod zcode_version;
// 设置页「版本信息」：环境 / 版本 / 路径 / 开关状态的一次性读数
// （`GET /api/system-info`，见该文件模块头）
pub mod system_info;
