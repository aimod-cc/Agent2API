//! 自定义提供商的**余额查询**：十种方案的编排（认证、打哪个地址、读成什么）。
//!
//! ── 为什么自定义家也要有余额查询 ─────────────────────────────
//! 内置家各有一条自己的余额链路（`providers/*/balance.rs`），而自定义家
//! （含「预置 API」卡片建的那些）此前一律没有 —— 余额列永远显示「—」。
//! 但用户接的很多上游**自己就有余额接口**（DeepSeek 的 `/user/balance`、
//! NewAPI 的 `/api/user/self`、OpenCode Go 的 `/v1/usage`…），把它们接进来，
//! 自定义上游就和内置家一样能看余额、能自动查询、能被限制器按余额跳过。
//!
//! ── 方案从哪来（不是用户手选的）──────────────────────────────
//! 预置卡片在创建时把方案写进**提供商记录**的 `balanceScheme`
//! （见 `custom_providers` 的说明），读取链路只认这一个事实来源：
//! 方案 = 「这一家是谁」的派生，用户不需要（也不该）在界面上选它。
//! 手工新建的家没有这个键，也就没有余额查询 —— 猜域名只会把别人的接口
//! 当成它的打。
//!
//! ── 七种方案（移植来源 OmniProxy `server/src/utils/providerBalance.ts`；国际站为自研补充）──
//! | 方案 | 打哪里 | 认证 | 主读数 |
//! |---|---|---|---|
//! | `sub2api` | `{base}/v1/usage` | 账号 API Key（Bearer） | 剩余额度（`quota.limit/used`，单位默认 USD） |
//! | `new_api` | `{base}/api/user/self` + `{base}/api/status` + `{base}/api/subscription/self` | **控制台访问令牌**（Bearer + 可选 `new-api-user` 头） | 有效订阅额度与钱包 `data.quota`，按 `/api/status` 的显示口径换算成货币 |
//! | `deepseek` | `{base}/user/balance` | 账号 API Key（Bearer） | `balance_infos[].total_balance`（多币种） |
//! | `opencode` | `{base}/v1/usage` | 账号 API Key（Bearer） | rolling / weekly / monthly 三窗口剩余百分比 |
//! | `sensenova` | `platform.sensenova.cn` 控制面（与 base 无关） | **控制台账号密码**换 JWT（见 `sensenova_auth`） | 通用池 / Flash-Lite 池各 5 小时 / 7 天窗口剩余百分比 + 活动返赠 |
//! | `zhipu` | `bigmodel.cn` 控制台（与 base 无关） | **控制台令牌** | 账户余额（人民币元） |
//! | `zhipu_zai` | `api.z.ai` 控制面（与 base 无关） | 账号 API Key 铸 **SIGN 签名**（见 `zhipu_sign_jwt`） | 账户余额（美元） |
//! | `kimi_code` | `api.kimi.com/coding/v1/usages`（固定域名，与 base 无关） | 账号 API Key（Bearer） | 5 小时 / 月度窗口剩余百分比 |
//!
//! 前四个打的是**用户填的 base**；后三个打的是**各自的控制台域**（余额记在
//! 控制台账户上，与推理端点不是同一个站点）—— 这是这一层唯一容易搞错的地方。
//! 智谱两站同一条账户报告接口，但鉴权（控制台令牌 vs API Key 签名）与币种
//! （人民币 vs 美元）都不同，所以是两个方案而不是一个方案的两个参数。
//!
//! ── 凭证存哪（与内置家的区别）────────────────────────────────
//! 内置家的查询凭证多数就是转发凭证（token 一把通用）；这七家里有三家
//! 要**另一份**凭证（NewAPI 的访问令牌、商汤的控制台账号密码、智谱国内站的
//! 控制台令牌），落在账号记录的 `balanceQuery` 键里（见 `custom_accounts`）。
//! sub2api / deepseek / opencode / zhipu_zai 四家用账号自己的 API Key，
//! 不需要额外配置 —— 与用户「DeepSeek 不用额外填东西」的口径一致。
//!
//! ── 出口与超时 ──────────────────────────────────────────────
//! 出网走**账号自己的代理**（`credential.proxy`）：余额接口打的就是这条账号
//! 访问上游的那条线路，用户在那里配的代理对它是同一件事（与内置家「各链路
//! 自成一套」的差异在于：自定义上游的域是用户自己填的，网关无从判断它该不该
//! 走代理，跟随转发线路是最不意外的口径）。超时 20 秒 —— `egress` 的默认
//! read_timeout 是 600 秒（给 SSE 的），不设总超时会让一个挂住的查询把界面
//! 转到天荒地老。
//!
//! ── 硬约束 ──────────────────────────────────────────────────
//! release 是 `panic=abort`：本文件零 unwrap / expect / panic。

use serde_json::Value;
use url::Url;

use crate::server::core::account_store::custom_accounts::{CustomBalanceQuery, CustomCredential};
use crate::server::core::account_store::AccountStore;
use crate::server::core::auth_http::{looks_like_html, send_raw_with_policy, ApiResponse};
use crate::server::core::custom_providers::{
    self, BALANCE_SCHEME_DEEPSEEK, BALANCE_SCHEME_KIMI_CODE, BALANCE_SCHEME_NEW_API,
    BALANCE_SCHEME_OPENCODE, BALANCE_SCHEME_OPENROUTER, BALANCE_SCHEME_SENSENOVA,
    BALANCE_SCHEME_SUB2API, BALANCE_SCHEME_ZHIPU, BALANCE_SCHEME_ZHIPU_CODING,
    BALANCE_SCHEME_ZHIPU_ZAI, BALANCE_SCHEME_ZHIPU_ZAI_CODING,
};
use crate::server::core::egress;
use crate::server::core::proxies::ResolvedProxy;
use crate::server::core::providers::adapter::usage_not_configured;
use crate::server::errors::GatewayError;
use crate::server::logging;

use super::balance_kimi_code as kimi_code;
use super::balance_new_api as new_api;
use super::balance_openrouter as openrouter;
use super::balance_parse as parse;
use super::balance_zhipu_coding as zhipu_coding;
use super::sensenova_auth;

/// 余额请求超时（与内置家的余额实现同一量级：15~20 秒）
const REQUEST_TIMEOUT_MS: u64 = 20_000;

/// 智谱控制台域（余额记在控制台账户上，与推理端点无关）
const ZHIPU_CONSOLE_BASE: &str = "https://bigmodel.cn";

/// 智谱国内站 Coding 套餐余量接口（直接用账号自己的 API Key 鉴权）
const ZHIPU_CODING_QUOTA_URL: &str = "https://open.bigmodel.cn/api/monitor/usage/quota/limit";

/// 智谱国际站（z.ai）的账户报告接口。`/api` 这一段是**服务路径**的一部分
/// （biz 网关挂在 `api.z.ai/api` 下），不是推理前缀；地址同样固定，与
/// 提供商 base 无关（余额记在控制台账户上）。
const ZHIPU_ZAI_BALANCE_URL: &str =
    "https://api.z.ai/api/biz/account/query-customer-account-report";

/// 智谱国际站（z.ai）Coding 套餐余量接口（直接用账号自己的 API Key 鉴权）
const ZHIPU_ZAI_CODING_QUOTA_URL: &str = "https://api.z.ai/api/monitor/usage/quota/limit";

/// Kimi Code 订阅用量接口（直接用账号自己的 API Key Bearer 鉴权；固定域名，与 base 无关）
const KIMI_CODE_USAGE_URL: &str = "https://api.kimi.com/coding/v1/usages";

/// 余额查询方案（与提供商记录的 `balanceScheme` 一一对应）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scheme {
    Sub2api,
    NewApi,
    DeepSeek,
    Opencode,
    Openrouter,
    Sensenova,
    Zhipu,
    ZhipuCoding,
    ZhipuZai,
    ZhipuZaiCoding,
    KimiCode,
}

impl Scheme {
    /// 方案 id → 枚举（未知 id 给 None；id 的合法性由 `custom_providers` 保证）
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            BALANCE_SCHEME_SUB2API => Some(Scheme::Sub2api),
            BALANCE_SCHEME_NEW_API => Some(Scheme::NewApi),
            BALANCE_SCHEME_DEEPSEEK => Some(Scheme::DeepSeek),
            BALANCE_SCHEME_OPENCODE => Some(Scheme::Opencode),
            BALANCE_SCHEME_OPENROUTER => Some(Scheme::Openrouter),
            BALANCE_SCHEME_SENSENOVA => Some(Scheme::Sensenova),
            BALANCE_SCHEME_ZHIPU => Some(Scheme::Zhipu),
            BALANCE_SCHEME_ZHIPU_CODING => Some(Scheme::ZhipuCoding),
            BALANCE_SCHEME_ZHIPU_ZAI => Some(Scheme::ZhipuZai),
            BALANCE_SCHEME_ZHIPU_ZAI_CODING => Some(Scheme::ZhipuZaiCoding),
            BALANCE_SCHEME_KIMI_CODE => Some(Scheme::KimiCode),
            _ => None,
        }
    }

    /// 展示名（错误与日志文案里说清是哪一条链路）
    pub fn label(self) -> &'static str {
        match self {
            Scheme::Sub2api => "Sub2API",
            Scheme::NewApi => "NewAPI",
            Scheme::DeepSeek => "DeepSeek",
            Scheme::Opencode => "OpenCode Go",
            Scheme::Openrouter => "OpenRouter",
            Scheme::Sensenova => "商汤日日新",
            Scheme::Zhipu => "智谱",
            Scheme::ZhipuCoding => "智谱 Coding",
            Scheme::ZhipuZai => "智谱（z.ai 国际）",
            Scheme::ZhipuZaiCoding => "智谱 Coding（z.ai 国际）",
            Scheme::KimiCode => "Kimi Code 订阅",
        }
    }

    /// 缺凭证时告诉用户「去哪儿补、补什么」（拼进 `usage_not_configured`）
    fn credential_hint(self) -> &'static str {
        match self {
            Scheme::Sub2api
            | Scheme::DeepSeek
            | Scheme::Opencode
            | Scheme::Openrouter
            | Scheme::ZhipuCoding
            | Scheme::ZhipuZai
            | Scheme::ZhipuZaiCoding
            | Scheme::KimiCode => "账号自己的 API Key",
            Scheme::NewApi => "查询设置里的访问令牌（Access Token）",
            Scheme::Sensenova => "查询设置里的账号与密码",
            Scheme::Zhipu => "查询设置里的控制台令牌",
        }
    }
}

/// 这一家有没有余额查询能力：自定义家 + 提供商记录里登记了方案。
///
/// 消费方是 `usage_query` 的批量过滤与账号公开形态（前端据此渲染余额按钮与
/// 「查询设置」段）—— 两处必须同判据，所以只有这一个入口。
pub fn supports_usage(provider_id: &str) -> bool {
    custom_providers::is_custom_provider_id(provider_id)
        && custom_providers::balance_scheme_of(provider_id).is_some()
}

/// 查询某账号的余额（归一化形状见 `ProviderAdapter::query_usage` 文档）。
///
/// 失败语义与内置家一致：`Err` 表示这次查询失败（由调用方写进结果的
/// `error` 字段，批量查询不因单账号失败中断）；「凭证还没配」用
/// [`usage_not_configured`] 的 400 + 机器可识别 code，前端显示成中性提示。
pub async fn query_usage(store: &AccountStore, account_id: &str) -> Result<Value, GatewayError> {
    let credential = store
        .custom_credential_by_id(account_id)
        .ok_or_else(|| GatewayError::with_status(404, "账号不存在"))?;
    if let Some(message) = &credential.proxy_error {
        return Err(GatewayError::with_status(502, message.clone()).with_code("account_proxy_unavailable"));
    }
    let Some(provider_id) = store.custom_account_provider(account_id) else {
        return Err(GatewayError::with_status(
            501,
            "该账号不是自定义提供商的账号，无法用余额方案查询",
        ));
    };
    let scheme_id = custom_providers::balance_scheme_for_account(
        &provider_id,
        credential.base_url_override.as_deref(),
    )
    .ok_or_else(|| {
        GatewayError::with_status(
            501,
            format!(
                "该提供商没有登记余额查询方案（{provider_id}）：请用「预置 API」里的卡片重建，\
                 或在账号设置里补上查询凭证"
            ),
        )
    })?;
    let scheme = Scheme::from_id(&scheme_id).ok_or_else(|| {
        GatewayError::with_status(
            501,
            format!("未知的余额查询方案 {scheme_id}（记录可能被手改过）"),
        )
    })?;
    let provider = custom_providers::get(&provider_id).unwrap_or(Value::Null);
    let label = provider
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| scheme.label().to_string());
    // 账号可以覆盖 base（记录里的 `baseUrl` 覆盖项），缺省回落提供商的
    let base_url = credential
        .base_url_override
        .clone()
        .or_else(|| {
            provider
                .get("baseUrl")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    let query = store
        .custom_balance_query_by_id(account_id)
        .unwrap_or_else(empty_query);
    let proxy = credential.proxy.as_ref();
    let system_proxy = proxy.is_none() && !credential.proxy_direct;
    let user_agent = crate::server::core::user_agent::override_value(&provider_id, &credential.user_agent);
    crate::server::core::user_agent::scope(user_agent, async {
        let label = label.as_str();
        // 错误与日志文案一律用提供商的展示名，不用余额方案名。
        let what = |kind: &str| format!("{label} {kind}");
        let mut report = match scheme {
            Scheme::Sub2api => {
                let key = require_api_key(&credential, scheme, label)?;
                let url = build_url(&base_url, Api::Usage)?;
                let payload = get_json(&url, &bearer(&key), proxy, system_proxy, &what("余额")).await?;
                parse::parse_sub2api(&payload).ok_or_else(|| invalid_response(label))
            }
            Scheme::DeepSeek => {
                let key = require_api_key(&credential, scheme, label)?;
                let url = build_url(&base_url, Api::DeepSeekBalance)?;
                let payload = get_json(&url, &bearer(&key), proxy, system_proxy, &what("余额")).await?;
                parse::parse_deepseek(&payload).ok_or_else(|| invalid_response(label))
            }
            Scheme::Opencode => {
                let key = require_api_key(&credential, scheme, label)?;
                let url = build_url(&base_url, Api::Usage)?;
                let payload = get_json(&url, &bearer(&key), proxy, system_proxy, &what("用量")).await?;
                parse::parse_opencode(&payload).ok_or_else(|| invalid_response(label))
            }
            Scheme::Openrouter => {
                query_openrouter(&credential, &base_url, proxy, system_proxy, label).await
            }
            Scheme::NewApi => query_new_api_with_policy(&base_url, &query, proxy, system_proxy, label).await,
            Scheme::Zhipu => query_zhipu(&query, proxy, system_proxy, label).await,
            Scheme::ZhipuCoding => {
                query_zhipu_coding(&credential, scheme, ZHIPU_CODING_QUOTA_URL, proxy, system_proxy, label).await
            }
            Scheme::ZhipuZai => query_zhipu_zai(&credential, proxy, system_proxy, label).await,
            Scheme::ZhipuZaiCoding => {
                query_zhipu_coding(&credential, scheme, ZHIPU_ZAI_CODING_QUOTA_URL, proxy, system_proxy, label)
                    .await
            }
            Scheme::Sensenova => query_sensenova(store, &credential, &query, proxy, system_proxy, label).await,
            Scheme::KimiCode => query_kimi_code(&credential, scheme, proxy, system_proxy, label).await,
        }?;
        report["quotaSources"] = Value::Array(super::quota::sources(&provider_id, scheme, &report));
        Ok(report)
    }).await
}

/// NewAPI：账户钱包余额（`/api/user/self`）+ 显示口径（`/api/status`）+ 订阅额度
/// （`/api/subscription/self`）。
///
/// 状态接口是公开的、订阅接口在旧版 OneAPI/NewAPI 站点可能不存在（404），
/// 两者都按可选读取处理，拿不到时不阻断主查询 —— 读不到订阅时回退到钱包 `data.quota`。
#[cfg(test)]
pub(super) async fn query_new_api(
    base_url: &str,
    query: &CustomBalanceQuery,
    proxy: Option<&ResolvedProxy>,
    label: &str,
) -> Result<Value, GatewayError> {
    query_new_api_with_policy(base_url, query, proxy, false, label).await
}

pub(super) async fn query_new_api_with_policy(
    base_url: &str,
    query: &CustomBalanceQuery,
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
    label: &str,
) -> Result<Value, GatewayError> {
    let scheme = Scheme::NewApi;
    let token = query.access_token.trim();
    if token.is_empty() {
        return Err(usage_not_configured(label, scheme.credential_hint()));
    }
    let self_url = build_url(base_url, Api::NewApiSelf)?;
    let status_url = build_url(base_url, Api::NewApiStatus)?;
    let subscription_url = build_url(base_url, Api::NewApiSubscription)?;
    let mut headers = vec![("Authorization".to_string(), format!("Bearer {token}"))];
    let user_id = query.user_id.trim();
    if !user_id.is_empty() {
        headers.push(("new-api-user".to_string(), user_id.to_string()));
    }
    let account = get_json(&self_url, &headers, proxy, system_proxy, &format!("{label} 账户余额")).await?;
    let Some((remaining, used)) = new_api::parse_new_api_account(&account) else {
        return Err(invalid_response(label));
    };
    let status_what = format!("{label} 站点状态");
    let sub_what = format!("{label} 订阅额度");
    let (status_res, sub_res) = tokio::join!(
        get_json(&status_url, &[], proxy, system_proxy, &status_what),
        get_json(&subscription_url, &headers, proxy, system_proxy, &sub_what),
    );
    let status = status_res.ok();
    let subscription_payload = sub_res.ok();
    let display = status.as_ref().and_then(new_api::new_api_display);
    let now_ms = logging::now_ms();
    let subscription = subscription_payload
        .as_ref()
        .and_then(|payload| new_api::parse_new_api_subscription(payload, now_ms));
    Ok(new_api::new_api_document(
        remaining,
        used,
        display.as_ref(),
        &account,
        status.as_ref(),
        subscription.as_ref(),
        subscription_payload.as_ref(),
    ))
}

/// 智谱：`bigmodel.cn` 控制台的账户余额（金额是人民币元）。
///
/// 地址**固定在控制台域**（与提供商 base 无关）：智谱的余额记在开放平台账户
/// 上，推理端点（`open.bigmodel.cn/api/…` 或国际站 `api.z.ai`）不提供余额接口。
/// 令牌是控制台登录 Cookie `bigmodel_token_production` 的值（源实现同口径）。
async fn query_zhipu(
    query: &CustomBalanceQuery,
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
    label: &str,
) -> Result<Value, GatewayError> {
    let scheme = Scheme::Zhipu;
    let token = query.token.trim();
    if token.is_empty() {
        return Err(usage_not_configured(label, scheme.credential_hint()));
    }
    let url = format!("{ZHIPU_CONSOLE_BASE}/api/biz/account/query-customer-account-report");
    // 这个接口认的是**裸令牌**头（不是 Bearer），照源实现原样发
    let headers = vec![("Authorization".to_string(), token.to_string())];
    let payload = get_json(&url, &headers, proxy, system_proxy, &format!("{label} 账户余额")).await?;
    parse::parse_zhipu(&payload, "CNY", "智谱控制台令牌无效或已过期")
        .map_err(|message| GatewayError::with_status(502, message))
}

/// 智谱 / z.ai Coding 套餐余量（`/api/monitor/usage/quota/limit`）：
/// 直接用账号自己的 API Key 裸值鉴权（不带 `Bearer`），无需控制台 Cookie 令牌。
async fn query_zhipu_coding(
    credential: &CustomCredential,
    scheme: Scheme,
    url: &str,
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
    label: &str,
) -> Result<Value, GatewayError> {
    let key = require_api_key(credential, scheme, label)?;
    let headers = vec![
        ("Authorization".to_string(), key),
        ("Content-Type".to_string(), "application/json".to_string()),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    let payload = get_json(url, &headers, proxy, system_proxy, &format!("{label} 套餐余量")).await?;
    zhipu_coding::parse_zhipu_coding(&payload, "智谱 API Key 无效或无 Coding 套餐查询权限")
        .map_err(|message| GatewayError::with_status(502, message))
}

/// Kimi Code 订阅用量（`/coding/v1/usages`）：直接用账号自己的 API Key
/// （Bearer）查询 5 小时 / 月度窗口的剩余百分比，无需额外配置。
async fn query_kimi_code(
    credential: &CustomCredential,
    scheme: Scheme,
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
    label: &str,
) -> Result<Value, GatewayError> {
    let key = require_api_key(credential, scheme, label)?;
    let mut headers = bearer(&key);
    headers.push(("Accept".to_string(), "application/json".to_string()));
    let payload = get_json(
        KIMI_CODE_USAGE_URL,
        &headers,
        proxy,
        system_proxy,
        &format!("{label} 订阅用量"),
    )
    .await?;
    kimi_code::parse_kimi_usage(&payload, "Kimi Code API Key 无效或无订阅用量查询权限")
        .map_err(|message| GatewayError::with_status(502, message))
}

/// 智谱国际站（z.ai）：同一条账户报告接口，金额是**美元**。
///
/// ── 凭证为什么不是控制台令牌 ────────────────────────────────
/// z.ai 的控制台类接口只认**签名凭证**：把账号 API Key（`{id}.{secret}` 形态）
/// 现场铸成智谱式 SIGN JWT（见 [`zhipu_sign_jwt`]），裸 API Key 会被拒
/// （上游在缺 / 坏 Authorization 时都回信封 `code:1001`，实测如此）。API Key
/// 本来就是转发要填的，这一支因此**不需要额外配置** —— 与 deepseek / opencode
/// 同一档，界面不出现任何输入框。
async fn query_zhipu_zai(
    credential: &CustomCredential,
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
    label: &str,
) -> Result<Value, GatewayError> {
    let scheme = Scheme::ZhipuZai;
    let key = require_api_key(credential, scheme, label)?;
    let jwt = zhipu_sign_jwt(&key).ok_or_else(|| {
        GatewayError::with_status(
            400,
            format!(
                "{label} 的 API Key 不是智谱的「id.secret」形态，无法用它查询余额：\
                 请到 z.ai 控制台重新生成 API Key"
            ),
        )
    })?;
    // 同国内站：认的是**裸签名**头（不是 Bearer）
    let headers = vec![("Authorization".to_string(), jwt)];
    let payload = get_json(
        ZHIPU_ZAI_BALANCE_URL,
        &headers,
        proxy,
        system_proxy,
        &format!("{label} 账户余额"),
    )
    .await?;
    parse::parse_zhipu(&payload, "USD", "智谱 API Key 签名无效或已过期")
        .map_err(|message| GatewayError::with_status(502, message))
}

/// 把智谱的 API Key（`{id}.{secret}` 形态）铸成控制台类接口认的**签名凭证**
/// （官方 JWT 鉴权那套：HS256、header 带 `sign_type: SIGN`）。
///
/// 三段都是 base64url（**无填充**）：header 固定为
/// `{"alg":"HS256","sign_type":"SIGN"}`，payload 是
/// `{api_key: <id 半段>, exp, timestamp}`（毫秒；exp 一小时后 —— 服务端只验
/// 「没过期」，每次查询现铸一把，不需要缓存与续期），签名用 secret 半段对
/// `header.payload` 做 HMAC-SHA256。铸不出（Key 没有 `id.secret` 的点分形态）
/// 给 None —— 调用方把它当成一条可读的配置错误。
fn zhipu_sign_jwt(api_key: &str) -> Option<String> {
    use base64::Engine;
    use hmac::Mac;
    type HmacSha256 = hmac::Hmac<sha2::Sha256>;
    let (id, secret) = api_key.trim().split_once('.')?;
    let (id, secret) = (id.trim(), secret.trim());
    if id.is_empty() || secret.is_empty() {
        return None;
    }
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header = engine.encode(br#"{"alg":"HS256","sign_type":"SIGN"}"#);
    let now = chrono::Utc::now().timestamp_millis();
    let payload = engine.encode(
        serde_json::to_vec(&serde_json::json!({
            "api_key": id,
            "exp": now + 3_600_000,
            "timestamp": now,
        }))
        .ok()?,
    );
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(format!("{header}.{payload}").as_bytes());
    let signature = engine.encode(mac.finalize().into_bytes());
    Some(format!("{header}.{payload}.{signature}"))
}

/// 商汤日日新：登录票（缓存优先）→ 控制面的双积分池用量。
///
/// 票的续期策略与源实现一致：缓存里有**没过期**（提前 60 秒算过期）的票就直接
/// 用，否则用账号密码重登一次并把新票写回记录（下一次查询就不必再登）。
/// 重登失败是**查询失败**（502）而不是「未配置」—— 用户已经把账号密码配好了，
/// 失败的原因在上游（密码错、风控、网络），文案要如实反映。
async fn query_sensenova(
    store: &AccountStore,
    credential: &CustomCredential,
    query: &CustomBalanceQuery,
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
    label: &str,
) -> Result<Value, GatewayError> {
    let scheme = Scheme::Sensenova;
    let mut jwt = query.sensenova_jwt.trim().to_string();
    if jwt.is_empty() || !sensenova_auth::jwt_reusable(&jwt) {
        let username = query.username.trim();
        if username.is_empty() || query.password.is_empty() {
            return Err(usage_not_configured(label, scheme.credential_hint()));
        }
        let result = sensenova_auth::login(username, &query.password, proxy, system_proxy)
            .await
            .map_err(|message| GatewayError::with_status(502, message))?;
        // 回写缓存：写失败只影响下一次查询（那次会再登一次），不能让它把
        // 一次成功的余额读取变成失败
        if let Err(error) = store.store_custom_balance_jwt(
            &credential.account_id,
            &result.access_token,
            result.expires_at_ms,
        ) {
            logging::verbose(
                "[Usage]",
                &format!(
                    "商汤登录票缓存写入失败（账号 {}）：{}",
                    credential.account_name, error.message
                ),
            );
        }
        jwt = result.access_token;
    }
    let tenant = sensenova_auth::jwt_tenant_id(&jwt).ok_or_else(|| {
        GatewayError::with_status(502, format!("{label} 的登录票里没有 tenant_id，无法定位账户"))
    })?;
    let account_id_param: String =
        url::form_urlencoded::byte_serialize(tenant.as_bytes()).collect();
    let url = format!(
        "{}/console/v1/tokenplan/pool-usage?account_id={account_id_param}",
        sensenova_auth::PLATFORM_LITE_BASE
    );
    let headers = vec![
        ("Authorization".to_string(), format!("Bearer {jwt}")),
        (
            "Referer".to_string(),
            format!("{}/console", sensenova_auth::PLATFORM_BASE),
        ),
    ];
    let payload = get_json(&url, &headers, proxy, system_proxy, &format!("{label} 用量")).await?;
    parse::parse_sensenova(&payload).ok_or_else(|| invalid_response(label))
}

/// OpenRouter：账户余额（`{base}/credits`）+ 可选单密钥限额（`{base}/key`）。
///
/// 个人账号或管理员 Key 可直接读 `/credits`；组织普通成员或受限工作区 Key 访问
/// `/credits` 可能返回 HTTP 403，此时自动回退展示 `/key` 返回的单密钥限额与用量。
async fn query_openrouter(
    credential: &CustomCredential,
    base_url: &str,
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
    label: &str,
) -> Result<Value, GatewayError> {
    let key = require_api_key(credential, Scheme::Openrouter, label)?;
    let headers = bearer(&key);
    let credits_url = build_url(base_url, Api::OpenRouterCredits)?;
    let key_url = build_url(base_url, Api::OpenRouterKey)?;
    let credits_what = format!("{label} 余额");
    let key_what = format!("{label} 密钥额度");
    let (credits_res, key_res) = tokio::join!(
        get_json(&credits_url, &headers, proxy, system_proxy, &credits_what),
        get_json(&key_url, &headers, proxy, system_proxy, &key_what),
    );
    match credits_res {
        Ok(credits_payload) => {
            let key_payload = key_res.ok();
            openrouter::parse_openrouter(Some(&credits_payload), key_payload.as_ref())
                .ok_or_else(|| invalid_response(label))
        }
        Err(credits_err) if credits_err.status_code == 403 => {
            if let Ok(key_payload) = key_res {
                if let Some(report) = openrouter::parse_openrouter(None, Some(&key_payload)) {
                    return Ok(report);
                }
            }
            Err(credits_err)
        }
        Err(credits_err) => Err(credits_err),
    }
}

/// 这一家的余额接口在 base 上追加哪段路径（源实现 `buildQueryUri` /
/// `buildNewApiUri` 的同一套判定）。
///
/// 为什么要「判定而不是直接拼」：用户填 base 的习惯不统一 —— 有的填到
/// `https://host`、有的填到 `https://host/v1`、还有的把接口整条路径都填上。
/// 三种都要能用，所以先看末尾是不是已经是目标路径，是就不动。
#[derive(Clone, Copy)]
enum Api {
    /// `{base}/v1/usage`（sub2api 与 OpenCode Go 共用）
    Usage,
    /// `{base}/user/balance`（DeepSeek；推理前缀 `/v1` 要去掉）
    DeepSeekBalance,
    /// `{base}/api/user/self`（NewAPI 账户余额）
    NewApiSelf,
    /// `{base}/api/status`（NewAPI 站点状态，公开接口）
    NewApiStatus,
    /// `{base}/api/subscription/self`（NewAPI 订阅额度）
    NewApiSubscription,
    /// `{base}/credits`（OpenRouter 账户余额）
    OpenRouterCredits,
    /// `{base}/key`（OpenRouter 单密钥限额与用量）
    OpenRouterKey,
}

/// base + 目标接口 → 完整地址（base 非法时报 400，文案指向「提供商设置」）。
fn build_url(base_url: &str, api: Api) -> Result<String, GatewayError> {
    let trimmed = base_url.trim();
    let invalid = || {
        GatewayError::with_status(
            400,
            "该提供商的 Base URL 不可用（余额查询需要它）：请在「提供商」设置里检查地址",
        )
    };
    if trimmed.is_empty() {
        return Err(invalid());
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let mut url = Url::parse(&candidate).map_err(|_| invalid())?;
    if url.host_str().unwrap_or("").is_empty() {
        return Err(invalid());
    }
    let mut parts: Vec<String> = url
        .path()
        .split('/')
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect();
    match api {
        Api::Usage => {
            if !ends_with(&parts, &["v1", "usage"]) {
                if last_eq_ci(&parts, "v1") {
                    parts.push("usage".to_string());
                } else {
                    parts.push("v1".to_string());
                    parts.push("usage".to_string());
                }
            }
        }
        Api::DeepSeekBalance => {
            if !ends_with(&parts, &["user", "balance"]) {
                if last_eq_ci(&parts, "v1") {
                    parts.pop();
                }
                parts.push("user".to_string());
                parts.push("balance".to_string());
            }
        }
        Api::NewApiSelf => append_api_path(&mut parts, &["api", "user", "self"]),
        Api::NewApiStatus => append_api_path(&mut parts, &["api", "status"]),
        Api::NewApiSubscription => append_api_path(&mut parts, &["api", "subscription", "self"]),
        Api::OpenRouterCredits => append_openrouter_path(&mut parts, "credits"),
        Api::OpenRouterKey => append_openrouter_path(&mut parts, "key"),
    }
    url.set_path(&format!("/{}", parts.join("/")));
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.to_string())
}

/// NewAPI 的 `/api/...` 路径追加：
/// - 末尾是 `/v1`（不区分大小写）时先剥掉，兼容 OpenAI 转发填到 `/v1` 的常见写法；
/// - 末尾已经贴了另一条同族接口路径（如 `/api/user/self`）时先回退到站点根再追加；
/// - 末尾已是 `api` 时不重复拼 `api`。
fn append_api_path(parts: &mut Vec<String>, suffix: &[&str]) {
    if ends_with(parts, suffix) {
        return;
    }
    for sibling in [
        &["api", "user", "self"][..],
        &["api", "subscription", "self"][..],
        &["api", "status"][..],
    ] {
        if ends_with(parts, sibling) {
            let keep = parts.len().saturating_sub(sibling.len());
            parts.truncate(keep);
            break;
        }
    }
    if last_eq_ci(parts, "v1") {
        parts.pop();
    }
    if last_eq_ci(parts, "api") && suffix.first() == Some(&"api") {
        parts.extend(suffix.iter().skip(1).map(|part| (*part).to_string()));
    } else {
        parts.extend(suffix.iter().map(|part| (*part).to_string()));
    }
}

fn append_openrouter_path(parts: &mut Vec<String>, leaf: &str) {
    if last_eq_ci(parts, leaf) {
        return;
    }
    if last_eq_ci(parts, "credits") || last_eq_ci(parts, "key") {
        parts.pop();
    }
    if parts.is_empty() {
        parts.push("api".to_string());
        parts.push("v1".to_string());
    } else if last_eq_ci(parts, "api") {
        parts.push("v1".to_string());
    }
    parts.push(leaf.to_string());
}

fn last_eq_ci(parts: &[String], expected: &str) -> bool {
    parts
        .last()
        .is_some_and(|part| part.eq_ignore_ascii_case(expected))
}

/// 路径段是否以 `suffix` 结尾（ASCII 不区分大小写）
fn ends_with(parts: &[String], suffix: &[&str]) -> bool {
    if parts.len() < suffix.len() {
        return false;
    }
    parts[parts.len() - suffix.len()..]
        .iter()
        .zip(suffix)
        .all(|(part, expected)| part.eq_ignore_ascii_case(expected))
}

/// 脱敏展示请求 URL（去掉 query 与 fragment，避免把参数里的标识带进提示）
fn display_url(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut parsed) => {
            parsed.set_query(None);
            parsed.set_fragment(None);
            parsed.to_string()
        }
        Err(_) => url.split(['?', '#']).next().unwrap_or(url).to_string(),
    }
}

/// 发一次 GET 并读出 JSON（超时、错误文案、错误码分流都在这里收口）。
async fn get_json(
    url: &str,
    headers: &[(String, String)],
    proxy: Option<&ResolvedProxy>,
    system_proxy: bool,
    what: &str,
) -> Result<Value, GatewayError> {
    let safe_url = display_url(url);
    let response = send_raw_with_policy("GET", url, None, headers, proxy, system_proxy, Some(REQUEST_TIMEOUT_MS))
        .await
        .map_err(|error| {
            GatewayError::with_status(
                502,
                format!(
                    "{what}请求失败（请求地址：{safe_url}）：{}",
                    egress::describe_error_detail(&error)
                ),
            )
        })?;
    decode_json_response(&safe_url, what, response)
}

fn decode_json_response(
    safe_url: &str,
    what: &str,
    response: ApiResponse,
) -> Result<Value, GatewayError> {
    let is_html = looks_like_html(&response.content_type, &response.raw_preview);
    if !response.ok {
        let status = if (400..500).contains(&response.status) {
            response.status as i32
        } else {
            502
        };
        let detail = describe_response_error(&response, is_html);
        let message = match response.status {
            404 => format!(
                "{what}接口不存在（HTTP 404，请求地址：{safe_url}）：请检查 Base URL 是否多了或少了 /v1 或路径前缀{detail}"
            ),
            401 | 403 => format!(
                "{what}认证失败（HTTP {}，请求地址：{safe_url}）：请检查访问令牌、API Key 或用户 ID 是否有效{detail}",
                response.status
            ),
            _ if is_html => format!(
                "{what}被上游拒绝（HTTP {}，返回了 HTML 页面，请求地址：{safe_url}）：请检查站点地址、代理或上游防护拦截",
                response.status
            ),
            _ => format!(
                "{what}被上游拒绝（HTTP {}，请求地址：{safe_url}）{detail}",
                response.status
            ),
        };
        return Err(GatewayError::with_status(status, message));
    }
    response.payload.ok_or_else(|| {
        let message = if is_html {
            format!(
                "{what}返回了 HTML 网页而非接口数据（请求地址：{safe_url}）：通常是 Base URL 路径不对（多了或少了 /v1）或命中了前端页面 / 防护拦截"
            )
        } else if response.raw_preview.trim().is_empty() {
            format!("{what}返回空响应（请求地址：{safe_url}）")
        } else {
            format!(
                "{what}响应不是有效 JSON（请求地址：{safe_url}）：{}",
                parse::shorten(&response.raw_preview, 120)
            )
        };
        GatewayError::with_status(502, message)
    })
}

fn describe_response_error(response: &ApiResponse, is_html: bool) -> String {
    let from_json = describe_payload_error(&response.payload);
    if !from_json.is_empty() {
        return from_json;
    }
    if !is_html && !response.raw_preview.trim().is_empty() {
        return format!("：{}", parse::shorten(&response.raw_preview, 120));
    }
    String::new()
}

/// 上游错误响应里的一句话（`error.message` / `message` / `msg` / `error` / `code`）
fn describe_payload_error(payload: &Option<Value>) -> String {
    let Some(payload) = payload else { return String::new() };
    let message = payload
        .get("error")
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .or_else(|| payload.get("message").and_then(Value::as_str))
        .or_else(|| payload.get("msg").and_then(Value::as_str))
        .or_else(|| payload.get("code").and_then(Value::as_str))
        .map(str::trim)
        .filter(|text| !text.is_empty());
    match message {
        Some(text) => format!("：{}", parse::shorten(text, 160)),
        None => String::new(),
    }
}

/// 账号 API Key（sub2api / deepseek / opencode 三家用它查余额）
fn require_api_key(
    credential: &CustomCredential,
    scheme: Scheme,
    label: &str,
) -> Result<String, GatewayError> {
    let key = credential.api_key.trim();
    if key.is_empty() {
        return Err(usage_not_configured(label, scheme.credential_hint()));
    }
    Ok(key.to_string())
}

/// Bearer 头
fn bearer(token: &str) -> Vec<(String, String)> {
    vec![("Authorization".to_string(), format!("Bearer {token}"))]
}

/// 「上游响应读不出余额」的统一报错（502：是上游那边的问题，不是配置缺失）
fn invalid_response(label: &str) -> GatewayError {
    GatewayError::with_status(
        502,
        format!("{label} 的余额响应结构异常（读不出余额字段）"),
    )
}

/// 空查询配置（记录里没有 `balanceQuery` 键时的读数口径）
fn empty_query() -> CustomBalanceQuery {
    CustomBalanceQuery {
        user_id: String::new(),
        access_token: String::new(),
        username: String::new(),
        password: String::new(),
        token: String::new(),
        sensenova_jwt: String::new(),
        sensenova_jwt_expires_at: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn build_url_strips_v1_case_insensitively_for_new_api_endpoints() {
        assert_eq!(
            build_url("https://freesharenow.com/v1", Api::NewApiSelf).unwrap(),
            "https://freesharenow.com/api/user/self"
        );
        assert_eq!(
            build_url("https://freesharenow.com/V1/", Api::NewApiSubscription).unwrap(),
            "https://freesharenow.com/api/subscription/self"
        );
        assert_eq!(
            build_url("https://freesharenow.com/api/v1", Api::NewApiStatus).unwrap(),
            "https://freesharenow.com/api/status"
        );
        assert_eq!(
            build_url("https://freesharenow.com/proxy/v1", Api::NewApiSubscription).unwrap(),
            "https://freesharenow.com/proxy/api/subscription/self"
        );
        assert_eq!(
            build_url("https://freesharenow.com/api/user/self", Api::NewApiSubscription).unwrap(),
            "https://freesharenow.com/api/subscription/self"
        );
    }

    #[test]
    fn build_url_resolves_openrouter_credits_and_key_paths() {
        assert_eq!(
            build_url("https://openrouter.ai/api/v1", Api::OpenRouterCredits).unwrap(),
            "https://openrouter.ai/api/v1/credits"
        );
        assert_eq!(
            build_url("https://openrouter.ai/api/v1/", Api::OpenRouterKey).unwrap(),
            "https://openrouter.ai/api/v1/key"
        );
        assert_eq!(
            build_url("https://openrouter.ai", Api::OpenRouterCredits).unwrap(),
            "https://openrouter.ai/api/v1/credits"
        );
        assert_eq!(
            build_url("https://openrouter.ai/api", Api::OpenRouterCredits).unwrap(),
            "https://openrouter.ai/api/v1/credits"
        );
        assert_eq!(
            build_url("https://openrouter.ai/api/v1/credits", Api::OpenRouterKey).unwrap(),
            "https://openrouter.ai/api/v1/key"
        );
        assert_eq!(
            build_url("https://proxy.example.com/v1", Api::OpenRouterCredits).unwrap(),
            "https://proxy.example.com/v1/credits"
        );
    }

    #[test]
    fn decode_json_response_distinguishes_404_401_and_html() {
        let err_404 = decode_json_response(
            "https://example.com/api/user/self",
            "NewAPI 账户余额",
            ApiResponse {
                status: 404,
                ok: false,
                payload: Some(json!({"error": {"message": "Invalid URL"}})),
                content_type: "application/json".to_string(),
                raw_preview: String::new(),
            },
        )
        .unwrap_err();
        assert_eq!(err_404.status_code, 404);
        assert!(err_404.message.contains("https://example.com/api/user/self"));
        assert!(err_404.message.contains("/v1"));

        let err_401 = decode_json_response(
            "https://example.com/api/user/self",
            "NewAPI 账户余额",
            ApiResponse {
                status: 401,
                ok: false,
                payload: Some(json!({"code": "AUTH_UNAUTHORIZED"})),
                content_type: "application/json".to_string(),
                raw_preview: String::new(),
            },
        )
        .unwrap_err();
        assert_eq!(err_401.status_code, 401);
        assert!(err_401.message.contains("认证失败"));
        assert!(err_401.message.contains("AUTH_UNAUTHORIZED"));

        let err_html = decode_json_response(
            "https://example.com/api/user/self",
            "NewAPI 账户余额",
            ApiResponse {
                status: 200,
                ok: true,
                payload: None,
                content_type: "text/html; charset=utf-8".to_string(),
                raw_preview: "<!doctype html><html><body>SPA</body></html>".to_string(),
            },
        )
        .unwrap_err();
        assert_eq!(err_html.status_code, 502);
        assert!(err_html.message.contains("HTML"));
        assert!(err_html.message.contains("https://example.com/api/user/self"));
    }
}
