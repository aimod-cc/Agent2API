//! 国内人民币官方基准单价与国内渠道判定。

use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::Value;

use super::catalog::candidate_keys;
use super::peak::peak_kind_for;
use super::types::ModelPrice;
use crate::server::core::custom_providers;
use crate::server::core::model_meta::snapshot;

const EMBEDDED_CN_PRICES: &str = include_str!("cn_official_prices.json");

static CN_PRICE_TABLE: OnceLock<HashMap<String, ModelPrice>> = OnceLock::new();

fn table() -> &'static HashMap<String, ModelPrice> {
    CN_PRICE_TABLE.get_or_init(|| {
        let mut map = HashMap::new();
        let Ok(Value::Object(entries)) = serde_json::from_str::<Value>(EMBEDDED_CN_PRICES) else {
            return map;
        };
        for (raw_id, raw_val) in entries {
            let Some(mut price) = ModelPrice::parse_json(&raw_val, Some(&raw_id)) else {
                continue;
            };
            price.currency = "cny".to_string();
            for key in candidate_keys(&raw_id) {
                map.entry(key).or_insert_with(|| price.clone());
            }
            let norm = snapshot::key_of(&raw_id);
            if !norm.is_empty() {
                map.entry(norm).or_insert(price);
            }
        }
        map
    })
}

/// 判断给定提供商是否属于默认以人民币结算的国内渠道。
pub fn is_domestic_cn_provider(provider_id: &str) -> bool {
    let pid = provider_id.trim().to_ascii_lowercase();
    if pid.is_empty() {
        return false;
    }
    if matches!(
        pid.as_str(),
        "workbuddy"
            | "qoder"
            | "qwenwork"
            | "qwenwork-enterprise"
            | "autoclaw"
            | "zcode"
            | "accio-cn"
            | "monkeycode"
            | "modelscope"
            | "tabbit"
            | "minimax-code"
            | "codebuddy"
            | "raccoon"
            | "catpaw"
            | "codearts"
            | "trae"
            | "loomy"
            | "kuku"
            | "officeace"
            | "orcaterm"
            | "chatglm"
            | "atomcode"
            | "lobsterai"
            | "doubaowork"
            | "wps-lingxi"
            | "mimo-app"
            | "intern-inkstone"
            | "codar"
            | "joycode"
            | "kimi-work"
            | "iflow"
            | "iflow-cli"
            | "dumate"
            | "deepseek-web"
            | "zhipuai"
            | "moonshotai-cn"
            | "minimax-cn"
            | "alibaba-cn"
            | "volcengine"
            | "baidu"
            | "baidu-qianfan"
            | "stepfun-cn"
            | "tencent-tokenhub-cn"
            | "siliconflow-cn"
            | "huawei-maas"
            | "iflytek"
            | "sensenova"
    ) {
        return true;
    }

    let Some(custom) = custom_providers::get(provider_id.trim()) else {
        return false;
    };
    let preset = custom
        .get("presetKey")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let base_url = custom
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    is_domestic_cn_custom_meta(&preset, &base_url)
}

fn is_domestic_cn_custom_meta(preset: &str, base_url: &str) -> bool {
    if matches!(
        preset,
        "beichen"
            | "glm-cn"
            | "minimax-cn"
            | "volcengine-ark"
            | "volcengine-ark-payg"
            | "alicode"
            | "alitp-cn"
            | "dashscope-cn"
            | "xiaomi-tokenplan"
            | "moonshot-cn"
            | "kimi-code"
            | "stepfun-cn"
            | "step-plan-cn"
            | "tencent-tokenhub-cn"
            | "tencent-tokenplan-cn"
            | "siliconflow-cn"
            | "sensenova"
            | "modelscope-api"
            | "xfyun-spark"
            | "huawei-maas"
            | "gitee-ai"
            | "infini-ai"
    ) {
        return true;
    }

    if base_url.is_empty() {
        return false;
    }
    [
        ".bigmodel.cn",
        ".minimaxi.com",
        ".moonshot.cn",
        ".volces.com",
        "dashscope.aliyuncs.com",
        "token-plan.cn-",
        "token-plan-cn.xiaomimimo.com",
        ".lkeap.cloud.tencent.com",
        "tokenhub.tencentmaas.com",
        ".sensenova.cn",
        "api.stepfun.com",
        ".siliconflow.cn",
        "qianfan.baidubce.com",
        "spark-api-open.xf-yun.com",
        "maas-api.cn-",
        "api.kimi.com",
        "api-inference.modelscope.cn",
        "modelarts-maas.com",
        "ai.gitee.com",
        "api.moark.com",
        "cloud.infini-ai.com",
    ]
    .iter()
    .any(|domain| base_url.contains(domain))
}

/// 查找国内人民币官方基准单价。
pub fn lookup(model_id: &str, peak_provider_hint: Option<&str>) -> Option<ModelPrice> {
    let map = table();
    let candidates = candidate_keys(model_id);
    for cand in &candidates {
        if let Some(price) = map.get(cand) {
            let mut resolved = price.clone();
            resolved.currency = "cny".to_string();
            resolved.apply_one_hour_for(model_id);
            if let Some(pid) = peak_provider_hint {
                let peak = peak_kind_for(pid);
                if !peak.is_empty() {
                    resolved.peak = peak.to_string();
                }
            }
            return Some(resolved);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::is_domestic_cn_custom_meta;

    #[test]
    fn domestic_cn_token_plan_presets_and_endpoints_are_recognized() {
        assert!(is_domestic_cn_custom_meta("alitp-cn", ""));
        assert!(is_domestic_cn_custom_meta("tencent-tokenplan-cn", ""));
        assert!(is_domestic_cn_custom_meta(
            "",
            "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1"
        ));
        assert!(is_domestic_cn_custom_meta(
            "",
            "https://tokenhub.tencentmaas.com/plan/v3"
        ));
        assert!(!is_domestic_cn_custom_meta(
            "alitp-intl",
            "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1"
        ));
        assert!(!is_domestic_cn_custom_meta(
            "tencent-tokenhub",
            "https://tokenhub-intl.tencentmaas.com/plan/v3"
        ));
        assert!(is_domestic_cn_custom_meta("volcengine-ark-payg", ""));
        assert!(is_domestic_cn_custom_meta("dashscope-cn", ""));
        assert!(is_domestic_cn_custom_meta("step-plan-cn", ""));
        assert!(is_domestic_cn_custom_meta("kimi-code", ""));
        assert!(is_domestic_cn_custom_meta("modelscope-api", ""));
        assert!(is_domestic_cn_custom_meta("xfyun-spark", ""));
        assert!(is_domestic_cn_custom_meta("huawei-maas", ""));
        assert!(is_domestic_cn_custom_meta("gitee-ai", ""));
        assert!(is_domestic_cn_custom_meta("infini-ai", ""));
        assert!(is_domestic_cn_custom_meta("", "https://api.kimi.com/coding"));
        assert!(is_domestic_cn_custom_meta("", "https://api-inference.modelscope.cn/v1"));
        assert!(is_domestic_cn_custom_meta("", "https://api.modelarts-maas.com/openai/v1"));
        assert!(is_domestic_cn_custom_meta("", "https://ai.gitee.com/v1"));
        assert!(is_domestic_cn_custom_meta("", "https://cloud.infini-ai.com/maas/v1"));
        assert!(!is_domestic_cn_custom_meta("step-plan", "https://api.stepfun.ai/step_plan/v1"));
        assert!(!is_domestic_cn_custom_meta("vertex-ai", "https://aiplatform.googleapis.com/v1/publishers/google"));
        assert!(!is_domestic_cn_custom_meta("vercel-ai", "https://ai-gateway.vercel.sh/v1"));
        assert!(!is_domestic_cn_custom_meta("cloudflare-ai", ""));
    }
}
