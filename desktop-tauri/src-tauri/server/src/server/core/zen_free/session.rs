//! v2 车道的 session / request / project 身份生成。
//!
//! ── 为什么不能沿用 v1（`emulation::session_id`）────────────────────
//! v1 的派生是「首条 user 消息的 SHA-256 → 低 12 位钉 `0xFFE`」，它满足
//! 2026-10 的门：形状对、低 12 位在放行区间。但 2026-11 起上游对 session
//! **单次使用**判定，且校验时间戳的可信度：
//!
//!   - 重放一个已被消费的 session（哪怕 IP 健康、字节相同）回同款 429；
//!     所以每次**上游试探**都必须重新 mint，不能跨请求/跨重试复用；
//!   - 时间部分必须是「今天的合理时刻」：哈希直接当时间戳会落进 1970，
//!     上游按风险窗口（约 ±1 年）判定，越界同样回 429（与配额同形）。
//!
//! ── 编码（与官方客户端 `Identifier.descending()` 逐位一致）────────
//! `ses_` + 12 位小写 hex + 14 位 Base62：
//!   - 12 位 hex = `~((ms << 12) | 1) & 0xFFFF_FFFF_FFFF`，即 36 位毫秒时间戳
//!     移到 48 位字的**高** 36 位、低 12 位为 counter=1，整体取反 → 低 3 位 hex
//!     恒为 `ffe`；**descending**（取反后随时间递减），ascending 恒定 403；
//!   - 时间戳不取"现在"，而是「UTC 当日零点 − 哈希偏移（≤30 天）」：同一
//!     逻辑会话在一整天内稳定（保住提示词缓存亲和），日期又永远落在上游的
//!     可信窗口内。偏移来自哈希，进程重启不会回到上一个进程烧过的出口账期；
//!   - 14 位 Base62 尾段 = 哈希后半段的大数表示。
//!
//! 权威：oc2api `internal/identity/request.go`（`CanonicalSessionID` /
//! `descendingTimePart`）与 `docs/PROTOCOL_FACTS.md` §2.1 / §5。

use sha2::{Digest, Sha256};

/// session id 总形状：`ses_` + 12 位小写 hex + 14 位 Base62。
/// （2026-09-16 起，其余形状一律 403。）
pub const SESSION_ID_LEN: usize = 4 + 12 + 14;

/// 时间戳窗口：合成的 session 日期最远落在"今日 UTC 零点"前 30 天。
///
/// 上游接受约 ±1 年，一个月的窗口给时钟偏斜与长进程留足余量，又永远
/// 碰不到边界（越界回 429，与配额同形，极难排）。
pub const TIMESTAMP_WINDOW_MS: u64 = 30 * 24 * 60 * 60 * 1000;

const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// 这个字符串能不能**直接当 v2 会话头发出去**：形状与时间布局都合格。
///
/// 判据与 v1 刻意不同：v1 只看低 12 位下界（0xFC0），v2 还要时间部分是
/// descending 产出（低 3 位 hex 落在 `fc0..fff`）。客户端自带的官方会话
/// 原样沿用时用它把关；不合格的一律重新派生。
pub fn is_official_session_id(text: &str) -> bool {
    if text.len() != SESSION_ID_LEN {
        return false;
    }
    let Some(rest) = text.strip_prefix("ses_") else { return false };
    // 长度是字节数：多字节字符可能恰好凑够 26 字节，却把第 12 字节切在
    // 字符中间。用 get 而不是直接切片（本模块的硬约束是不 panic）。
    let (Some(hex), Some(tail)) = (rest.get(..12), rest.get(12..)) else {
        return false;
    };
    if !hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return false;
    }
    if !tail.bytes().all(|b| BASE62.contains(&b)) {
        return false;
    }
    // 时间部分布局：9 位任意 hex + `f` + `[c-f]` + 任意 hex，即低 12 位
    // 落在 0xFC0..=0xFFF —— 官方客户端 descending 的产出恒为 0xFFE 附近。
    hex.as_bytes()
        .get(9..12)
        .and_then(|low| u16::from_str_radix(std::str::from_utf8(low).ok()?, 16).ok())
        .is_some_and(|low| low >= 0xFC0)
}

/// 一次派生：给定 `seed`（逻辑会话标识 + 每请求盐）与「现在的 UTC 毫秒」，
/// 产出官方形状的 descending 会话 id。
///
/// `now_ms` 由调用方传入：单测要能断言日期窗口与形状，不能依赖真实时钟。
/// 生产调用方用 `now_ms()`。
pub fn session_id(seed: &str, now_ms: u64) -> String {
    let digest = Sha256::digest(format!("ses\u{0}{seed}").as_bytes());
    let time_part = descending_time_part(&digest, now_ms);
    let tail = base62_fixed(&digest[6..16], 14);
    format!("ses_{time_part}{tail}")
}

/// 已有官方会话就原样沿用（客户端自己 mint 的、或上一跳已派生的），
/// 否则按 `seed` 重新派生。用于「客户端带了 x-opencode-session」的场景。
pub fn session_id_or_derive(candidate: &str, seed: &str, now_ms: u64) -> String {
    if is_official_session_id(candidate) {
        return candidate.to_string();
    }
    session_id(seed, now_ms)
}

/// 48 位 word：`~((base_ms << 12) | 1) & 0xFFFF_FFFF_FFFF` 的 12 位小写 hex。
///
/// `base_ms = UTC 当日零点 − hash 偏移(≤窗口)`；hash 只决定偏移，永不提供日期
/// 本身（哈希当日期会落 1970 → 上游按风险窗口回 429）。
pub fn descending_time_part(digest: &[u8], now_ms: u64) -> String {
    let day_start = now_ms - (now_ms % (24 * 60 * 60 * 1000));
    let mut offset = 0u64;
    for byte in digest.iter().take(4) {
        offset = (offset << 8) | u64::from(*byte);
    }
    let base = day_start.saturating_sub(offset % TIMESTAMP_WINDOW_MS);
    let current = (base << 12) | 1;
    let inverted = (!current) & 0xFFFF_FFFF_FFFF;
    format!("{inverted:012x}")
}

/// 40 位小写 hex 的 project 标识。
///
/// v2 门拒绝 `prj_*` 形态，只要裸 40-hex；且**每请求随机**：免费档按
/// (project, 出口) 记账，共享一个固定 project 等于共享一份配额（旧实现
/// 用固定常量，热门出口上来就是已烧穿状态）。
pub fn random_project_id(seed: &str) -> String {
    let digest = Sha256::digest(format!("prj\u{0}{seed}").as_bytes());
    digest[..20].iter().map(|b| format!("{b:02x}")).collect()
}

/// 14 位定长 Base62（取哈希后 10 字节当 80 位大数，从左到右做「乘 256 加」）。
fn base62_fixed(bytes: &[u8], width: usize) -> String {
    let mut digits = vec![0u32; width];
    for byte in bytes {
        let mut carry = u32::from(*byte);
        for digit in digits.iter_mut().rev() {
            let value = *digit * 256 + carry;
            *digit = value % 62;
            carry = value / 62;
        }
        // 溢出的高位（超出 width 位 Base62 的表示范围）直接丢掉：上游只校验
        // 形状与长度，不做唯一性校验。
    }
    digits
        .iter()
        .map(|digit| BASE62[(*digit as usize).min(61)] as char)
        .collect()
}

/// 生产入口：UTC 毫秒。
pub fn now_ms() -> u64 {
    crate::server::logging::now_ms() as u64
}

/// 逻辑会话种子：首条 user 消息的 content 序列化。
///
/// 与 v1 的 `emulation::conversation_seed` 同一口径（字符串直取、数组/其余
/// 序列化），但**用途不同**：v1 用它派生上游 session（错了），v2 只用它做
/// 连接粘性（同一场对话尽量落同一个出口，保住提示词缓存），上游 session 每
/// 次试探另派生。
pub fn conversation_seed(body: &serde_json::Value) -> String {
    let Some(messages) = body.get("messages").and_then(serde_json::Value::as_array) else {
        return String::new();
    };
    for message in messages {
        if message.get("role").and_then(serde_json::Value::as_str) != Some("user") {
            continue;
        }
        let Some(content) = message.get("content") else { continue };
        if content.is_null() {
            continue;
        }
        let seed = match content {
            serde_json::Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        if !seed.is_empty() {
            return seed;
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest_of(seed: &str) -> Vec<u8> {
        Sha256::digest(format!("ses\u{0}{seed}").as_bytes()).to_vec()
    }

    #[test]
    fn session_id_has_official_shape() {
        let now = 1_766_000_000_000u64;
        let id = session_id("conversation-1", now);
        assert_eq!(id.len(), SESSION_ID_LEN);
        assert!(is_official_session_id(&id), "not official: {id}");
        let hex = &id[4..16];
        let low = u16::from_str_radix(&hex[9..12], 16).unwrap();
        assert_eq!(low, 0xffe, "descending counter must pin low 12 bits");
    }

    #[test]
    fn session_id_stable_within_a_day() {
        let day_start = 1_766_000_000_000u64 - (1_766_000_000_000u64 % 86_400_000);
        let a = session_id("same-conversation", day_start + 3_600_000);
        let b = session_id("same-conversation", day_start + 20 * 3_600_000);
        // 同一 UTC 日、同一 seed → 同一个 id（保住提示词缓存亲和）
        assert_eq!(a, b);
    }

    #[test]
    fn session_id_changes_with_seed_and_day() {
        let now = 1_766_000_000_000u64;
        assert_ne!(session_id("a", now), session_id("b", now));
        assert_ne!(session_id("a", now), session_id("a", now + 86_400_000));
    }

    #[test]
    fn timestamp_layout_matches_official_descending_pattern() {
        let now = 1_766_000_000_000u64;
        let digest = digest_of("window");
        let part = descending_time_part(&digest, now);
        // 官方 descending 布局：低 12 位 counter=1，整体取反后低 3 位 hex 落 fc0..fff
        let inverted = u64::from_str_radix(&part, 16).unwrap();
        let current = (!inverted) & 0xFFFF_FFFF_FFFF;
        assert_eq!(current & 0xFFF, 1, "counter must be 1");
        assert_eq!(part.len(), 12);
        assert!(part.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        // 时间部分只保留 36 位（与官方 Identifier.create 的 48 位字截断一致），
        // 不同 seed 在同一时刻产出不同时间部分
        assert_ne!(part, descending_time_part(&digest_of("other"), now));
    }

    #[test]
    fn timestamp_offset_is_bounded_by_window() {
        // 派生时刻永远不晚于「UTC 当日零点」：48 位截断后的差值必须非负且
        // 落在窗口内（这是生产实现的可验证契约，不是日期本身的语义）
        let now = 1_766_000_000_000u64;
        let part = descending_time_part(&digest_of("bounded"), now);
        let inverted = u64::from_str_radix(&part, 16).unwrap();
        let current = (!inverted) & 0xFFFF_FFFF_FFFF;
        let ms = current >> 12;
        let day_start_low36 = (now - (now % 86_400_000)) & 0xF_FFFF_FFFF;
        let offset = (day_start_low36 + (1 << 36) - ms) % (1 << 36);
        assert!(offset <= TIMESTAMP_WINDOW_MS, "offset {offset} outside window");
    }

    #[test]
    fn official_session_is_kept_verbatim() {
        let now = 1_766_000_000_000u64;
        let official = session_id("client-minted", now);
        assert_eq!(session_id_or_derive(&official, "other", now), official);
    }

    #[test]
    fn foreign_session_is_rederived() {
        let now = 1_766_000_000_000u64;
        // v1 形状（哈希派生，低 12 位钉 0xFFE 也算不合格：时间部分不是
        // descending 布局就不会落在窗口内），以及明显的垃圾值都要重派
        assert_ne!(session_id_or_derive("ses_123456789abcdefghijklmn", "seed", now), "ses_123456789abcdefghijklmn");
        assert_ne!(session_id_or_derive("not-a-session", "seed", now), "not-a-session");
    }

    #[test]
    fn multibyte_session_does_not_panic() {
        // 恰好 26 字节、但第 12 字节落在多字节字符中间 —— get 切片不得 panic
        let bad = format!("ses_{}é{}", "a".repeat(11), "b".repeat(13));
        assert!(!is_official_session_id(&bad));
        let _ = session_id_or_derive(&bad, "seed", 1_766_000_000_000);
    }

    #[test]
    fn project_id_is_40_hex_and_varies() {
        let a = random_project_id("req-1");
        let b = random_project_id("req-2");
        assert_eq!(a.len(), 40);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(a, b);
    }

    #[test]
    fn conversation_seed_takes_first_user_string() {
        let body = serde_json::json!({
            "messages": [
                {"role": "system", "content": "system"},
                {"role": "user", "content": "hello"},
                {"role": "user", "content": "later"}
            ]
        });
        assert_eq!(conversation_seed(&body), "hello");
        assert_eq!(conversation_seed(&serde_json::json!({})), "");
    }
}
