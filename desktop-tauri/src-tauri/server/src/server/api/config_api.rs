//! GET/POST/PUT /api/config —— 网关配置（API Key、语言）。
//!
//! 逐条对齐 Node 版 server.mjs 913-954 行：
//!
//! GET 返回：
//!   `{apiKey: 掩码或null, apiKeySet, locale, defaultModel,
//!     sanitizeBlacklistFingerprints}`
//!   掩码格式沿用 Node 版第 920 行：`前6字符...后4字符`。
//!
//! POST / PUT 接受 `{apiKey?, locale?}`（两者行为完全一致，PUT 是别名，
//! 见 `http::router` 的登记处）；
//!   - apiKey 非字符串、或长度 < 8 → 400 `{"success":false,"error":"API Key 至少需要 8 个字符"}`
//!   - apiKey 为 null → 删除 key
//!   - apiKey 合法但本机加密不可用（密钥文件 / 配置目录建不出来等）→ 500，且
//!     **一个字节都不写**（盘上仍是旧 Key，照常可用；见 `config::set_api_key`）
//!   - locale 非空字符串 → 更新语言
//!   - 写盘后返回 `{success:true,data:{apiKeySet,locale,defaultModel}}`
//!
//! 曾经的 `providerRoute`（provider 路由优先级）已随「账号全局一条队列」下线：
//! 先用哪一家由账号优先级决定，配置里不再有这一项（文件里残留的键原样保留、忽略）。
//!
//! 「运行中立即生效」：Node 版改的是内存里的 opts 对象；这里改的是
//! `server::config` 的 RwLock 快照，鉴权中间件每请求读它 —— 不用重启。
//!
//! 曾经的 `desensitize` 子对象（`{enabled, termCount, roles}` 摘要）随词表方案
//! 一起删除；现在这里透出的是**指纹脱敏开关**（`sanitizeBlacklistFingerprints`），
//! 与 `GET /api/sanitize` 的键同名同值。

use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use serde_json::{json, Value};

use crate::server::config;
use crate::server::errors;
use crate::server::http::{ok_json, parse_body};
use crate::server::logging;
use crate::server::ServerState;

/// API Key 非字符串或不符合强度要求时的兜底错误文案
const API_KEY_TOO_SHORT: &str = "API Key 至少需要 16 个字符";

/// GET /api/config
pub async fn get_config(State(_state): State<ServerState>) -> Response {
    let snapshot = config::current();
    ok_json(json!({
        "apiKey": snapshot.masked_api_key(),
        "apiKeySet": snapshot.api_key_set(),
        "locale": snapshot.locale(),
        "defaultModel": snapshot.default_model(),
        // 指纹脱敏开关（与 GET /api/sanitize 同一个键、同一个值）
        config::KEY_SANITIZE_FINGERPRINTS: snapshot.sanitize_fingerprints(),
        config::KEY_NEW_ACCOUNTS_DISABLED_BY_DEFAULT: config::new_accounts_disabled_by_default(),
        config::KEY_CODEX_DEFAULT_SERVICE_TIER: config::codex_default_service_tier(),
    }))
}

/// POST /api/config（`PUT /api/config` 走同一处理函数，见模块头说明）
///
/// 校验顺序与 Node 版一致：先校验 apiKey（非法直接 400，locale 的改动也不落盘），
/// 再处理 locale。
pub async fn post_config(State(_state): State<ServerState>, body: Bytes) -> Response {
    // 空 body 视为 {}（Node 版 `|| '{}'`）；非法 JSON 给 400 而不是让它冒成 500
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let Some(object) = payload.as_object() else {
        return errors::management_error(400, "请求体必须是 JSON 对象");
    };

    // ── apiKey ──────────────────────────────────────────────
    if let Some(value) = object.get("apiKey") {
        match value {
            // null → 删除 key（对应 Node 版 delete config.apiKey + opts.apiKey = null）
            // 删除不经过加密，不会出现 `Err`（见 `config::set_api_key` 的说明）；落库
            // 失败沿用既有语义（内部已记日志、本次运行已生效，请求照常成功）
            Value::Null => {
                let _ = config::set_api_key(None);
                logging::log("[Config]", "API Key 已清除；模型调用仍需携带启用的 Key");
            }
            Value::String(text) => {
                let validated = match crate::server::core::api_keys::validate_custom_key(text) {
                    Ok(key) => key,
                    Err(message) => return errors::management_error(400, message),
                };
                // 收明文、落 `enc1:` 信封（见 `config::set_api_key`）。加密失败时一个
                // 字节都没写、盘上仍是旧值 —— 必须报出去，绝不能报成功（面板会以为
                // Key 已更新）。与校验不过的 400 不同：请求本身没问题，是本机加密环境
                // 不可用，所以是 500（与 panel 注册的「密码加密失败」同一处置）；
                // 原因一并带上，让用户能照着排查
                if let Err(reason) = config::set_api_key(Some(validated)) {
                    logging::log("[Config]", &format!("❌ API Key 保存失败: {reason}"));
                    return errors::management_error(500, format!("API Key 保存失败: {reason}"));
                }
                // 不打印 key 本身（日志会被导出与截图），只说明已更新
                logging::log("[Config]", "✅ API Key 已更新，客户端需带 Authorization: Bearer <key>");
            }
            // 非 null 且非字符串 → 同一个 400 文案（照抄 Node 版判定）
            _ => return errors::management_error(400, API_KEY_TOO_SHORT),
        }
    }

    // ── locale ──────────────────────────────────────────────
    if let Some(Value::String(text)) = object.get("locale") {
        if !text.is_empty() {
            config::set_locale(text);
            logging::log("[Config]", &format!("计费语言已更新为 {text}"));
        }
    }

    // ── newAccountsDisabledByDefault ────────────────────────
    if let Some(value) = object.get(config::KEY_NEW_ACCOUNTS_DISABLED_BY_DEFAULT) {
        let Some(enabled) = value.as_bool() else {
            return errors::management_error(400, "newAccountsDisabledByDefault 必须是 true 或 false");
        };
        config::set_new_accounts_disabled_by_default(enabled);
        logging::log(
            "[Config]",
            if enabled {
                "新导入/添加的账号默认设为禁用：已开启"
            } else {
                "新导入/添加的账号默认设为禁用：已关闭"
            },
        );
    }

    // ── codexDefaultServiceTier ──────────────────────────────
    if let Some(value) = object.get(config::KEY_CODEX_DEFAULT_SERVICE_TIER) {
        let Some(raw_tier) = value.as_str() else {
            return errors::management_error(400, "codexDefaultServiceTier 必须是字符串（default / priority / ultrafast）");
        };
        let trimmed = raw_tier.trim();
        let normalized = if trimmed.is_empty() {
            "default"
        } else {
            match crate::server::core::service_tier::normalize(trimmed) {
                Some(t @ ("default" | "priority" | "ultrafast")) => t,
                _ => {
                    return errors::management_error(
                        400,
                        "codexDefaultServiceTier 仅支持 default（标准）、priority（快速）或 ultrafast（超高速）",
                    );
                }
            }
        };
        config::set_codex_default_service_tier(normalized);
        logging::log("[Config]", &format!("Codex 网关默认速度档位已更新为 {normalized}"));
    }

    let snapshot = config::current();
    ok_json(json!({
        "apiKeySet": snapshot.api_key_set(),
        "locale": snapshot.locale(),
        "defaultModel": snapshot.default_model(),
        config::KEY_NEW_ACCOUNTS_DISABLED_BY_DEFAULT: config::new_accounts_disabled_by_default(),
        config::KEY_CODEX_DEFAULT_SERVICE_TIER: config::codex_default_service_tier(),
    }))
}

