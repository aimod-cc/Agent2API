//! 随机整数探针生成器（移植自 `Ikaleio/lm-detector` MIT 开源实现，Copyright (c) 2026 xqy2006）。
//!
//! 每次独立抽取 1..=3 条跨语言（ZH/EN/JA/KO/FR）随机整数生成指令，
//! 要求数量在 292..=332 之间互不重复；支持传入 `used_lengths` 供「补测 1 轮」避免撞号。

use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

const LANG_CODES: [&str; 5] = ["ZH", "EN", "JA", "KO", "FR"];

#[derive(Deserialize)]
struct Language {
    space: String,
    openings: Vec<String>,
    actions: Vec<String>,
    request: String,
    rules: String,
    endings: Vec<String>,
    separators: Vec<String>,
    start: String,
}

#[derive(Deserialize)]
struct Templates {
    languages: Vec<Language>,
}

static TEMPLATES: LazyLock<Vec<Language>> = LazyLock::new(|| {
    serde_json::from_str::<Templates>(include_str!("templates.json"))
        .expect("fingerprint templates.json is valid")
        .languages
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Challenge {
    pub id: String,
    pub expected_count: u64,
    pub lang: String,
    pub prompt: String,
}

fn random_u32() -> Result<u32, String> {
    let mut bytes = [0u8; 4];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("随机数源不可用：{e}"))?;
    Ok(u32::from_le_bytes(bytes))
}

fn random_hex(byte_len: usize) -> Result<String, String> {
    let mut bytes = vec![0u8; byte_len];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("随机数源不可用：{e}"))?;
    let mut out = String::with_capacity(byte_len * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

/// 均匀采样 `[0, length)`，消除取模偏差。
fn random_index(length: usize) -> Result<usize, String> {
    if length == 0 {
        return Err("候选集合为空".to_string());
    }
    let length_u64 = length as u64;
    let limit = (1u64 << 32) / length_u64 * length_u64;
    loop {
        let value = u64::from(random_u32()?);
        if value < limit {
            return Ok((value % length_u64) as usize);
        }
    }
}

fn choose<T>(values: &[T]) -> Result<&T, String> {
    Ok(&values[random_index(values.len())?])
}

/// 生成 1..=3 条独立探针，`used_lengths` 中已用过的数字个数会被优先避开。
pub fn generate_challenges(count: usize, used_lengths: &[u64]) -> Result<Vec<Challenge>, String> {
    if !(1..=3).contains(&count) {
        return Err("探测轮数必须在 1 到 3 之间".to_string());
    }
    let mut available: Vec<u64> = (292..=332)
        .filter(|len| !used_lengths.contains(len))
        .collect();
    if available.len() < count {
        available = (292..=332).collect();
    }
    let mut lengths = Vec::with_capacity(count);
    while lengths.len() < count {
        lengths.push(available.remove(random_index(available.len())?));
    }

    let mut out = Vec::with_capacity(count);
    for (index, length) in lengths.into_iter().enumerate() {
        let lang_idx = random_index(TEMPLATES.len())?;
        let language = &TEMPLATES[lang_idx];
        let lang_code = LANG_CODES
            .get(lang_idx)
            .copied()
            .unwrap_or("EN")
            .to_string();
        let request = language
            .request
            .replacen("{action}", choose(&language.actions)?, 1)
            .replacen("{count}", &length.to_string(), 1);
        let prompt = [
            choose(&language.openings)?.as_str(),
            &request,
            &language.rules,
            choose(&language.endings)?,
            choose(&language.separators)?,
            &language.start,
        ]
        .join(&language.space);
        out.push(Challenge {
            id: format!("probe-{}-{}", index + 1, random_hex(8)?),
            expected_count: length,
            lang: lang_code,
            prompt,
        });
    }
    Ok(out)
}

/// 返回一条确定性的示例探针，供弹窗「查看探针示例」展示。
pub fn sample_probe_prompt() -> String {
    let language = &TEMPLATES[0];
    let request = language
        .request
        .replacen("{action}", &language.actions[0], 1)
        .replacen("{count}", "304", 1);
    [
        language.openings[0].as_str(),
        &request,
        &language.rules,
        &language.endings[0],
        &language.separators[0],
        &language.start,
    ]
    .join(&language.space)
}
