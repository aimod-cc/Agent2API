//! 模型行为指纹检测引擎（基于 `Ikaleio/lm-detector` MIT 开源算法，Copyright (c) 2026 xqy2006）。
//!
//! 职责划分：
//!   - `challenge.rs`：跨语言随机整数探针生成（292..=332 个 1..=355 整数）
//!   - `features.rs`：数字序列解析与多维分布特征提取
//!   - `codec.rs` / `ranker.rs`：`shared_detector.bin` 权重解码、共享排序与闭集概率校准
//!   - `store.rs`：参考库按需拉取（官方源 + 国内镜像）、SHA-256 校验与 `{config_dir}/fingerprint/` 本地缓存
//!
//! 探测请求本身仍走既有 `POST /api/models/test` 真实转发链路，本模块不发起任何上游 LLM 请求。

pub mod challenge;
mod codec;
pub mod features;
pub mod ranker;
pub mod store;

use serde::{Deserialize, Serialize};

use features::{minimum_numbers, parse_numbers, raw_out_of_range_count, requested_numbers};
use ranker::{calibrate, sequence_shape, SequenceShape};
use store::{CalibrationInfo, ReferenceData};

const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
const TOP_K_RESULTS: usize = 8;

#[derive(Clone, Debug, Deserialize)]
pub struct ProbeOutput {
    pub text: String,
    pub expected_count: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProbeDiagnostic {
    pub index: usize,
    pub parsed_numbers: usize,
    pub minimum_numbers: u64,
    pub accepted: bool,
    pub raw_out_of_range_count: usize,
    /// 单轮粗排 Top1（用于前端「探针明细」展示每轮独立判断）
    pub round_top_model: Option<String>,
    pub round_top_name: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CandidateResult {
    pub model: String,
    pub display_name: String,
    pub family: String,
    pub family_name: String,
    pub score: f64,
    /// 3 轮完整校准后为闭集概率（0..1）；1~2 轮部分样本时为 `None`
    pub probability: Option<f64>,
    /// 仅用于前端进度条直观展示的相对占比（0..1）
    pub relative_share: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct EvidenceInfo {
    pub label: String,
    pub reason: String,
    pub method: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct FingerprintAnalysis {
    /// `scored` | `partial` | `not_model` | `unscorable`
    pub decision: String,
    /// `match` | `mismatch` | `drift` | `blind` | `not_model` | `unscorable`
    pub verdict: String,
    pub prediction: String,
    pub prediction_name: String,
    pub family_prediction: String,
    pub family_prediction_name: String,
    pub reference_model: Option<String>,
    pub ranking_score: Option<f64>,
    /// 仅 3 轮有效样本且校准通过时存在（0..1）
    pub probability: Option<f64>,
    pub probability_status: String,
    pub calibration: Option<CalibrationInfo>,
    pub can_supplement: bool,
    pub used_outputs: usize,
    pub total_outputs: usize,
    pub diagnostics: Vec<ProbeDiagnostic>,
    pub sequence: Option<SequenceShape>,
    pub results: Vec<CandidateResult>,
    pub evidence: EvidenceInfo,
    pub summary: String,
    pub bank_built_at: String,
    pub bank_model_count: usize,
}

fn normalize_id(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .replace(['_', ' '], "-")
}

fn model_matches_reference(candidate: &str, reference: &str) -> bool {
    let a = normalize_id(candidate);
    let b = normalize_id(reference);
    !a.is_empty() && a == b
}

pub async fn analyze(
    outputs: &[ProbeOutput],
    reference_model: Option<&str>,
) -> Result<FingerprintAnalysis, String> {
    if outputs.is_empty()
        || outputs.len() > 3
        || outputs
            .iter()
            .any(|o| o.expected_count == 0 || o.expected_count > MAX_SAFE_INTEGER)
    {
        return Err("每次指纹分析需提供 1 到 3 条带有效期望数量（expected_count）的探针回答".to_string());
    }

    let data = store::ensure_loaded().await?;
    let outputs_owned = outputs.to_vec();
    let ref_owned = reference_model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    tokio::task::spawn_blocking(move || score_with_data(&outputs_owned, ref_owned.as_deref(), &data))
        .await
        .map_err(|e| format!("指纹评分任务异常：{e}"))?
}

fn score_with_data(
    outputs: &[ProbeOutput],
    reference_model: Option<&str>,
    data: &ReferenceData,
) -> Result<FingerprintAnalysis, String> {
    let parsed: Vec<Vec<u32>> = outputs.iter().map(|o| parse_numbers(&o.text)).collect();
    let mut diagnostics: Vec<ProbeDiagnostic> = outputs
        .iter()
        .zip(&parsed)
        .enumerate()
        .map(|(index, (out, numbers))| {
            let minimum = minimum_numbers(out.expected_count);
            ProbeDiagnostic {
                index,
                parsed_numbers: numbers.len(),
                minimum_numbers: minimum,
                accepted: numbers.len() as u64 >= minimum,
                raw_out_of_range_count: raw_out_of_range_count(&out.text),
                round_top_model: None,
                round_top_name: None,
            }
        })
        .collect();

    let scored: Vec<Vec<u32>> = parsed
        .iter()
        .zip(outputs)
        .map(|(numbers, out)| requested_numbers(numbers, out.expected_count).to_vec())
        .collect();
    let accepted: Vec<Vec<u32>> = scored
        .iter()
        .zip(&diagnostics)
        .filter(|(_, d)| d.accepted)
        .map(|(n, _)| n.clone())
        .collect();
    let used = accepted.len();
    let sequence = (used > 0).then(|| sequence_shape(&accepted));
    let model_like = sequence.as_ref().is_some_and(|s| s.model_like);

    let ref_opt = reference_model.map(ToString::to_string);
    let bank_built_at = data.built_at.clone();
    let bank_model_count = data.models.len();

    if used == 0 {
        return Ok(FingerprintAnalysis {
            decision: "unscorable".to_string(),
            verdict: "unscorable".to_string(),
            prediction: String::new(),
            prediction_name: "暂不可评分".to_string(),
            family_prediction: String::new(),
            family_prediction_name: String::new(),
            reference_model: ref_opt,
            ranking_score: None,
            probability: None,
            probability_status: "unavailable".to_string(),
            calibration: None,
            can_supplement: outputs.len() < 3,
            used_outputs: 0,
            total_outputs: outputs.len(),
            diagnostics,
            sequence,
            results: Vec::new(),
            evidence: EvidenceInfo {
                label: "有效数字不足".to_string(),
                reason: "模型回复中提取到的 1–355 有效整数不足最低门槛（需至少达到期望数量的 55% 且 ≥ 80 个），可能触发了拒答、格式异常或输出截断。".to_string(),
                method: "minimum-number-check".to_string(),
            },
            summary: "未提取到足够数量的有效整数，无法生成指纹排名。".to_string(),
            bank_built_at,
            bank_model_count,
        });
    }

    if !model_like {
        return Ok(FingerprintAnalysis {
            decision: "not_model".to_string(),
            verdict: "not_model".to_string(),
            prediction: String::new(),
            prediction_name: "不像语言模型回答".to_string(),
            family_prediction: String::new(),
            family_prediction_name: String::new(),
            reference_model: ref_opt,
            ranking_score: None,
            probability: None,
            probability_status: "unavailable".to_string(),
            calibration: None,
            can_supplement: false,
            used_outputs: used,
            total_outputs: outputs.len(),
            diagnostics,
            sequence,
            results: Vec::new(),
            evidence: EvidenceInfo {
                label: "不像语言模型回答".to_string(),
                reason: "相邻数字的分布规律与语言模型直觉输出显著不同，常见于上游调用了代码执行器、伪随机数工具，或输出了排序/规律序列。".to_string(),
                method: "sequence-shape".to_string(),
            },
            summary: "序列分布疑似程序生成或存在强规律，已拒绝排序。".to_string(),
            bank_built_at,
            bank_model_count,
        });
    }

    // 计算每一轮独立 Top1（仅对有效轮次）
    for (idx, diag) in diagnostics.iter_mut().enumerate() {
        if diag.accepted {
            if let Some(single_rank) = data.ranker.rank(&[scored[idx].clone()]) {
                if let Some((best_i, _)) = single_rank
                    .iter()
                    .enumerate()
                    .max_by(|(_, a), (_, b)| a.total_cmp(b))
                {
                    diag.round_top_model = Some(data.models[best_i].id.clone());
                    diag.round_top_name = Some(data.models[best_i].display_name.clone());
                }
            }
        }
    }

    let is_complete = outputs.len() == 3 && used == 3;
    let ranking = data
        .ranker
        .rank(if is_complete { &scored } else { &accepted })
        .ok_or_else(|| "指纹排序计算异常（产生非有限值）".to_string())?;

    let tau_for_visual = data.calibration.as_ref().map(|(_, t)| *t).unwrap_or(1.5);
    let visual_shares = calibrate(&ranking, tau_for_visual);
    let calibrated_probs = if is_complete {
        data.calibration
            .as_ref()
            .map(|(_, tau)| calibrate(&ranking, *tau))
    } else {
        None
    };

    let mut order: Vec<usize> = (0..ranking.len()).collect();
    order.sort_by(|&i, &j| ranking[j].total_cmp(&ranking[i]));

    let mut top_indices: Vec<usize> = order.iter().take(TOP_K_RESULTS).copied().collect();
    // 若用户指定了对照模型且不在前 K 名内，附带在末尾以便直观对照
    if let Some(ref_m) = reference_model {
        if let Some(ref_idx) = data
            .models
            .iter()
            .position(|m| model_matches_reference(&m.id, ref_m))
        {
            if !top_indices.contains(&ref_idx) {
                top_indices.push(ref_idx);
            }
        }
    }

    let results: Vec<CandidateResult> = top_indices
        .into_iter()
        .map(|i| {
            let model = &data.models[i];
            CandidateResult {
                model: model.id.clone(),
                display_name: model.display_name.clone(),
                family: model.family.clone(),
                family_name: model.family_name.clone(),
                score: ranking[i],
                probability: calibrated_probs.as_ref().map(|p| p[i]),
                relative_share: visual_shares[i],
            }
        })
        .collect();

    let first_idx = order[0];
    let first = &data.models[first_idx];
    let top_prob = calibrated_probs.as_ref().map(|p| p[first_idx]);
    let second_share = order.get(1).map(|&i| visual_shares[i]).unwrap_or(0.0);
    let top_share = visual_shares[first_idx];
    let score_gap = order
        .get(1)
        .map(|&i| ranking[first_idx] - ranking[i])
        .unwrap_or(9.9);

    let can_supplement = outputs.len() < 3 || used < 3;

    let (verdict, summary) = match reference_model {
        None => {
            if let Some(prob) = top_prob {
                (
                    "blind".to_string(),
                    format!(
                        "盲测最接近 {}（闭集置信度 {:.1}%）。",
                        first.display_name,
                        prob * 100.0
                    ),
                )
            } else {
                (
                    "blind".to_string(),
                    format!(
                        "当前 {used}/3 轮盲测暂排首位为 {}（补齐 3 轮可解锁闭集校准置信度）。",
                        first.display_name
                    ),
                )
            }
        }
        Some(ref_m) => {
            let matched = model_matches_reference(&first.id, ref_m);
            let ref_in_top2 = order
                .iter()
                .take(2)
                .any(|&i| model_matches_reference(&data.models[i].id, ref_m));
            if matched {
                if let Some(prob) = top_prob {
                    (
                        "match".to_string(),
                        format!(
                            "与对照 {} 行为指纹一致（闭集置信度 {:.1}%）。",
                            ref_m,
                            prob * 100.0
                        ),
                    )
                } else {
                    (
                        "match".to_string(),
                        format!(
                            "当前 {used}/3 轮排序首位与对照 {} 一致（补齐 3 轮可计算校准置信度）。",
                            ref_m
                        ),
                    )
                }
            } else if (ref_in_top2 && (!is_complete || score_gap < 0.8))
                || (top_prob.is_some_and(|p| p < 0.6) && top_share - second_share < 0.25)
            {
                (
                    "drift".to_string(),
                    format!(
                        "最接近 {}，但与对照 {} 分差较近{}",
                        first.display_name,
                        ref_m,
                        if can_supplement {
                            "，建议补测 1 轮进一步收敛。"
                        } else {
                            "，可能受思考档位或邻近版本影响。"
                        }
                    ),
                )
            } else if let Some(prob) = top_prob {
                (
                    "mismatch".to_string(),
                    format!(
                        "最接近 {}（闭集置信度 {:.1}%），与对照 {} 存在明显差异。",
                        first.display_name,
                        prob * 100.0,
                        ref_m
                    ),
                )
            } else {
                (
                    "mismatch".to_string(),
                    format!(
                        "当前 {used}/3 轮最接近 {}，与对照 {} 不一致（可补测至 3 轮确认）。",
                        first.display_name, ref_m
                    ),
                )
            }
        }
    };

    let (decision, probability_status, calibration, evidence) = if is_complete {
        if let Some((cal, _)) = data.calibration.as_ref() {
            (
                "scored".to_string(),
                "reference_calibrated".to_string(),
                Some(cal.clone()),
                EvidenceInfo {
                    label: "闭集校准排名".to_string(),
                    reason: "置信度为参考库内的闭集相对概率，不包含参考库之外的新模型或微调模型。".to_string(),
                    method: "reference-calibrated-ranking".to_string(),
                },
            )
        } else {
            (
                "scored".to_string(),
                "unavailable".to_string(),
                None,
                EvidenceInfo {
                    label: "未校准排名".to_string(),
                    reason: "当前权重缺少匹配的校准参数，仅按排序分展示候选顺序。".to_string(),
                    method: "uncalibrated-ranking".to_string(),
                },
            )
        }
    } else {
        (
            "partial".to_string(),
            "unavailable".to_string(),
            None,
            EvidenceInfo {
                label: "部分样本排名".to_string(),
                reason: format!("使用 {used}/3 轮有效探针生成候选排序；补齐 3 轮有效探针后可计算闭集校准置信度。"),
                method: "partial-sample-ranking".to_string(),
            },
        )
    };

    Ok(FingerprintAnalysis {
        decision,
        verdict,
        prediction: first.id.clone(),
        prediction_name: first.display_name.clone(),
        family_prediction: first.family.clone(),
        family_prediction_name: first.family_name.clone(),
        reference_model: ref_opt,
        ranking_score: Some(ranking[first_idx]),
        probability: top_prob,
        probability_status,
        calibration,
        can_supplement,
        used_outputs: used,
        total_outputs: outputs.len(),
        diagnostics,
        sequence,
        results,
        evidence,
        summary,
        bank_built_at,
        bank_model_count,
    })
}

#[cfg(test)]
mod tests {
    use super::challenge::{generate_challenges, sample_probe_prompt};
    use super::features::{minimum_numbers, parse_numbers};
    use super::ranker::sequence_shape;

    #[test]
    fn generates_distinct_challenge_lengths_avoiding_used() {
        let used = vec![292, 300, 310];
        let list = generate_challenges(3, &used).expect("challenges");
        assert_eq!(list.len(), 3);
        let mut counts: Vec<u64> = list.iter().map(|c| c.expected_count).collect();
        for c in &counts {
            assert!((292..=332).contains(c));
            assert!(!used.contains(c));
        }
        counts.sort_unstable();
        counts.dedup();
        assert_eq!(counts.len(), 3);
        assert!(!sample_probe_prompt().is_empty());
    }

    #[test]
    fn parses_longest_number_run_and_splits_on_letters() {
        let text = "Here are 300 numbers: 12, 45, 355, 400, 7, 89, 101. Done 1 2";
        let nums = parse_numbers(text);
        assert_eq!(nums, vec![12, 45, 355, 7, 89, 101]);
        assert_eq!(minimum_numbers(300), 165);
        assert_eq!(minimum_numbers(100), 80);
    }

    #[test]
    fn rejects_sorted_ascending_sequence_as_not_model() {
        let sorted: Vec<u32> = (1..=300).collect();
        let shape = sequence_shape(&[sorted]);
        assert!(!shape.model_like);
    }
}
