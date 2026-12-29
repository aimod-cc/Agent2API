//! Google Gemini (`v1beta`) 原生协议 ↔ 内部 Chat 协议双向转换与公共原语。
//!
//! ── 文件分工 ────────────────────────────────────────────────
//!   mod.rs       共享原语（大小写/蛇形字段兼容、URL 归一、错误码映射、Schema 转换、thinkingConfig）
//!   inbound.rs   下游 Gemini 请求 → 内部 Chat 投影（供跨协议上游与路由使用）
//!   response.rs  Chat 响应/SSE → Gemini 响应/SSE/JSON 数组流、原生 Gemini SSE 聚合、token 估算
//!   outbound.rs  内部 Chat 请求 → 出站 Gemini 请求体（剥离顶层 model）+ 出站响应流翻译
//!
//! ── 硬约束 ──────────────────────────────────────────────────
//! release 是 `panic=abort`：本模块零 unwrap/expect/panic。

pub mod inbound;
pub mod outbound;
pub mod response;

#[cfg(test)]
mod tests;

use serde_json::{json, Map, Value};

pub use inbound::chat_from_gemini;
pub use outbound::{gemini_request_from_chat, session_key_from_chat, ChatFromGeminiStream};
pub use response::{
    count_tokens_estimate, finish_reason_from_chat, gemini_from_chat, json_array_stream,
    GeminiChatCollector, GeminiNativeCollector, GeminiStream,
};

/// 同时接受 camelCase 与 snake_case 两种 proto JSON 字段名（对象版）。
pub fn get_field<'a>(object: &'a Map<String, Value>, camel: &str, snake: &str) -> Option<&'a Value> {
    object.get(camel).or_else(|| object.get(snake))
}

/// 同时接受 camelCase 与 snake_case 两种 proto JSON 字段名（Value 版）。
pub fn get_val<'a>(value: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    value.get(camel).or_else(|| value.get(snake))
}

/// 读取 camelCase / snake_case 字符串字段（非空才返回）。
pub fn get_str<'a>(value: &'a Value, camel: &str, snake: &str) -> Option<&'a str> {
    get_val(value, camel, snake)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// 剥离模型名前缀中至多一个 `models/` 或 `publishers/<p>/models/`（兼容 Vertex AI 与 AI Studio）。
pub fn strip_models_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("models/") {
        return rest;
    }
    if let Some(rest) = trimmed.strip_prefix("publishers/") {
        if let Some((_, model)) = rest.split_once("/models/") {
            return model;
        }
    }
    trimmed
}

/// 提取 Gemini part 上携带的 `thoughtSignature` / `thought_signature`（去空白，空串按无处理）。
pub fn extract_thought_signature(part: &Value) -> Option<String> {
    get_val(part, "thoughtSignature", "thought_signature")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|sig| !sig.is_empty())
        .map(str::to_string)
}

/// 判断一个 Gemini part 是否属于思考内容或带有思考签名（隐私/脱敏/图片压缩必须原样跳过）。
pub fn part_is_thought_or_signed(part: &Value) -> bool {
    part.get("thought").and_then(Value::as_bool) == Some(true)
        || extract_thought_signature(part).is_some()
}

/// HTTP 状态码 → Google RPC 状态字符串。
pub fn error_status_for_http(status: u16) -> &'static str {
    match status {
        400 => "INVALID_ARGUMENT",
        401 => "UNAUTHENTICATED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        413 => "INVALID_ARGUMENT",
        429 => "RESOURCE_EXHAUSTED",
        500 => "INTERNAL",
        502 | 503 => "UNAVAILABLE",
        504 => "DEADLINE_EXCEEDED",
        400..=499 => "INVALID_ARGUMENT",
        _ => "INTERNAL",
    }
}

/// 构造 Gemini 标准错误体：`{ "error": { "code", "message", "status" } }`。
pub fn error_body(status: u16, message: &str) -> Value {
    json!({
        "error": {
            "code": status,
            "message": message,
            "status": error_status_for_http(status),
        }
    })
}

/// 判断路径是否已是 Vertex AI 带版本号的完整前缀（不再追加 `/v1beta`）。
fn has_vertex_versioned_path(lower: &str) -> bool {
    ["/v1/publishers/", "/v1beta1/publishers/", "/v1/projects/", "/v1beta1/projects/"]
        .iter()
        .any(|marker| lower.contains(marker))
}

/// 规范化 Gemini 上游的带版本基址：
///   1. 去掉末尾 `/` 与可选的尾部 `/models`；
///   2. 若末尾已是 `/v1beta` / `/v1` / `/v1alpha`（忽略大小写），或路径含 Vertex AI
///      带版本前缀（`/v1/publishers/`、`/v1beta1/publishers/`、`/v1/projects/`、`/v1beta1/projects/`），原样保留；
///   3. 否则追加 `/v1beta`。
pub fn versioned_base_url(base_url: &str) -> String {
    let mut base = base_url.trim().trim_end_matches('/');
    let lower = base.to_ascii_lowercase();
    if lower.ends_with("/models") {
        let keep = base.len().saturating_sub("/models".len());
        base = base[..keep].trim_end_matches('/');
    }
    let lower = base.to_ascii_lowercase();
    if lower.ends_with("/v1beta")
        || lower.ends_with("/v1")
        || lower.ends_with("/v1alpha")
        || has_vertex_versioned_path(&lower)
    {
        base.to_string()
    } else {
        format!("{base}/v1beta")
    }
}

/// 将提供商特判 `urlSuffix`（如 `?beta=true`）安全并入目标 URL（已有 `?` 时改用 `&`）。
pub fn merge_url_suffix(url: &str, suffix: &str) -> String {
    let trimmed = suffix.trim();
    if trimmed.is_empty() {
        return url.to_string();
    }
    let query_part = trimmed.trim_start_matches(['?', '&']);
    if query_part.is_empty() {
        return url.to_string();
    }
    if url.contains('?') {
        format!("{url}&{query_part}")
    } else {
        format!("{url}?{query_part}")
    }
}

/// 上游模型清单拉取 URL：`GET {versioned_base}/models?pageSize=1000`。
pub fn models_list_url(base_url: &str) -> String {
    format!("{}/models?pageSize=1000", versioned_base_url(base_url))
}

/// 出站生成接口 URL：
///   - 流式：`POST {versioned_base}/models/{wire_model}:streamGenerateContent?alt=sse`
///   - 非流式：`POST {versioned_base}/models/{wire_model}:generateContent`
pub fn endpoint_url(base_url: &str, wire_model: &str, stream: bool, url_suffix: &str) -> String {
    let versioned = versioned_base_url(base_url);
    let model = strip_models_prefix(wire_model);
    let raw = if stream {
        format!("{versioned}/models/{model}:streamGenerateContent?alt=sse")
    } else {
        format!("{versioned}/models/{model}:generateContent")
    };
    merge_url_suffix(&raw, url_suffix)
}

/// 解析上游模型列表响应：
/// 优先解析 Gemini `{ models: [{ name, supportedGenerationMethods }] }`（剥离 `models/` 前缀，
/// 存在 `supportedGenerationMethods` 时仅保留支持 `generateContent` 的模型）；
/// 若无 `models` 数组则兼容中转返回的 OpenAI `{ data: [{ id }] }`。
pub fn parse_upstream_models(payload: &Value) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    if let Some(models) = payload.get("models").and_then(Value::as_array) {
        for item in models {
            if let Some(methods) = get_val(
                item,
                "supportedGenerationMethods",
                "supported_generation_methods",
            )
            .and_then(Value::as_array)
            {
                let supports = methods.iter().any(|method| {
                    method
                        .as_str()
                        .is_some_and(|text| text.eq_ignore_ascii_case("generateContent"))
                });
                if !supports {
                    continue;
                }
            }
            let raw = item
                .get("name")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .map(strip_models_prefix)
                .map(str::trim)
                .unwrap_or("");
            if raw.is_empty() || ids.iter().any(|known| known.eq_ignore_ascii_case(raw)) {
                continue;
            }
            ids.push(raw.to_string());
        }
        return ids;
    }
    if let Some(items) = payload.get("data").and_then(Value::as_array) {
        for item in items {
            let raw = item
                .get("id")
                .and_then(Value::as_str)
                .map(strip_models_prefix)
                .map(str::trim)
                .unwrap_or("");
            if raw.is_empty() || ids.iter().any(|known| known.eq_ignore_ascii_case(raw)) {
                continue;
            }
            ids.push(raw.to_string());
        }
    }
    ids
}

/// 提取模型名中的 Gemini 主版本号（如 `gemini-3-pro` → 3、`models/gemini-4-neon` → 4）。
fn gemini_major_version(model: &str) -> Option<u32> {
    let lower = strip_models_prefix(model).to_ascii_lowercase();
    let bare = lower.rsplit('/').next().unwrap_or(&lower);
    let rest = bare.split("gemini-").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

/// 判断目标 Gemini 模型是否属于使用 `thinkingLevel` 的世代（Gemini 3+ 拒绝 `thinkingBudget`）。
pub fn uses_thinking_level(model: &str) -> bool {
    gemini_major_version(model).is_some_and(|major| major >= 3)
}

/// 判断目标 Gemini 模型是否支持 `thinkingLevel: "XHIGH"`。
/// 优先采信 models.dev 快照中该模型声明的档位列表（如 `gemini-4-neon` / `gemini-4-hydrogen` 支持，
/// `gemini-4-carbon` / `gemini-4-argon` 与 Gemini 3 仅支持到 `HIGH`）；未收录的新一代 Gemini 4+ 默认放开，
/// 显式包含 `argon` / `carbon` 的变体仍保守收敛到 `HIGH`，避免触发上游参数校验报错。
fn supports_xhigh_thinking_level(model: &str) -> bool {
    if let Some(record) = crate::server::core::model_meta::snapshot::lookup(model) {
        if !record.levels.is_empty() {
            return record
                .levels
                .iter()
                .any(|level| level.eq_ignore_ascii_case("xhigh"));
        }
    }
    let lower = strip_models_prefix(model).to_ascii_lowercase();
    let bare = lower.rsplit('/').next().unwrap_or(&lower);
    gemini_major_version(model).is_some_and(|major| major >= 4)
        && !bare.contains("argon")
        && !bare.contains("carbon")
}

/// 判断目标 Gemini 模型是否支持 `thinkingLevel: "MINIMAL"`（Gemini 4+ 拒绝 `MINIMAL`，最低下发 `LOW`）。
fn supports_minimal_thinking_level(model: &str) -> bool {
    if let Some(record) = crate::server::core::model_meta::snapshot::lookup(model) {
        if !record.levels.is_empty() {
            return record
                .levels
                .iter()
                .any(|level| level.eq_ignore_ascii_case("minimal"));
        }
    }
    gemini_major_version(model).is_some_and(|major| major < 4)
}

/// 从 Gemini 请求体读取思考档位（兼容 camelCase 与 snake_case）。
pub fn read_thinking_effort(body: &Value) -> Option<String> {
    let config = get_val(body, "generationConfig", "generation_config")?;
    let thinking = get_val(config, "thinkingConfig", "thinking_config")?;
    if let Some(level) = get_str(thinking, "thinkingLevel", "thinking_level") {
        let lower = level.trim().to_ascii_lowercase();
        if !lower.is_empty() {
            let normalized = match lower.replace('_', "-").as_str() {
                "xhigh" | "x-high" | "extra-high" => "xhigh".to_string(),
                _ => lower,
            };
            return Some(normalized);
        }
    }
    if let Some(budget) = get_val(thinking, "thinkingBudget", "thinking_budget")
        .and_then(Value::as_i64)
    {
        return Some(effort_from_budget(budget).to_string());
    }
    None
}

fn effort_from_budget(budget: i64) -> &'static str {
    if budget == 0 {
        "none"
    } else if budget < 0 {
        "medium"
    } else if budget <= 1024 {
        "low"
    } else if budget <= 4096 {
        "medium"
    } else if budget <= 16384 {
        "high"
    } else if budget <= 32768 {
        "xhigh"
    } else {
        "max"
    }
}

fn budget_from_effort(effort: &str) -> i64 {
    match effort.trim().to_ascii_lowercase().as_str() {
        "minimal" => 1024,
        "low" => 2048,
        "medium" => 8192,
        "high" => 16384,
        "xhigh" | "max" => 24576,
        _ => 8192,
    }
}

fn level_from_effort(model: &str, effort: &str) -> &'static str {
    match effort.trim().to_ascii_lowercase().replace('_', "-").as_str() {
        "minimal" | "min" | "extra-low" | "xlow" => {
            if supports_minimal_thinking_level(model) {
                "MINIMAL"
            } else {
                "LOW"
            }
        }
        "low" => "LOW",
        "medium" | "med" => "MEDIUM",
        "high" => "HIGH",
        "xhigh" | "x-high" | "extra-high" | "max" => {
            if supports_xhigh_thinking_level(model) {
                "XHIGH"
            } else {
                "HIGH"
            }
        }
        _ => "MEDIUM",
    }
}

/// 向 Gemini 请求体写入思考档位：
/// Gemini 3+ 写 `thinkingLevel` 并清除 `thinkingBudget`，Gemini 2.5 写 `thinkingBudget` 并清除 `thinkingLevel`。
pub fn set_thinking_effort(body: &mut Value, model: &str, effort: &str) {
    let trimmed = effort.trim();
    if trimmed.is_empty() || crate::server::core::model_rules::reasoning_is_off(trimmed) {
        return;
    }
    let Some(root) = body.as_object_mut() else {
        return;
    };
    let config_key = if root.contains_key("generation_config") && !root.contains_key("generationConfig") {
        "generation_config"
    } else {
        "generationConfig"
    };
    let config = root
        .entry(config_key.to_string())
        .or_insert_with(|| json!({}));
    if !config.is_object() {
        *config = json!({});
    }
    let Some(config_map) = config.as_object_mut() else {
        return;
    };
    let thinking_key = if config_map.contains_key("thinking_config")
        && !config_map.contains_key("thinkingConfig")
    {
        "thinking_config"
    } else {
        "thinkingConfig"
    };
    let thinking = config_map
        .entry(thinking_key.to_string())
        .or_insert_with(|| json!({}));
    if !thinking.is_object() {
        *thinking = json!({});
    }
    let Some(thinking_map) = thinking.as_object_mut() else {
        return;
    };
    thinking_map.remove("thinkingBudget");
    thinking_map.remove("thinking_budget");
    thinking_map.remove("thinkingLevel");
    thinking_map.remove("thinking_level");
    thinking_map.insert("includeThoughts".to_string(), Value::Bool(true));
    if uses_thinking_level(model) {
        thinking_map.insert(
            "thinkingLevel".to_string(),
            Value::String(level_from_effort(model, trimmed).to_string()),
        );
    } else {
        thinking_map.insert(
            "thinkingBudget".to_string(),
            Value::from(budget_from_effort(trimmed)),
        );
    }
}

/// 清除 Gemini 请求体中的 `thinkingConfig` / `thinking_config`（压缩/标题路由换模型时调用）。
pub fn clear_thinking_config(body: &mut Value) {
    let Some(root) = body.as_object_mut() else {
        return;
    };
    for key in ["generationConfig", "generation_config"] {
        let remove_parent = root
            .get_mut(key)
            .and_then(Value::as_object_mut)
            .is_some_and(|config| {
                config.remove("thinkingConfig");
                config.remove("thinking_config");
                config.is_empty()
            });
        if remove_parent {
            root.remove(key);
        }
    }
}

/// `data:<mime>;base64,<data>` → Gemini `inlineData` 对象。
pub fn data_uri_to_inline_data(uri: &str) -> Option<Value> {
    let rest = uri.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(";base64,")?;
    let mime = meta.split(';').next().unwrap_or("").trim();
    if mime.is_empty() || data.trim().is_empty() {
        return None;
    }
    Some(json!({
        "mimeType": mime,
        "data": data.trim(),
    }))
}

/// Gemini `inlineData` / `inline_data` → `(mime, "data:<mime>;base64,<data>")`。
pub fn inline_data_to_data_uri(inline: &Value) -> Option<(String, String)> {
    let data = inline.get("data").and_then(Value::as_str)?.trim();
    if data.is_empty() {
        return None;
    }
    let mime = get_str(inline, "mimeType", "mime_type")
        .unwrap_or("application/octet-stream")
        .trim()
        .to_string();
    let uri = format!("data:{mime};base64,{data}");
    Some((mime, uri))
}

// ─── OpenAPI 3.0 ↔ JSON Schema 转换 ─────────────────────────

/// 入站转换：Gemini OpenAPI 3.0 Schema（大写 `TYPE`、`nullable: true`）→ 标准 JSON Schema。
pub fn json_schema_from_gemini(schema: &Value) -> Value {
    let Some(object) = schema.as_object() else {
        return schema.clone();
    };
    let mut out = Map::new();
    let nullable = object
        .get("nullable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    for (key, value) in object {
        if key == "nullable" {
            continue;
        }
        match key.as_str() {
            "type" => {
                if let Some(raw) = value.as_str() {
                    let lower = raw.to_ascii_lowercase();
                    if nullable && lower != "null" {
                        out.insert("type".to_string(), json!([lower, "null"]));
                    } else {
                        out.insert("type".to_string(), Value::String(lower));
                    }
                } else if let Some(items) = value.as_array() {
                    let mut types: Vec<Value> = items
                        .iter()
                        .filter_map(|v| v.as_str().map(|s| Value::String(s.to_ascii_lowercase())))
                        .collect();
                    if nullable && !types.iter().any(|v| v.as_str() == Some("null")) {
                        types.push(Value::String("null".to_string()));
                    }
                    out.insert("type".to_string(), Value::Array(types));
                } else {
                    out.insert(key.clone(), value.clone());
                }
            }
            "properties" | "$defs" | "definitions" => {
                if let Some(map) = value.as_object() {
                    let converted: Map<String, Value> = map
                        .iter()
                        .map(|(k, v)| (k.clone(), json_schema_from_gemini(v)))
                        .collect();
                    out.insert(key.clone(), Value::Object(converted));
                }
            }
            "items" | "additionalProperties" => {
                if value.is_object() {
                    out.insert(key.clone(), json_schema_from_gemini(value));
                } else if let Some(items) = value.as_array() {
                    out.insert(
                        key.clone(),
                        Value::Array(items.iter().map(json_schema_from_gemini).collect()),
                    );
                } else {
                    out.insert(key.clone(), value.clone());
                }
            }
            "anyOf" | "oneOf" | "allOf" => {
                if let Some(items) = value.as_array() {
                    out.insert(
                        key.clone(),
                        Value::Array(items.iter().map(json_schema_from_gemini).collect()),
                    );
                }
            }
            _ => {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    out.into()
}

/// 出站清洗：标准 JSON Schema → Gemini OpenAPI 3.0 `parameters` Schema。
/// 剥离 `$schema`/`additionalProperties` 等不支持字段、解析本地 `$ref`、折叠 `anyOf`/`oneOf` 可空联合，
/// 并统一大写 `TYPE` 与修正 `required` / `ARRAY.items`，兼容 Gemini 2.0/2.5/3.x 及第三方中转。
pub fn gemini_schema_from_json_schema(schema: &Value) -> Value {
    let defs = schema
        .get("$defs")
        .or_else(|| schema.get("definitions"))
        .and_then(Value::as_object);
    sanitize_schema_node(schema, defs, 0)
}

fn sanitize_schema_node(
    node: &Value,
    defs: Option<&Map<String, Value>>,
    depth: usize,
) -> Value {
    if depth > 16 {
        return json!({ "type": "STRING" });
    }
    let Some(object) = node.as_object() else {
        return json!({ "type": "OBJECT" });
    };
    if let Some(ref_path) = object.get("$ref").and_then(Value::as_str) {
        if let Some(target_name) = ref_path
            .strip_prefix("#/$defs/")
            .or_else(|| ref_path.strip_prefix("#/definitions/"))
        {
            if let Some(resolved) = defs.and_then(|map| map.get(target_name)) {
                let mut merged = sanitize_schema_node(resolved, defs, depth + 1);
                if let (Some(desc), Some(map)) = (
                    object.get("description").and_then(Value::as_str),
                    merged.as_object_mut(),
                ) {
                    map.entry("description".to_string())
                        .or_insert_with(|| Value::String(desc.to_string()));
                }
                return merged;
            }
        }
    }
    // 折叠 anyOf / oneOf 里的可空单分支：[{type: "string"}, {type: "null"}] -> {type: "STRING", nullable: true}
    for union_key in ["anyOf", "oneOf"] {
        if let Some(branches) = object.get(union_key).and_then(Value::as_array) {
            let mut non_null: Vec<&Value> = Vec::new();
            let mut has_null = false;
            for branch in branches {
                if branch.get("type").and_then(Value::as_str) == Some("null") {
                    has_null = true;
                } else {
                    non_null.push(branch);
                }
            }
            if has_null && non_null.len() == 1 {
                let mut base = sanitize_schema_node(non_null[0], defs, depth + 1);
                if let Some(map) = base.as_object_mut() {
                    map.insert("nullable".to_string(), Value::Bool(true));
                    if let Some(desc) = object.get("description").and_then(Value::as_str) {
                        map.entry("description".to_string())
                            .or_insert_with(|| Value::String(desc.to_string()));
                    }
                }
                return base;
            }
        }
    }

    let mut out = Map::new();
    let mut nullable = object
        .get("nullable")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if let Some(type_val) = object.get("type") {
        match type_val {
            Value::String(raw) => {
                if let Some(mapped) = gemini_type_name(raw) {
                    out.insert("type".to_string(), Value::String(mapped.to_string()));
                }
            }
            Value::Array(list) => {
                let mut chosen: Option<&'static str> = None;
                for item in list {
                    if let Some(raw) = item.as_str() {
                        if raw.eq_ignore_ascii_case("null") {
                            nullable = true;
                        } else if chosen.is_none() {
                            chosen = gemini_type_name(raw);
                        }
                    }
                }
                if let Some(mapped) = chosen {
                    out.insert("type".to_string(), Value::String(mapped.to_string()));
                }
            }
            _ => {}
        }
    }

    if let Some(const_val) = object.get("const") {
        if !out.contains_key("type") {
            let inferred = match const_val {
                Value::String(_) => Some("STRING"),
                Value::Bool(_) => Some("BOOLEAN"),
                Value::Number(n) if n.is_i64() || n.is_u64() => Some("INTEGER"),
                Value::Number(_) => Some("NUMBER"),
                _ => None,
            };
            if let Some(kind) = inferred {
                out.insert("type".to_string(), Value::String(kind.to_string()));
            }
        }
        out.insert("enum".to_string(), Value::Array(vec![const_val.clone()]));
    }

    for key in [
        "description",
        "format",
        "enum",
        "minimum",
        "maximum",
        "minItems",
        "maxItems",
        "minLength",
        "maxLength",
        "pattern",
        "propertyOrdering",
    ] {
        if let Some(value) = object.get(key) {
            if key == "enum" && out.contains_key("enum") {
                continue;
            }
            out.insert(key.to_string(), value.clone());
        }
    }

    if let Some(props) = object.get("properties").and_then(Value::as_object) {
        if !props.is_empty() {
            let converted: Map<String, Value> = props
                .iter()
                .map(|(k, v)| (k.clone(), sanitize_schema_node(v, defs, depth + 1)))
                .collect();
            if let Some(req) = object.get("required").and_then(Value::as_array) {
                let filtered: Vec<Value> = req
                    .iter()
                    .filter(|item| item.as_str().is_some_and(|name| converted.contains_key(name)))
                    .cloned()
                    .collect();
                if !filtered.is_empty() {
                    out.insert("required".to_string(), Value::Array(filtered));
                }
            }
            out.insert("properties".to_string(), Value::Object(converted));
            out.entry("type".to_string())
                .or_insert_with(|| Value::String("OBJECT".to_string()));
        }
    }

    if let Some(items) = object.get("items") {
        let converted = if items.is_object() {
            sanitize_schema_node(items, defs, depth + 1)
        } else {
            json!({ "type": "STRING" })
        };
        out.insert("items".to_string(), converted);
        out.entry("type".to_string())
            .or_insert_with(|| Value::String("ARRAY".to_string()));
    } else if out.get("type").and_then(Value::as_str) == Some("ARRAY") {
        out.insert("items".to_string(), json!({ "type": "STRING" }));
    }

    if let Some(branches) = object.get("anyOf").and_then(Value::as_array) {
        let converted: Vec<Value> = branches
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) != Some("null"))
            .map(|b| sanitize_schema_node(b, defs, depth + 1))
            .collect();
        if !converted.is_empty() && !out.contains_key("type") {
            out.insert("anyOf".to_string(), Value::Array(converted));
        }
    }

    if nullable {
        out.insert("nullable".to_string(), Value::Bool(true));
    }
    if !out.contains_key("type") && !out.contains_key("anyOf") {
        out.insert("type".to_string(), Value::String("STRING".to_string()));
    }
    Value::Object(out)
}

fn gemini_type_name(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "string" => Some("STRING"),
        "number" => Some("NUMBER"),
        "integer" => Some("INTEGER"),
        "boolean" => Some("BOOLEAN"),
        "array" => Some("ARRAY"),
        "object" => Some("OBJECT"),
        _ => None,
    }
}
