//! OpenCode Zen 免费档 **v2 车道**的协议层（纯函数，无网络）。
//!
//! 与 `providers::custom::emulation`（v1 车道：哈希派生 session、`bash`+`read`
//! 两个桩工具、`opencode/1.18.31` UA）的关系：
//!
//!   - `emulation` 继续服务所有**未开启新链路**的存量账号，行为一字不改；
//!   - 本模块只回答 v2 免费档（`/inference/v1`）的四类协议事实：session 编码、
//!     请求体整形（工具集 + 官方 prompt 现场渲染）、出站头集合、免费模型判定。
//!     发不发、发给谁由 `zen_free` 的传输分支决定（P2 接入）。
//!
//! 每条规则都来自对现役 Go 链路（oc2api）源码与活体实测的核对，权威说明在
//! 各自的子模块头里；改动本模块前先读对应子模块的注释，不要凭"看起来像"改。
//!
//! 与 `emulation` 的第三个区别：本模块**不做**会话粘性派生（v1 的"同一场对话
//! 同一个 session"在 v2 是错的 —— 上游按 session 单次使用判定，每次上游试探
//! 必须重新 mint），粘性键由调用方用首条 user 消息另行维护。

pub mod bridge;
pub mod bun;
pub mod exits;
pub mod model;
pub mod orchestrator;
pub mod prompt;
pub mod record;
pub mod restore;
pub mod rotate;
pub mod route;
pub mod session;
pub mod wire;

/// v2 车道的编译下限客户端版本（`version_watch` 跟随前的固定值）。
///
/// 上游按模型设了最低客户端版本，低于它回与配额同形的 429；`2.4.3` 是
/// 2026-12-02 核对的官方 2.4.3 客户端版本，运行时可用
/// `AGENT2API_OPENCODE_CLIENT_VERSION` 覆盖做 A/B。
pub const DEFAULT_CLIENT_VERSION: &str = "2.4.3";

/// v2 车道的免费档端点（旧 `/zen/v1` 已废弃，打它一律 403）。
pub const FREE_TIER_BASE_URL: &str = "https://opencode.ai/inference/v1";
