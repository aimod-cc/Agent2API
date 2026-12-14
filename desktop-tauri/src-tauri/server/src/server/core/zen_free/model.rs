//! 免费模型判定与别名映射（v2 车道）。
//!
//! ── 为什么不能看目录里的价格 ─────────────────────────────────
//! 匿名视图的 `cost` 字段对**付费**条目也全是 0，拿它判免费会把整本目录
//! 放进来，然后逐条 401（模型门）。免费判据只有两条（2026-10-02 起）：
//!
//!   1. 裸 ID 以 `-free` 结尾；
//!   2. 裸 ID 是 `big-pickle`（DeepSeek V4.1 Flash 的上游别名）。
//!
//! 别名改写由调用方（提供商记录上的 mappings 或路由层）完成，本模块只回答
//! 「这个最终上游 ID 能不能走免费档」。付费裸 ID 必须在本地拒绝（400），
//! 不能发出去换一条 401 —— 401 不触发 failover，只会把账记到错误的桶上。
//!
//! 权威：oc2api `docs/PROTOCOL_FACTS.md` §7（模型门）与
//! `internal/models/catalog.go`（免费判据）。

/// 免费档唯一可服务的非 `-free` 别名
pub const BIG_PICKLE: &str = "big-pickle";

/// 这个最终上游模型 ID 能否走免费档。
///
/// 大小写不敏感比较后缀（上游目录出现过 `-Free` 拼写的历史记录），但
/// `big-pickle` 逐字比较 —— 它不是一个模式，是一个固定别名。
pub fn is_free_model(upstream_id: &str) -> bool {
    let id = upstream_id.trim();
    if id.is_empty() {
        return false;
    }
    if id.eq_ignore_ascii_case(BIG_PICKLE) {
        return true;
    }
    id.to_ascii_lowercase().ends_with("-free")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_dash_free_and_big_pickle() {
        assert!(is_free_model("deepseek-v4.1-flash-free"));
        assert!(is_free_model("some-model-Free"));
        assert!(is_free_model("big-pickle"));
        assert!(is_free_model("  big-pickle  "));
    }

    #[test]
    fn rejects_paid_and_empty() {
        assert!(!is_free_model("deepseek-v4.1-flash"));
        assert!(!is_free_model("big-pickle-pro"));
        assert!(!is_free_model(""));
        assert!(!is_free_model("free-model")); // 前缀不算
    }
}
