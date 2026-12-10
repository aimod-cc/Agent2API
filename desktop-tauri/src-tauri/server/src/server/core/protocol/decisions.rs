//! 决策模型双协议校验与请求转换：OpenAI Decisions（`/v1/decisions`）↔ TypeSafe System One（`/v1/systemone`）。
//!
//! ── 两套协议的核心差异 ────────────────────────────────────────────
//!   - 证据字段：Decisions 用 `input`（字符串或消息数组），System One 用 `state`（任意文本/JSON）；
//!   - 问题集合：Decisions 用带 `name` 的数组，System One 用以 `name` 为键的对象；
//!   - 布尔是非题：Decisions 为 `predicate`（响应 `probability`），System One 为 `noul`（响应 `noul`）；
//!   - 分类选择题：Decisions 用 `choices: [{ value, description }]`（响应 `probabilities: [{ value, probability }]`），
//!     System One 用 `criteria` 映射（响应 `probabilities` 对象）；
//!   - 分档打分题：Decisions 用 `levels: [{ label, description? }]`（响应 `probabilities: [{ value, label, probability }]`），
//!     System One 用 `criteria` 数组（响应 `legend` + `probabilities` 对象）。
//!
//! 响应转换与往返单测拆在同目录 `decisions_response.rs` 中，由本模块统一再导出 `translate_response`。

use std::collections::HashSet;

use serde_json::{json, Map, Value};

use crate::server::core::custom_providers;

pub use super::decisions_response::translate_response;

const MAX_MODEL_CHARS: usize = 256;

/// 决策接口协议种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionProtocol {
    /// OpenAI Decisions（POST /v1/decisions）
    Decisions,
    /// TypeSafe System One（POST /v1/systemone）
    SystemOne,
}

impl DecisionProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Decisions => custom_providers::PROTOCOL_DECISIONS,
            Self::SystemOne => custom_providers::PROTOCOL_SYSTEMONE,
        }
    }

    pub fn endpoint_path(self) -> &'static str {
        match self {
            Self::Decisions => "/v1/decisions",
            Self::SystemOne => "/v1/systemone",
        }
    }

    pub fn from_custom_protocol(protocol: &str) -> Option<Self> {
        let trimmed = protocol.trim();
        if trimmed.eq_ignore_ascii_case(custom_providers::PROTOCOL_DECISIONS) {
            Some(Self::Decisions)
        } else if trimmed.eq_ignore_ascii_case(custom_providers::PROTOCOL_SYSTEMONE) {
            Some(Self::SystemOne)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct QuestionMeta {
    pub(super) name: String,
    pub(super) choice_values: Vec<String>,
    pub(super) score_labels: Vec<String>,
}

/// 跨协议转换上下文：记住原始问题顺序、选项顺序与分档标签，回程翻译时原样还原。
#[derive(Clone, Debug)]
pub struct DecisionTranslationContext {
    pub client: DecisionProtocol,
    pub upstream: DecisionProtocol,
    pub(super) questions: Vec<QuestionMeta>,
}

impl DecisionTranslationContext {
    pub fn passthrough(protocol: DecisionProtocol) -> Self {
        Self {
            client: protocol,
            upstream: protocol,
            questions: Vec::new(),
        }
    }

    pub(super) fn meta_for(&self, name: &str) -> Option<&QuestionMeta> {
        self.questions.iter().find(|item| item.name == name)
    }
}

fn normalize_model(object: &mut Map<String, Value>) -> Result<String, String> {
    let model = match object.get("model") {
        Some(Value::String(raw)) => raw.trim().to_string(),
        _ => String::new(),
    };
    if model.is_empty() {
        return Err("model 必须是非空字符串".to_string());
    }
    if model.chars().count() > MAX_MODEL_CHARS {
        return Err(format!("model 最多 {MAX_MODEL_CHARS} 个字符"));
    }
    object.insert("model".to_string(), Value::String(model.clone()));
    Ok(model)
}

fn validate_evidence(value: Option<&Value>, field: &str) -> Result<(), String> {
    match value {
        Some(Value::String(text)) if !text.trim().is_empty() => Ok(()),
        Some(Value::String(_)) => Err(format!("{field} 不能为空字符串")),
        Some(Value::Array(items)) if !items.is_empty() => Ok(()),
        Some(Value::Array(_)) => Err(format!("{field} 数组不能为空")),
        Some(Value::Object(map)) if !map.is_empty() => Ok(()),
        Some(Value::Object(_)) => Err(format!("{field} 对象不能为空")),
        Some(Value::Number(_)) | Some(Value::Bool(_)) => Ok(()),
        _ => Err(format!("{field} 必须是非空文本、数组或对象")),
    }
}

fn read_instructions(question: &Map<String, Value>, name: &str) -> Result<String, String> {
    let text = question
        .get("instructions")
        .or_else(|| question.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if text.is_empty() {
        return Err(format!("问题 '{name}' 缺少非空 instructions 字段"));
    }
    Ok(text.to_string())
}

fn canonical_question_type(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "predicate" | "noul" => Some("predicate"),
        "choice" => Some("choice"),
        "score" => Some("score"),
        "box" => Some("box"),
        _ => None,
    }
}

/// 校验 OpenAI Decisions 请求体（POST /v1/decisions）。
pub fn validate_decisions_request(payload: &mut Value) -> Result<(), String> {
    let Some(object) = payload.as_object_mut() else {
        return Err("请求体必须是 JSON 对象".to_string());
    };
    normalize_model(object)?;
    validate_evidence(object.get("input"), "input")?;

    let Some(questions) = object.get("questions").and_then(Value::as_array) else {
        return Err("questions 必须是非空数组".to_string());
    };
    if questions.is_empty() {
        return Err("questions 不能为空数组".to_string());
    }
    let mut seen = HashSet::new();
    for (idx, item) in questions.iter().enumerate() {
        let Some(q) = item.as_object() else {
            return Err(format!("questions[{idx}] 必须是 JSON 对象"));
        };
        let name = q
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if name.is_empty() {
            return Err(format!("questions[{idx}] 缺少非空 name 字段"));
        }
        if !seen.insert(name.to_string()) {
            return Err(format!("questions 中存在重复的 name: {name}"));
        }
        let raw_type = q.get("type").and_then(Value::as_str).unwrap_or("");
        let Some(kind) = canonical_question_type(raw_type) else {
            return Err(format!(
                "问题 '{name}' 的 type 不受支持（支持 predicate / choice / score）"
            ));
        };
        read_instructions(q, name)?;
        match kind {
            "choice" => {
                let choices = extract_choice_pairs(q.get("choices").or_else(|| q.get("criteria")))?;
                if choices.is_empty() {
                    return Err(format!("选择题 '{name}' 的 choices 不能为空"));
                }
            }
            "score" => {
                let levels = extract_score_levels(q.get("levels").or_else(|| q.get("criteria")))?;
                if levels.len() < 2 {
                    return Err(format!("打分题 '{name}' 的 levels 至少需要 2 个档位"));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// 校验 TypeSafe System One 请求体（POST /v1/systemone）。
pub fn validate_systemone_request(payload: &mut Value) -> Result<(), String> {
    let Some(object) = payload.as_object_mut() else {
        return Err("请求体必须是 JSON 对象".to_string());
    };
    normalize_model(object)?;
    validate_evidence(object.get("state"), "state")?;

    let Some(questions) = object.get("questions").and_then(Value::as_object) else {
        return Err("questions 必须是非空对象".to_string());
    };
    if questions.is_empty() {
        return Err("questions 不能为空对象".to_string());
    }
    for (name, item) in questions {
        if name.trim().is_empty() {
            return Err("questions 中存在空问题名".to_string());
        }
        let Some(q) = item.as_object() else {
            return Err(format!("问题 '{name}' 必须是 JSON 对象"));
        };
        let raw_type = q.get("type").and_then(Value::as_str).unwrap_or("");
        let Some(kind) = canonical_question_type(raw_type) else {
            return Err(format!(
                "问题 '{name}' 的 type 不受支持（支持 noul / choice / score / box）"
            ));
        };
        read_instructions(q, name)?;
        match kind {
            "choice" => {
                let choices = extract_choice_pairs(q.get("criteria").or_else(|| q.get("choices")))?;
                if choices.is_empty() {
                    return Err(format!("选择题 '{name}' 的 criteria 不能为空"));
                }
            }
            "score" => {
                let levels = extract_score_levels(q.get("criteria").or_else(|| q.get("levels")))?;
                if levels.len() < 2 {
                    return Err(format!("打分题 '{name}' 的 criteria 至少需要 2 个档位"));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn extract_choice_pairs(value: Option<&Value>) -> Result<Vec<(String, String)>, String> {
    let Some(value) = value else {
        return Err("选择题缺少选项定义（choices / criteria）".to_string());
    };
    match value {
        Value::Object(map) => {
            if map.is_empty() {
                return Err("选择题选项不能为空".to_string());
            }
            let mut out = Vec::with_capacity(map.len());
            for (key, desc) in map {
                let k = key.trim();
                if k.is_empty() {
                    return Err("选择题选项值不能为空".to_string());
                }
                let description = desc
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| k.to_string());
                out.push((k.to_string(), description));
            }
            Ok(out)
        }
        Value::Array(items) => {
            if items.is_empty() {
                return Err("选择题选项数组不能为空".to_string());
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(text) => {
                        let k = text.trim();
                        if k.is_empty() {
                            return Err("选择题选项值不能为空".to_string());
                        }
                        out.push((k.to_string(), k.to_string()));
                    }
                    Value::Object(map) => {
                        let key = map
                            .get("value")
                            .or_else(|| map.get("label"))
                            .or_else(|| map.get("name"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or("");
                        if key.is_empty() {
                            return Err("选择题选项对象缺少非空 value 字段".to_string());
                        }
                        let description = map
                            .get("description")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| key.to_string());
                        out.push((key.to_string(), description));
                    }
                    _ => return Err("选择题选项元素必须是字符串或对象".to_string()),
                }
            }
            Ok(out)
        }
        _ => Err("选择题选项必须是对象或数组".to_string()),
    }
}

fn extract_score_levels(value: Option<&Value>) -> Result<Vec<(String, Option<String>)>, String> {
    let Some(value) = value else {
        return Err("打分题缺少分档定义（levels / criteria）".to_string());
    };
    match value {
        Value::Number(num) => {
            let Some(count) = num.as_u64().filter(|count| (2..=20).contains(count)) else {
                return Err("打分题档位数量必须是 2~20 的整数".to_string());
            };
            Ok((0..count).map(|idx| (idx.to_string(), None)).collect())
        }
        Value::Array(items) => {
            if items.len() < 2 {
                return Err("打分题分档数组至少需要 2 个元素".to_string());
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(text) => {
                        let label = text.trim();
                        if label.is_empty() {
                            return Err("打分题分档标签不能为空".to_string());
                        }
                        out.push((label.to_string(), None));
                    }
                    Value::Object(map) => {
                        let label = map
                            .get("label")
                            .or_else(|| map.get("name"))
                            .or_else(|| map.get("value"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or("");
                        if label.is_empty() {
                            return Err("打分题分档对象缺少非空 label 字段".to_string());
                        }
                        let description = map
                            .get("description")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        out.push((label.to_string(), description));
                    }
                    _ => return Err("打分题分档元素必须是字符串或对象".to_string()),
                }
            }
            Ok(out)
        }
        Value::Object(map) => {
            if map.len() < 2 {
                return Err("打分题分档映射至少需要 2 个档位".to_string());
            }
            let mut entries: Vec<(usize, String)> = map
                .iter()
                .enumerate()
                .map(|(fallback_idx, (k, v))| {
                    let order = k.trim().parse::<usize>().unwrap_or(fallback_idx);
                    let label = v
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(k.as_str())
                        .to_string();
                    (order, label)
                })
                .collect();
            entries.sort_by_key(|(order, _)| *order);
            Ok(entries.into_iter().map(|(_, label)| (label, None)).collect())
        }
        _ => Err("打分题分档必须是数组、对象或档位整数".to_string()),
    }
}

/// 将请求体按客户端协议与上游协议转换（同协议仅剥离内部字段并改写模型名，跨协议执行完整互转）。
pub fn translate_request(
    body: &Value,
    client: DecisionProtocol,
    upstream: DecisionProtocol,
    wire_model: &str,
) -> Result<(Value, DecisionTranslationContext), String> {
    if client == upstream {
        let mut outbound = body.clone();
        if let Some(object) = outbound.as_object_mut() {
            object.retain(|key, _| !key.starts_with("_wb_"));
            if !wire_model.is_empty() {
                object.insert("model".to_string(), Value::String(wire_model.to_string()));
            }
        }
        return Ok((outbound, DecisionTranslationContext::passthrough(client)));
    }
    match (client, upstream) {
        (DecisionProtocol::Decisions, DecisionProtocol::SystemOne) => {
            decisions_to_systemone_request(body, wire_model)
        }
        (DecisionProtocol::SystemOne, DecisionProtocol::Decisions) => {
            systemone_to_decisions_request(body, wire_model)
        }
        _ => unreachable!(),
    }
}

/// OpenAI Decisions 请求 → TypeSafe System One 请求。
fn decisions_to_systemone_request(
    body: &Value,
    wire_model: &str,
) -> Result<(Value, DecisionTranslationContext), String> {
    let Some(object) = body.as_object() else {
        return Err("请求体必须是 JSON 对象".to_string());
    };
    let model = if !wire_model.is_empty() {
        wire_model.to_string()
    } else {
        object
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let state = object
        .get("input")
        .cloned()
        .ok_or_else(|| "Decisions 请求缺少 input 字段".to_string())?;
    let Some(questions_arr) = object.get("questions").and_then(Value::as_array) else {
        return Err("Decisions 请求缺少 questions 数组".to_string());
    };

    let mut questions_map = Map::new();
    let mut metas = Vec::with_capacity(questions_arr.len());

    for item in questions_arr {
        let Some(q) = item.as_object() else {
            return Err("questions 元素必须是对象".to_string());
        };
        let name = q
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "问题缺少 name 字段".to_string())?
            .to_string();
        let raw_type = q.get("type").and_then(Value::as_str).unwrap_or("");
        let kind = canonical_question_type(raw_type)
            .ok_or_else(|| format!("问题 '{name}' 的 type '{raw_type}' 不受支持"))?;
        let instructions = read_instructions(q, &name)?;

        match kind {
            "predicate" => {
                let mut entry = Map::new();
                entry.insert("type".to_string(), json!("noul"));
                entry.insert("instructions".to_string(), Value::String(instructions));
                if let Some(criteria) = q.get("criteria").filter(|v| !v.is_null()) {
                    entry.insert("criteria".to_string(), criteria.clone());
                }
                questions_map.insert(name.clone(), Value::Object(entry));
                metas.push(QuestionMeta {
                    name,
                    choice_values: Vec::new(),
                    score_labels: Vec::new(),
                });
            }
            "choice" => {
                let pairs = extract_choice_pairs(q.get("choices").or_else(|| q.get("criteria")))?;
                let mut criteria = Map::new();
                let mut choice_values = Vec::with_capacity(pairs.len());
                for (val, desc) in pairs {
                    choice_values.push(val.clone());
                    criteria.insert(val, Value::String(desc));
                }
                questions_map.insert(
                    name.clone(),
                    json!({
                        "type": "choice",
                        "instructions": instructions,
                        "criteria": criteria,
                    }),
                );
                metas.push(QuestionMeta {
                    name,
                    choice_values,
                    score_labels: Vec::new(),
                });
            }
            "score" => {
                let levels = extract_score_levels(q.get("levels").or_else(|| q.get("criteria")))?;
                let mut score_labels = Vec::with_capacity(levels.len());
                let mut criteria = Vec::with_capacity(levels.len());
                for (label, desc) in levels {
                    score_labels.push(label.clone());
                    let text = match desc {
                        Some(detail) if !detail.eq_ignore_ascii_case(&label) => {
                            format!("{label}: {detail}")
                        }
                        _ => label,
                    };
                    criteria.push(Value::String(text));
                }
                questions_map.insert(
                    name.clone(),
                    json!({
                        "type": "score",
                        "instructions": instructions,
                        "criteria": criteria,
                    }),
                );
                metas.push(QuestionMeta {
                    name,
                    choice_values: Vec::new(),
                    score_labels,
                });
            }
            "box" => {
                questions_map.insert(
                    name.clone(),
                    json!({
                        "type": "box",
                        "instructions": instructions,
                    }),
                );
                metas.push(QuestionMeta {
                    name,
                    choice_values: Vec::new(),
                    score_labels: Vec::new(),
                });
            }
            _ => unreachable!(),
        }
    }

    let outbound = json!({
        "model": model,
        "state": state,
        "questions": questions_map,
    });
    Ok((
        outbound,
        DecisionTranslationContext {
            client: DecisionProtocol::Decisions,
            upstream: DecisionProtocol::SystemOne,
            questions: metas,
        },
    ))
}

fn state_to_decisions_input(state: &Value) -> Value {
    match state {
        Value::String(_) => state.clone(),
        Value::Array(items) => {
            let looks_like_messages = !items.is_empty()
                && items.iter().all(|item| {
                    item.as_object().is_some_and(|map| {
                        map.contains_key("role") || map.contains_key("type")
                    })
                });
            if looks_like_messages {
                state.clone()
            } else {
                Value::String(serde_json::to_string(state).unwrap_or_default())
            }
        }
        Value::Object(_) => Value::String(serde_json::to_string(state).unwrap_or_default()),
        other => Value::String(other.to_string()),
    }
}

fn append_noul_criteria_hint(instructions: String, criteria: Option<&Value>) -> String {
    let Some(map) = criteria.and_then(Value::as_object) else {
        return instructions;
    };
    let mut parts = Vec::new();
    for (key, value) in map {
        if let Some(text) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("{key}: {text}"));
        }
    }
    if parts.is_empty() {
        instructions
    } else {
        format!("{instructions}\n({})", parts.join("; "))
    }
}

/// TypeSafe System One 请求 → OpenAI Decisions 请求。
fn systemone_to_decisions_request(
    body: &Value,
    wire_model: &str,
) -> Result<(Value, DecisionTranslationContext), String> {
    let Some(object) = body.as_object() else {
        return Err("请求体必须是 JSON 对象".to_string());
    };
    let model = if !wire_model.is_empty() {
        wire_model.to_string()
    } else {
        object
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let state = object
        .get("state")
        .ok_or_else(|| "System One 请求缺少 state 字段".to_string())?;
    let Some(questions_obj) = object.get("questions").and_then(Value::as_object) else {
        return Err("System One 请求缺少 questions 对象".to_string());
    };

    let mut questions_arr = Vec::with_capacity(questions_obj.len());
    let mut metas = Vec::with_capacity(questions_obj.len());

    for (name, item) in questions_obj {
        let Some(q) = item.as_object() else {
            return Err(format!("问题 '{name}' 必须是对象"));
        };
        let raw_type = q.get("type").and_then(Value::as_str).unwrap_or("");
        let kind = canonical_question_type(raw_type)
            .ok_or_else(|| format!("问题 '{name}' 的 type '{raw_type}' 不受支持"))?;
        let instructions = read_instructions(q, name)?;

        match kind {
            "predicate" => {
                let merged = append_noul_criteria_hint(instructions, q.get("criteria"));
                questions_arr.push(json!({
                    "type": "predicate",
                    "name": name,
                    "instructions": merged,
                }));
                metas.push(QuestionMeta {
                    name: name.clone(),
                    choice_values: Vec::new(),
                    score_labels: Vec::new(),
                });
            }
            "choice" => {
                let pairs = extract_choice_pairs(q.get("criteria").or_else(|| q.get("choices")))?;
                let mut choice_values = Vec::with_capacity(pairs.len());
                let choices: Vec<Value> = pairs
                    .into_iter()
                    .map(|(val, desc)| {
                        choice_values.push(val.clone());
                        json!({ "value": val, "description": desc })
                    })
                    .collect();
                questions_arr.push(json!({
                    "type": "choice",
                    "name": name,
                    "instructions": instructions,
                    "choices": choices,
                }));
                metas.push(QuestionMeta {
                    name: name.clone(),
                    choice_values,
                    score_labels: Vec::new(),
                });
            }
            "score" => {
                let levels_raw =
                    extract_score_levels(q.get("criteria").or_else(|| q.get("levels")))?;
                let mut score_labels = Vec::with_capacity(levels_raw.len());
                let levels: Vec<Value> = levels_raw
                    .into_iter()
                    .map(|(label, desc)| {
                        score_labels.push(label.clone());
                        match desc {
                            Some(detail) => json!({ "label": label, "description": detail }),
                            None => json!({ "label": label }),
                        }
                    })
                    .collect();
                questions_arr.push(json!({
                    "type": "score",
                    "name": name,
                    "instructions": instructions,
                    "levels": levels,
                }));
                metas.push(QuestionMeta {
                    name: name.clone(),
                    choice_values: Vec::new(),
                    score_labels,
                });
            }
            "box" => {
                return Err(
                    "OpenAI Decisions 协议暂不支持 box 题型转换，请改用 System One 协议上游模型"
                        .to_string(),
                );
            }
            _ => unreachable!(),
        }
    }

    let outbound = json!({
        "model": model,
        "input": state_to_decisions_input(state),
        "questions": questions_arr,
    });
    Ok((
        outbound,
        DecisionTranslationContext {
            client: DecisionProtocol::SystemOne,
            upstream: DecisionProtocol::Decisions,
            questions: metas,
        },
    ))
}
