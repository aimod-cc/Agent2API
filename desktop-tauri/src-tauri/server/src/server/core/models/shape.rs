//! 模型清单的「来源无关」形态工具（Agent2API 改造 W2a-T2 从 `models/mod.rs` 拆出）。
//!
//! ── 为什么单独一个文件 ──────────────────────────────────────
//! 这些函数服务的是「一条模型记录 → /v1/models 的条目」「一批模型 id → 相近提示」
//! 这类**与哪一家 provider 无关**的转换。多提供商之后有两处要它们：
//!
//!   - `models/mod.rs`：workbuddy 单家清单（`ModelCatalog::list_response`）；
//!   - `providers/catalog.rs`：聚合清单（把多家的 data 合并成一个响应）。
//!
//! 放在一处（而不是在聚合层抄一份）是硬要求：字段映射或提示规则只要出现两份
//! 实现，两边迟早会分叉，而分叉在「字段少一个 / 提示多一条」这种量级上
//! 不会报错，只会让用户觉得「同一个网关的模型列表前后不一致」。
//!
//! 拆成独立文件的直接原因：`models/mod.rs` 逼近单文件 800 行的项目约定
//! （这些纯函数与「目录句柄 / 远程刷新」是两件事，天然该分开）。

use serde_json::{json, Map, Value};

/// 模型 id 的文本形态（JS `String(m.id)`；缺失给空串）
pub fn model_id(model: &Value) -> String {
    model.get("id").map(value_text).unwrap_or_default()
}

/// JS `String(x)`（id/name/credits 这类字段的文本形态）：
/// 字符串原样、数字按字面量、null/缺失给空串、其余用 JSON 文本近似。
pub fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        other => other.to_string(),
    }
}

/// JS 真值判定（`Boolean(x)`）：null/false/0/"" 为假，其余为真
pub fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map(|item| item != 0.0).unwrap_or(false),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// 校验并归一化自定义的 `owned_by` 字段（去首尾空白，非空且 <= 64 字符、不含控制字符）。
pub fn normalize_owned_by(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > 64
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// 按模型 ID 自动识别常见厂商名（用于 `/v1/models` 的 `owned_by`）。
///
/// 识别顺序：
/// 1. 若带 `vendor/model` 前缀且前缀是已知厂商，归一为标准厂商名；
/// 2. 否则对模型名主体（去掉可能的前缀后）按常见模型家族前缀匹配；
/// 3. 识别不出返回 `None`，由调用方回退到默认 `provider_id` 或 `"routing-group"`。
pub fn infer_owned_by(model_id: &str) -> Option<&'static str> {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some((prefix, _)) = lower.split_once('/') {
        let vendor = match prefix {
            "openai" | "oai" => Some("openai"),
            "anthropic" | "claude" => Some("anthropic"),
            "google" | "gemini" => Some("google"),
            "deepseek" => Some("deepseek"),
            "qwen" | "alibaba" | "aliyun" | "dashscope" => Some("qwen"),
            "zhipu" | "zhipuai" | "z-ai" | "zai" | "bigmodel" => Some("zhipu"),
            "moonshot" | "moonshotai" | "kimi" => Some("moonshot"),
            "minimax" => Some("minimax"),
            "bytedance" | "doubao" | "volcengine" => Some("bytedance"),
            "xai" | "x-ai" => Some("xai"),
            "meta" | "meta-llama" => Some("meta"),
            "mistral" | "mistralai" => Some("mistral"),
            "tencent" | "hunyuan" => Some("tencent"),
            "baidu" | "ernie" => Some("baidu"),
            "stepfun" => Some("stepfun"),
            "01-ai" | "yi" => Some("01-ai"),
            "xiaomi" => Some("xiaomi"),
            "cohere" => Some("cohere"),
            "perplexity" => Some("perplexity"),
            "amazon" => Some("amazon"),
            "microsoft" => Some("microsoft"),
            "nvidia" => Some("nvidia"),
            _ => None,
        };
        if vendor.is_some() {
            return vendor;
        }
    }
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    if name.starts_with("claude") {
        Some("anthropic")
    } else if name.starts_with("gpt-")
        || name.starts_with("gpt4")
        || name.starts_with("gpt5")
        || name.starts_with("chatgpt")
        || name.starts_with("codex")
        || name.starts_with("dall-e")
        || name.starts_with("whisper")
        || name.starts_with("tts-")
        || name.starts_with("text-embedding")
        || name.starts_with("omni-moderation")
        || name == "o1"
        || name.starts_with("o1-")
        || name == "o3"
        || name.starts_with("o3-")
        || name == "o4"
        || name.starts_with("o4-")
    {
        Some("openai")
    } else if name.starts_with("gemini")
        || name.starts_with("gemma")
        || name.starts_with("imagen")
        || name.starts_with("veo")
    {
        Some("google")
    } else if name.starts_with("deepseek") {
        Some("deepseek")
    } else if name.starts_with("qwen")
        || name.starts_with("qwq")
        || name.starts_with("qvq")
        || name.starts_with("wanx")
    {
        Some("qwen")
    } else if name.starts_with("glm")
        || name.starts_with("chatglm")
        || name.starts_with("cogview")
        || name.starts_with("cogvideo")
    {
        Some("zhipu")
    } else if name.starts_with("kimi") || name.starts_with("moonshot") {
        Some("moonshot")
    } else if name.starts_with("minimax") || name.starts_with("abab") {
        Some("minimax")
    } else if name.starts_with("doubao") || name.starts_with("seed-") {
        Some("bytedance")
    } else if name.starts_with("grok") {
        Some("xai")
    } else if name.starts_with("llama") {
        Some("meta")
    } else if name.starts_with("mistral")
        || name.starts_with("mixtral")
        || name.starts_with("codestral")
        || name.starts_with("pixtral")
        || name.starts_with("ministral")
    {
        Some("mistral")
    } else if name.starts_with("hunyuan") {
        Some("tencent")
    } else if name.starts_with("ernie") {
        Some("baidu")
    } else if name.starts_with("step-") {
        Some("stepfun")
    } else if name.starts_with("yi-") {
        Some("01-ai")
    } else if name.starts_with("mimo") {
        Some("xiaomi")
    } else {
        None
    }
}

/// 解析对外 `/v1/models` 的 `owned_by`：
/// 1. 用户显式配置优先；
/// 2. 否则按模型 ID 自动识别常见厂商；
/// 3. 识别不出回退到 `fallback`（默认提供商 ID 或 `"routing-group"`）。
pub fn resolve_owned_by(model_id: &str, custom_owned_by: Option<&str>, fallback: &str) -> String {
    if let Some(custom) = custom_owned_by.and_then(normalize_owned_by) {
        return custom;
    }
    if let Some(inferred) = infer_owned_by(model_id) {
        return inferred.to_string();
    }
    fallback.to_string()
}

/// 单条模型 → /v1/models 的条目（字段名与顺序照抄 Node 的 listResponse）。
///
/// `provider_id` 作为 `owned_by` 识别不出时的兜底值（优先按模型名自动识别厂商）。
pub fn list_item(model: &Value, provider_id: &str) -> Value {
    let owned_by = resolve_owned_by(&model_id(model), None, provider_id);
    list_item_with_owner(model, provider_id, &owned_by)
}

/// 单条模型 → /v1/models 的条目，使用调用方指定的 `owned_by`。
pub fn list_item_with_owner(model: &Value, provider_id: &str, owned_by: &str) -> Value {
    // 逐个字段复刻 Node 的对象字面量：值为 undefined（键缺失）时
    // JSON 化会**丢掉这个键**，所以这里也只在存在时插入 ——
    // 例如图像模型的 maxOutputTokens 缺失，Node 的输出里就没有
    // `max_output_tokens`，而不是 `null`
    let mut item = Map::new();
    if let Some(id) = model.get("id").filter(|value| !value.is_null()) {
        item.insert("id".to_string(), id.clone());
    }
    item.insert("object".to_string(), Value::String("model".to_string()));
    item.insert("created".to_string(), Value::from(0));
    item.insert(
        "owned_by".to_string(),
        Value::String(owned_by.to_string()),
    );
    if let Some(name) = model.get("name").filter(|value| !value.is_null()) {
        item.insert("name".to_string(), name.clone());
    }
    // `credits: m.credits || ''`：假值（含 null/空串/0）一律给空串，
    // 真值原样透出（数字等非字符串值也照透，与 Node 一致）
    item.insert(
        "credits".to_string(),
        match model.get("credits") {
            Some(value) if js_truthy(value) => value.clone(),
            _ => Value::String(String::new()),
        },
    );
    if let Some(value) = model
        .get("maxOutputTokens")
        .and_then(|value| crate::server::core::capability::normalize_value("maxOutputTokens", value))
    {
        item.insert("max_output_tokens".to_string(), value);
    }
    if let Some(value) = model
        .get("maxInputTokens")
        .and_then(|value| crate::server::core::capability::normalize_value("maxInputTokens", value))
    {
        item.insert("max_input_tokens".to_string(), value);
    }
    // 两个模态位先取成局部量：下面的 `input_modalities` 必须与它们**同源**
    // —— 同一批生效值（含用户覆盖）、同一套真值判定，两处声明才不会漂移
    let images = model.get("supportsImages").map(js_truthy).unwrap_or(false)
        || crate::server::core::providers::images::provider_model_supports_editing(provider_id, model);
    let video = model.get("supportsVideo").map(js_truthy).unwrap_or(false);
    item.insert(
        "supports_tool_call".to_string(),
        Value::Bool(model.get("supportsToolCall").map(js_truthy).unwrap_or(false)),
    );
    if let Some(mode) = model.get("toolCallingMode").filter(|mode| mode.is_string()) {
        item.insert("tool_calling_mode".to_string(), mode.clone());
    }
    item.insert("supports_images".to_string(), Value::Bool(images));
    item.insert("supports_video".to_string(), Value::Bool(video));
    item.insert(
        "supports_reasoning".to_string(),
        Value::Bool(model.get("supportsReasoning").map(js_truthy).unwrap_or(false)),
    );
    // `input_modalities`：OpenAI 兼容生态里模型条目上的**通用**输入模态声明
    // （ZenMux / OpenRouter / AIHubMix 这类网关都在 `/v1/models` 的条目里给
    // 它；CLIProxyAPI 为 Codex 客户端单独补同一个键）。它和上面的
    // `supports_images` / `supports_video` 是**同一件事的两套说法** —— 一批
    // 客户端只认前者，另一批只认后者，所以两套都得给，且必须同源。
    //
    // `text` 恒在；图片输入与图片输出分别由模态位和 kind 表达。
    // 模态位为真时
    // 追加对应的那一项。取值用生态通用的小写字符串，不是自有键名的复刻：
    // 上游清单里没有的模态（audio / file）不猜，宁可不说。
    let mut modalities = vec![Value::String("text".to_string())];
    if images {
        modalities.push(Value::String("image".to_string()));
    }
    if video {
        modalities.push(Value::String("video".to_string()));
    }
    item.insert("input_modalities".to_string(), Value::Array(modalities));
    let image_generation = crate::server::core::providers::images::model_is_image(model);
    let embedding = crate::server::core::providers::embeddings::model_is_embedding(model);
    let rerank = crate::server::core::providers::rerank::model_is_rerank(model);
    let decision = crate::server::core::providers::decisions::model_is_decision(model);
    item.insert("supports_image_generation".to_string(), Value::Bool(
        crate::server::core::providers::images::provider_model_supports_generation(provider_id, model),
    ));
    item.insert("supports_image_editing".to_string(), Value::Bool(
        crate::server::core::providers::images::provider_model_supports_editing(provider_id, model),
    ));
    item.insert("supports_embeddings".to_string(), Value::Bool(embedding));
    item.insert("supports_rerank".to_string(), Value::Bool(rerank));
    item.insert("supports_decisions".to_string(), Value::Bool(decision));
    if let Some(output) = model.get("output_modalities").filter(|value| value.is_array()) {
        item.insert("output_modalities".to_string(), output.clone());
    } else if image_generation {
        item.insert("output_modalities".to_string(), serde_json::json!(["image"]));
    }
    item.insert(
        "is_default".to_string(),
        Value::Bool(!image_generation && !embedding && !rerank && !decision && model.get("isDefault").map(js_truthy).unwrap_or(false)),
    );
    item.insert(
        "kind".to_string(),
        match model.get("kind") {
            _ if image_generation => Value::String("image".to_string()),
            _ if embedding => Value::String("embedding".to_string()),
            _ if rerank => Value::String("rerank".to_string()),
            _ if decision => Value::String("decision".to_string()),
            Some(value) if js_truthy(value) => value.clone(),
            _ => Value::String("chat".to_string()),
        },
    );
    for (source, target) in [
        ("reasoningLevels", "reasoning_efforts"),
        ("reasoningDefaultLevel", "reasoning_default_effort"),
        ("reasoningFixedLevel", "reasoning_fixed_effort"),
        ("reasoningBindingSupported", "reasoning_binding_supported"),
        ("reasoningSource", "reasoning_source"),
        ("modelsDevCanonical", "models_dev_canonical"),
        ("modelsDevLevelsProvider", "reasoning_levels_provider"),
    ] {
        if let Some(value) = model.get(source).filter(|value| !value.is_null()) {
            item.insert(target.to_string(), value.clone());
        }
    }
    if let Some(reasoning) = build_reasoning_metadata(model) {
        item.insert("reasoning".to_string(), reasoning);
    }
    if let Some(status) = model.get("upstreamStatus").filter(|value| value.is_string()) {
        item.insert("upstream_status".to_string(), status.clone());
    }
    let resolved_id = model_id(model);
    if !resolved_id.is_empty() {
        let pricing_settings = crate::server::core::model_pricing::settings();
        let now_ms = crate::server::logging::now_ms();
        let cny_per_usd = crate::server::core::model_pricing::fx::current_rate_soon().rate;
        if let Some(pricing) = crate::server::core::model_pricing::public_model_pricing_json(
            &pricing_settings,
            provider_id,
            &resolved_id,
            now_ms,
            cny_per_usd,
        ) {
            item.insert("pricing".to_string(), pricing);
        }
    }
    Value::Object(item)
}

/// OpenAI 清单响应的信封：`{object:"list", data, meta:{source,lastRefreshedAt,count}}`。
///
/// `count` 就是 data 的长度（单家路径 = 目录条数，聚合路径 = 合并去重后的条数）。
/// 先取长度再移动 data：`json!` 会把 Vec 移进值里，之后再 borrow 是编译错误。
pub fn list_response_from(data: Vec<Value>, source: &str, last_refreshed_at: i64) -> Value {
    let count = data.len();
    json!({
        "object": "list",
        "data": data,
        "meta": {
            "source": source,
            "lastRefreshedAt": last_refreshed_at,
            "count": count,
        },
    })
}

/// 模型 id 归一化：小写 + 去掉非 ASCII 字母数字，`deepseek-v4.1-flash` → `deepseekv41flash`
fn normalize_model_id(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect()
}

/// 经典 Levenshtein 距离（模型 id 都很短，O(nm) 足够）
fn edit_distance(a: &str, b: &str) -> usize {
    if a == b {
        return 0;
    }
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur: Vec<usize> = vec![i];
        for j in 1..=b.len() {
            let substitution = prev[j - 1] + if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur.push((prev[j] + 1).min(cur[j - 1] + 1).min(substitution));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// 公共前缀长度（大小写已归一，直接按字符比较）
fn common_prefix_length(a: &str, b: &str) -> usize {
    a.chars()
        .zip(b.chars())
        .take_while(|(left, right)| left == right)
        .count()
}

/// 「你是不是想要」提示的纯函数形态：从一批模型 id 里挑出与 `id` 最相近的。
///
/// 过滤与排序规则逐字照抄 Node 版 suggest：
///   ① 归一化后公共前缀 ≥ 4；
///   ② 且（互为前缀 或 编辑距离 ≤ max(3, floor(目标长度 × 0.4))）；
///   ③ 按编辑距离升序、公共前缀降序，取前 limit 个。
///
/// 抽成独立函数（而不是只留 `ModelCatalog::suggest` 的方法体）是给聚合目录用的：
/// Agent2API 之后 400 报错的提示要覆盖**所有 provider** 的模型名，而聚合层手里
/// 是若干家的清单数组，不该为了复用这段排序逻辑去拼一个临时 ModelCatalog。
/// `ModelCatalog::suggest` 与聚合层都调这里，两处的判定口径永远一致。
pub fn suggest_from(
    candidates: impl IntoIterator<Item = String>,
    id: &str,
    limit: usize,
) -> Vec<String> {
    let target = normalize_model_id(id);
    if target.is_empty() {
        return Vec::new();
    }
    let threshold = 3usize.max((target.chars().count() as f64 * 0.4).floor() as usize);
    let mut scored: Vec<(String, usize, usize)> = candidates
        .into_iter()
        .filter_map(|model_id| {
            let candidate = normalize_model_id(&model_id);
            let dist = edit_distance(&target, &candidate);
            let prefix = common_prefix_length(&target, &candidate);
            let starts_with = candidate.starts_with(&target) || target.starts_with(&candidate);
            if prefix < 4 || !(starts_with || dist <= threshold) {
                return None;
            }
            Some((model_id, dist, prefix))
        })
        .collect();
    // 稳定排序：同距离同前缀时保持候选的原始顺序（传递依赖，与聚合层给定的
    // provider 顺序一致 —— 于是「同一批候选」两处调用的结果必然相同）
    scored.sort_by(|a, b| a.1.cmp(&b.1).then(b.2.cmp(&a.2)));
    scored.truncate(limit);
    scored.into_iter().map(|(id, _, _)| id).collect()
}

/// 将单个思考强度档位格式化为客户端展示名。
fn reasoning_effort_display_name(level: &str) -> String {
    match level.to_ascii_lowercase().as_str() {
        "off" => "Off".to_string(),
        "none" => "None".to_string(),
        "minimal" => "Minimal".to_string(),
        "low" => "Low".to_string(),
        "medium" => "Medium".to_string(),
        "high" => "High".to_string(),
        "xhigh" => "Extra High".to_string(),
        "max" => "Max".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        }
    }
}

/// 构造 `/v1/models` 条目上的结构化 `reasoning` 对象（与平铺的 `reasoning_efforts`
/// 同源，供 DeepSeek Harness 等读取嵌套结构的客户端直接识别思考强度档位）。
///
/// 仅在 `reasoningLevels` 存在且至少有一个非空档位时输出；否则返回 `None`（整键省略）。
fn build_reasoning_metadata(model: &Value) -> Option<Value> {
    let raw_levels = model.get("reasoningLevels")?.as_array()?;
    let mut efforts = Vec::new();
    let mut openai_efforts = Vec::new();
    let mut seen = Vec::new();

    for raw in raw_levels {
        let Some(text) = raw.as_str() else {
            continue;
        };
        let id = text.trim();
        if id.is_empty() {
            continue;
        }
        let canonical = id.to_ascii_lowercase();
        if seen.contains(&canonical) {
            continue;
        }
        seen.push(canonical.clone());
        efforts.push(json!({
            "id": id,
            "name": reasoning_effort_display_name(id),
            "canonical": canonical,
        }));
        openai_efforts.push(Value::String(canonical));
    }

    if efforts.is_empty() {
        return None;
    }

    let mut reasoning = Map::new();
    reasoning.insert("efforts".to_string(), Value::Array(efforts));
    if let Some(default_level) = model
        .get("reasoningDefaultLevel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        reasoning.insert(
            "default".to_string(),
            Value::String(default_level.to_string()),
        );
    }
    reasoning.insert("openai_efforts".to_string(), Value::Array(openai_efforts));
    Some(Value::Object(reasoning))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_item_emits_structured_reasoning_alongside_flat_fields() {
        let model = json!({
            "id": "deepseek-v4",
            "name": "DeepSeek V4",
            "supportsReasoning": true,
            "reasoningLevels": ["low", "high", "max"],
            "reasoningDefaultLevel": "high"
        });

        let item = list_item(&model, "demo");
        assert_eq!(item["reasoning_efforts"], json!(["low", "high", "max"]));
        assert_eq!(item["reasoning_default_effort"], json!("high"));
        assert_eq!(
            item["reasoning"],
            json!({
                "efforts": [
                    { "id": "low", "name": "Low", "canonical": "low" },
                    { "id": "high", "name": "High", "canonical": "high" },
                    { "id": "max", "name": "Max", "canonical": "max" }
                ],
                "default": "high",
                "openai_efforts": ["low", "high", "max"]
            })
        );
    }

    #[test]
    fn list_item_omits_reasoning_when_levels_empty_or_missing() {
        let empty_levels = json!({
            "id": "plain-chat",
            "reasoningLevels": []
        });
        assert!(list_item(&empty_levels, "demo").get("reasoning").is_none());

        let missing_levels = json!({
            "id": "plain-chat-2"
        });
        assert!(list_item(&missing_levels, "demo").get("reasoning").is_none());
    }

    #[test]
    fn list_item_omits_reasoning_default_when_not_declared() {
        let model = json!({
            "id": "gpt-5",
            "reasoningLevels": ["minimal", "low", "medium", "high", "xhigh"]
        });
        let item = list_item(&model, "openai");
        assert!(item["reasoning"].get("default").is_none());
        assert_eq!(item["reasoning"]["efforts"][4]["name"], json!("Extra High"));
        assert_eq!(
            item["reasoning"]["openai_efforts"],
            json!(["minimal", "low", "medium", "high", "xhigh"])
        );
    }
}
