//! 决策模型双协议响应转换与往返测试（从 `decisions.rs` 拆出，保持单文件行数可控）。

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::decisions::{DecisionProtocol, DecisionTranslationContext};

fn max_prob_from_map(map: &Map<String, Value>) -> Option<f64> {
    map.values().filter_map(Value::as_f64).reduce(f64::max)
}

fn normalize_usage_for(usage: Option<&Value>, target: DecisionProtocol) -> Option<Value> {
    let obj = usage?.as_object()?;
    let input = obj
        .get("input_tokens")
        .or_else(|| obj.get("prompt_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let output = obj
        .get("output_tokens")
        .or_else(|| obj.get("completion_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let total = obj
        .get("total_tokens")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0)
        .unwrap_or_else(|| input.saturating_add(output));
    let mut out = obj.clone();
    out.insert("input_tokens".to_string(), json!(input));
    out.insert("output_tokens".to_string(), json!(output));
    if target == DecisionProtocol::Decisions {
        out.insert("total_tokens".to_string(), json!(total));
    }
    Some(Value::Object(out))
}

/// 将上游决策响应转换回客户端所请求协议的响应结构。
pub fn translate_response(
    mut upstream_body: Value,
    ctx: &DecisionTranslationContext,
    requested_model: &str,
) -> Result<Value, String> {
    if ctx.client == ctx.upstream {
        match ctx.upstream {
            DecisionProtocol::Decisions => {
                if !upstream_body.get("answers").is_some_and(Value::is_array) {
                    return Err("上游 Decisions 响应缺少有效的 answers 数组".to_string());
                }
            }
            DecisionProtocol::SystemOne => {
                if !upstream_body.get("answers").is_some_and(Value::is_object) {
                    return Err("上游 System One 响应缺少有效的 answers 对象".to_string());
                }
            }
        }
        if !requested_model.is_empty() {
            if let Some(obj) = upstream_body.as_object_mut() {
                obj.insert("model".to_string(), Value::String(requested_model.to_string()));
            }
        }
        return Ok(upstream_body);
    }

    match (ctx.upstream, ctx.client) {
        (DecisionProtocol::SystemOne, DecisionProtocol::Decisions) => {
            systemone_to_decisions_response(&upstream_body, ctx, requested_model)
        }
        (DecisionProtocol::Decisions, DecisionProtocol::SystemOne) => {
            decisions_to_systemone_response(&upstream_body, ctx, requested_model)
        }
        _ => unreachable!(),
    }
}

/// System One 响应 → OpenAI Decisions 响应。
fn systemone_to_decisions_response(
    body: &Value,
    ctx: &DecisionTranslationContext,
    requested_model: &str,
) -> Result<Value, String> {
    let Some(answers_map) = body.get("answers").and_then(Value::as_object) else {
        return Err("上游 System One 响应缺少有效的 answers 对象".to_string());
    };

    let mut ordered_names: Vec<String> = ctx.questions.iter().map(|q| q.name.clone()).collect();
    for key in answers_map.keys() {
        if !ordered_names.iter().any(|existing| existing == key) {
            ordered_names.push(key.clone());
        }
    }

    let mut answers_out = Vec::with_capacity(ordered_names.len());
    for name in ordered_names {
        let Some(ans) = answers_map.get(&name).and_then(Value::as_object) else {
            continue;
        };
        let meta = ctx.meta_for(&name);
        let ans_type = ans.get("type").and_then(Value::as_str).unwrap_or("");
        match ans_type {
            "noul" | "predicate" => {
                let prob = ans
                    .get("noul")
                    .or_else(|| ans.get("probability"))
                    .cloned()
                    .unwrap_or(Value::Null);
                answers_out.push(json!({
                    "type": "predicate",
                    "name": name,
                    "probability": prob,
                }));
            }
            "choice" => {
                let choice = ans.get("choice").cloned().unwrap_or(Value::Null);
                let prob_map = ans.get("probabilities").and_then(Value::as_object);
                let mut probs_arr = Vec::new();
                if let Some(map) = prob_map {
                    let mut emitted = HashSet::new();
                    if let Some(meta) = meta {
                        for val in &meta.choice_values {
                            if let Some(prob) = map.get(val) {
                                probs_arr.push(json!({ "value": val, "probability": prob }));
                                emitted.insert(val.as_str());
                            }
                        }
                    }
                    for (val, prob) in map {
                        if !emitted.contains(val.as_str()) {
                            probs_arr.push(json!({ "value": val, "probability": prob }));
                        }
                    }
                }
                let confidence = ans
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .or_else(|| prob_map.and_then(max_prob_from_map));
                let mut entry = Map::new();
                entry.insert("type".to_string(), json!("choice"));
                entry.insert("name".to_string(), Value::String(name));
                entry.insert("choice".to_string(), choice);
                if let Some(conf) = confidence {
                    entry.insert("confidence".to_string(), json!(conf));
                }
                entry.insert("probabilities".to_string(), Value::Array(probs_arr));
                answers_out.push(Value::Object(entry));
            }
            "score" => {
                let score = ans.get("score").cloned().unwrap_or(Value::Null);
                let legend = ans.get("legend").and_then(Value::as_object);
                let prob_map = ans.get("probabilities").and_then(Value::as_object);
                let mut probs_arr = Vec::new();
                if let Some(map) = prob_map {
                    let mut indexed: Vec<(usize, String, Value)> = map
                        .iter()
                        .enumerate()
                        .map(|(fallback_idx, (k, v))| {
                            let idx = k.trim().parse::<usize>().unwrap_or(fallback_idx);
                            (idx, k.clone(), v.clone())
                        })
                        .collect();
                    indexed.sort_by_key(|(idx, _, _)| *idx);
                    for (idx, key, prob) in indexed {
                        let label = meta
                            .and_then(|m| m.score_labels.get(idx))
                            .cloned()
                            .or_else(|| {
                                legend
                                    .and_then(|l| l.get(&key))
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                            })
                            .unwrap_or(key);
                        probs_arr.push(json!({
                            "value": idx,
                            "label": label,
                            "probability": prob,
                        }));
                    }
                }
                let confidence = ans
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .or_else(|| prob_map.and_then(max_prob_from_map));
                let mut entry = Map::new();
                entry.insert("type".to_string(), json!("score"));
                entry.insert("name".to_string(), Value::String(name));
                entry.insert("score".to_string(), score);
                if let Some(conf) = confidence {
                    entry.insert("confidence".to_string(), json!(conf));
                }
                entry.insert("probabilities".to_string(), Value::Array(probs_arr));
                answers_out.push(Value::Object(entry));
            }
            _ => {
                let mut entry = ans.clone();
                entry.insert("name".to_string(), Value::String(name));
                answers_out.push(Value::Object(entry));
            }
        }
    }

    let model = if !requested_model.is_empty() {
        requested_model.to_string()
    } else {
        body.get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let mut out = Map::new();
    if !model.is_empty() {
        out.insert("model".to_string(), Value::String(model));
    }
    out.insert("answers".to_string(), Value::Array(answers_out));
    if let Some(usage) = normalize_usage_for(body.get("usage"), DecisionProtocol::Decisions) {
        out.insert("usage".to_string(), usage);
    }
    Ok(Value::Object(out))
}

/// OpenAI Decisions 响应 → System One 响应。
fn decisions_to_systemone_response(
    body: &Value,
    ctx: &DecisionTranslationContext,
    requested_model: &str,
) -> Result<Value, String> {
    let Some(answers_arr) = body.get("answers").and_then(Value::as_array) else {
        return Err("上游 Decisions 响应缺少有效的 answers 数组".to_string());
    };

    let mut answers_out = Map::new();
    for (idx, item) in answers_arr.iter().enumerate() {
        let Some(ans) = item.as_object() else {
            continue;
        };
        let name = ans
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| ctx.questions.get(idx).map(|q| q.name.clone()))
            .unwrap_or_else(|| format!("question_{idx}"));
        let meta = ctx.meta_for(&name);
        let ans_type = ans.get("type").and_then(Value::as_str).unwrap_or("");
        match ans_type {
            "predicate" | "noul" => {
                let prob = ans
                    .get("probability")
                    .or_else(|| ans.get("noul"))
                    .cloned()
                    .unwrap_or(Value::Null);
                answers_out.insert(
                    name,
                    json!({
                        "type": "noul",
                        "noul": prob,
                    }),
                );
            }
            "choice" => {
                let choice = ans.get("choice").cloned().unwrap_or(Value::Null);
                let mut probs_map = Map::new();
                match ans.get("probabilities") {
                    Some(Value::Array(items)) => {
                        for entry in items {
                            let Some(obj) = entry.as_object() else { continue };
                            let Some(val) = obj
                                .get("value")
                                .or_else(|| obj.get("label"))
                                .and_then(Value::as_str)
                            else {
                                continue;
                            };
                            if let Some(prob) = obj.get("probability") {
                                probs_map.insert(val.to_string(), prob.clone());
                            }
                        }
                    }
                    Some(Value::Object(map)) => {
                        probs_map = map.clone();
                    }
                    _ => {}
                }
                let confidence = ans
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .or_else(|| max_prob_from_map(&probs_map));
                let mut entry = Map::new();
                entry.insert("type".to_string(), json!("choice"));
                entry.insert("choice".to_string(), choice);
                entry.insert("probabilities".to_string(), Value::Object(probs_map));
                if let Some(conf) = confidence {
                    entry.insert("confidence".to_string(), json!(conf));
                }
                answers_out.insert(name, Value::Object(entry));
            }
            "score" => {
                let score = ans.get("score").cloned().unwrap_or(Value::Null);
                let mut legend = Map::new();
                let mut probs_map = Map::new();
                let mut label_to_idx: HashMap<&str, usize> = HashMap::new();
                if let Some(meta) = meta {
                    for (level_idx, label) in meta.score_labels.iter().enumerate() {
                        legend.insert(level_idx.to_string(), Value::String(label.clone()));
                        label_to_idx.insert(label.as_str(), level_idx);
                    }
                }
                match ans.get("probabilities") {
                    Some(Value::Array(items)) => {
                        for (pos, entry) in items.iter().enumerate() {
                            let Some(obj) = entry.as_object() else { continue };
                            let level_idx = obj
                                .get("value")
                                .and_then(Value::as_u64)
                                .map(|n| n as usize)
                                .unwrap_or(pos);
                            let key = level_idx.to_string();
                            if let Some(label) = obj.get("label").and_then(Value::as_str) {
                                legend.insert(key.clone(), Value::String(label.to_string()));
                            }
                            if let Some(prob) = obj.get("probability") {
                                probs_map.insert(key, prob.clone());
                            }
                        }
                    }
                    Some(Value::Object(map)) => {
                        for (pos, (k, prob)) in map.iter().enumerate() {
                            let level_idx = k
                                .trim()
                                .parse::<usize>()
                                .ok()
                                .or_else(|| label_to_idx.get(k.as_str()).copied())
                                .unwrap_or(pos);
                            let key = level_idx.to_string();
                            legend
                                .entry(key.clone())
                                .or_insert_with(|| Value::String(k.clone()));
                            probs_map.insert(key, prob.clone());
                        }
                    }
                    _ => {}
                }
                let confidence = ans
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .or_else(|| max_prob_from_map(&probs_map));
                let mut entry = Map::new();
                entry.insert("type".to_string(), json!("score"));
                entry.insert("score".to_string(), score);
                if !legend.is_empty() {
                    entry.insert("legend".to_string(), Value::Object(legend));
                }
                entry.insert("probabilities".to_string(), Value::Object(probs_map));
                if let Some(conf) = confidence {
                    entry.insert("confidence".to_string(), json!(conf));
                }
                answers_out.insert(name, Value::Object(entry));
            }
            _ => {
                let mut entry = ans.clone();
                entry.remove("name");
                answers_out.insert(name, Value::Object(entry));
            }
        }
    }

    let model = if !requested_model.is_empty() {
        requested_model.to_string()
    } else {
        body.get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let mut out = Map::new();
    if !model.is_empty() {
        out.insert("model".to_string(), Value::String(model));
    }
    out.insert("answers".to_string(), Value::Object(answers_out));
    if let Some(usage) = normalize_usage_for(body.get("usage"), DecisionProtocol::SystemOne) {
        out.insert("usage".to_string(), usage);
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::protocol::decisions::{
        translate_request, validate_decisions_request, validate_systemone_request,
    };

    #[test]
    fn roundtrip_decisions_to_systemone_and_back() {
        let mut req = json!({
            "model": "jev-1.14",
            "input": "订单破损了，请马上退款",
            "questions": [
                {
                    "type": "predicate",
                    "name": "is_urgent",
                    "instructions": "是否紧急？"
                },
                {
                    "type": "score",
                    "name": "impact",
                    "instructions": "评估影响",
                    "levels": [
                        { "label": "None" },
                        { "label": "Limited", "description": "影响有限" },
                        { "label": "Critical" }
                    ]
                },
                {
                    "type": "choice",
                    "name": "department",
                    "instructions": "分配部门",
                    "choices": [
                        { "value": "billing", "description": "付款与退款" },
                        { "value": "technical", "description": "故障与集成" }
                    ]
                }
            ]
        });
        assert!(validate_decisions_request(&mut req).is_ok());

        let (sys_req, ctx) = translate_request(
            &req,
            DecisionProtocol::Decisions,
            DecisionProtocol::SystemOne,
            "typesafe/jev-1.14",
        )
        .expect("decisions -> systemone 应成功");
        assert_eq!(sys_req["model"], "typesafe/jev-1.14");
        assert_eq!(sys_req["state"], "订单破损了，请马上退款");
        assert_eq!(sys_req["questions"]["is_urgent"]["type"], "noul");
        assert_eq!(
            sys_req["questions"]["department"]["criteria"]["billing"],
            "付款与退款"
        );
        assert_eq!(
            sys_req["questions"]["impact"]["criteria"],
            json!(["None", "Limited: 影响有限", "Critical"])
        );

        let sys_resp = json!({
            "model": "typesafe/jev-1.14.0",
            "answers": {
                "department": {
                    "type": "choice",
                    "choice": "billing",
                    "probabilities": { "billing": 0.88, "technical": 0.12 },
                    "confidence": 0.81
                },
                "is_urgent": { "type": "noul", "noul": 0.95 },
                "impact": {
                    "type": "score",
                    "score": 1.9,
                    "legend": { "0": "None", "1": "Limited: 影响有限", "2": "Critical" },
                    "probabilities": { "0": 0.0, "1": 0.1, "2": 0.9 },
                    "confidence": 0.88
                }
            },
            "usage": { "input_tokens": 318, "output_tokens": 0 }
        });
        let dec_resp =
            translate_response(sys_resp, &ctx, "jev-1.14").expect("systemone -> decisions 应成功");
        assert_eq!(dec_resp["model"], "jev-1.14");
        let answers = dec_resp["answers"].as_array().expect("answers 应为数组");
        assert_eq!(answers.len(), 3);
        assert_eq!(answers[0]["name"], "is_urgent");
        assert_eq!(answers[0]["type"], "predicate");
        assert_eq!(answers[0]["probability"], 0.95);
        assert_eq!(answers[1]["name"], "impact");
        assert_eq!(answers[1]["probabilities"][1]["label"], "Limited");
        assert_eq!(answers[1]["probabilities"][2]["value"], 2);
        assert_eq!(answers[2]["name"], "department");
        assert_eq!(answers[2]["probabilities"][0]["value"], "billing");
        assert_eq!(dec_resp["usage"]["total_tokens"], 318);
    }

    #[test]
    fn roundtrip_systemone_to_decisions_and_back() {
        let mut req = json!({
            "model": "gpt-6-luna",
            "state": { "ticket": "支付失败", "vip": true },
            "questions": {
                "is_urgent": {
                    "type": "noul",
                    "instructions": "是否紧急？"
                },
                "impact": {
                    "type": "score",
                    "instructions": "影响程度",
                    "criteria": ["None", "Limited", "Critical"]
                },
                "department": {
                    "type": "choice",
                    "instructions": "归属部门",
                    "criteria": {
                        "billing": "付款与退款",
                        "technical": "故障与集成"
                    }
                }
            }
        });
        assert!(validate_systemone_request(&mut req).is_ok());

        let (dec_req, ctx) = translate_request(
            &req,
            DecisionProtocol::SystemOne,
            DecisionProtocol::Decisions,
            "gpt-6-luna",
        )
        .expect("systemone -> decisions 应成功");
        assert!(dec_req["input"].is_string());
        let qs = dec_req["questions"].as_array().expect("questions 应为数组");
        assert_eq!(qs.len(), 3);
        let choice_q = qs
            .iter()
            .find(|q| q["name"] == "department")
            .expect("应包含 department");
        assert!(choice_q["choices"][0].is_object());
        let score_q = qs
            .iter()
            .find(|q| q["name"] == "impact")
            .expect("应包含 impact");
        assert_eq!(score_q["levels"][0]["label"], "None");

        let dec_resp = json!({
            "model": "gpt-6-luna",
            "answers": [
                { "type": "predicate", "name": "is_urgent", "probability": 0.92 },
                {
                    "type": "choice",
                    "name": "department",
                    "choice": "billing",
                    "confidence": 0.9,
                    "probabilities": [
                        { "value": "billing", "probability": 0.9 },
                        { "value": "technical", "probability": 0.1 }
                    ]
                },
                {
                    "type": "score",
                    "name": "impact",
                    "score": 1.6,
                    "probabilities": [
                        { "value": 0, "label": "None", "probability": 0.05 },
                        { "value": 1, "label": "Limited", "probability": 0.30 },
                        { "value": 2, "label": "Critical", "probability": 0.65 }
                    ]
                }
            ],
            "usage": { "input_tokens": 120, "output_tokens": 0, "total_tokens": 120 }
        });

        let sys_resp = translate_response(dec_resp, &ctx, "gpt-6-luna")
            .expect("decisions -> systemone 应成功");
        assert_eq!(sys_resp["model"], "gpt-6-luna");
        assert_eq!(sys_resp["answers"]["is_urgent"]["type"], "noul");
        assert_eq!(sys_resp["answers"]["is_urgent"]["noul"], 0.92);
        assert_eq!(sys_resp["answers"]["department"]["probabilities"]["billing"], 0.9);
        assert_eq!(sys_resp["answers"]["impact"]["legend"]["2"], "Critical");
        assert_eq!(sys_resp["answers"]["impact"]["probabilities"]["2"], 0.65);
        assert_eq!(sys_resp["answers"]["impact"]["confidence"], 0.65);
        assert_eq!(sys_resp["usage"]["input_tokens"], 120);
        assert_eq!(sys_resp["usage"]["output_tokens"], 0);
    }

    #[test]
    fn box_question_rejects_translation_to_openai_decisions() {
        let req = json!({
            "model": "gpt-6-luna",
            "state": "image",
            "questions": {
                "target": { "type": "box", "instructions": "locate button" }
            }
        });
        let err = translate_request(
            &req,
            DecisionProtocol::SystemOne,
            DecisionProtocol::Decisions,
            "gpt-6-luna",
        )
        .expect_err("box 不应静默转换到 OpenAI Decisions");
        assert!(err.contains("box"));
    }
}
