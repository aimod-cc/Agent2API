//! 通用受控防机器人算力服务（`crypto.pow.v1` / `crypto.pow.solve`）。
//! 不绑定任何特定提供商或调用场景，统一受全局并发、耗时、难度与哈希总量预算约束。

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use agent2api_provider_protocol as proto;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::{sync::Semaphore, time::Instant};
use tokio_util::sync::CancellationToken;

use super::context::Context;

pub const CAPABILITY: &str = "crypto.pow.v1";
pub const METHOD: &str = "crypto.pow.solve";

pub(super) const MAX_CONCURRENT_SOLVERS: usize = 4;
pub(super) const MAX_SECONDS: u64 = 60;
pub(super) const MAX_HASHES: usize = 8_000_000;
pub(super) const MAX_DIFFICULTY: u64 = 2_000_000;
const MAX_ITEMS: usize = 100;
const MAX_PREFIX_LEN: usize = 512;
const MAX_CAP_SIZE: usize = 64;
const MAX_CAP_DIFFICULTY: usize = 4;
const MAX_HEX_PREFIX_LEN: usize = 8;
const MAX_NONCE_PER_ITEM: u64 = 4_000_000;
const CHECK_INTERVAL: u64 = 1024;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PowError {
    Aborted,
    Timeout,
    Unsolved,
    Invalid(&'static str),
}

struct Work {
    cancel: CancellationToken,
}

impl Drop for Work {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

enum Task {
    CapSha256 {
        token: String,
        count: u64,
        size: usize,
        difficulty: usize,
    },
    Sha256Prefix {
        items: Vec<PrefixItem>,
    },
    Keccak256Match {
        prefix: String,
        expected: [u8; 32],
        max_answer: u64,
    },
}

struct PrefixItem {
    prefix: String,
    target_nibbles: Vec<u8>,
    max_nonce: u64,
}

pub(crate) fn contract() -> Value {
    json!({
        "capability": CAPABILITY,
        "method": METHOD,
        "algorithms": ["cap_sha256", "sha256_prefix", "keccak256_match", "deepseek_hash_v1"],
        "limits": {
            "maxConcurrent": MAX_CONCURRENT_SOLVERS,
            "maxSeconds": MAX_SECONDS,
            "maxHashes": MAX_HASHES,
            "maxDifficulty": MAX_DIFFICULTY,
            "maxItems": MAX_ITEMS,
            "maxPrefixBytes": MAX_PREFIX_LEN,
            "maxHexPrefixNibbles": MAX_HEX_PREFIX_LEN,
            "maxNoncePerItem": MAX_NONCE_PER_ITEM
        }
    })
}

fn bad_params(message: &'static str) -> proto::WireError {
    proto::WireError::with_code(message, "bad_params")
}

fn decode_hex_32(hex: &str) -> Result<[u8; 32], proto::WireError> {
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(bad_params("expected_hex 必须是 64 位十六进制摘要"));
    }
    let mut out = [0u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)
            .map_err(|_| bad_params("expected_hex 解析失败"))?;
    }
    Ok(out)
}

fn parse_nibbles(hex: &str) -> Result<Vec<u8>, proto::WireError> {
    if hex.is_empty() || hex.len() > MAX_HEX_PREFIX_LEN {
        return Err(bad_params("target_hex 长度必须在 1–8 之间"));
    }
    let mut nibbles = Vec::with_capacity(hex.len());
    for byte in hex.bytes() {
        let value = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return Err(bad_params("target_hex 只能包含十六进制字符")),
        };
        nibbles.push(value);
    }
    Ok(nibbles)
}

fn parse_task(params: &Value) -> Result<(Task, Option<i64>), proto::WireError> {
    let fields = params
        .as_object()
        .ok_or_else(|| bad_params("算力参数必须是 JSON 对象"))?;
    let algorithm = fields
        .get("algorithm")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_params("缺少 algorithm 字段"))?;
    let expires = match fields.get("expires") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_i64()
                .ok_or_else(|| bad_params("expires 必须是毫秒时间戳整数"))?,
        ),
    };
    match algorithm {
        "cap_sha256" => {
            let token = fields
                .get("token")
                .and_then(Value::as_str)
                .filter(|v| {
                    !v.is_empty() && v.len() <= 256 && v.bytes().all(|b| b.is_ascii_hexdigit())
                })
                .ok_or_else(|| bad_params("cap_sha256 token 无效"))?
                .to_string();
            let nested = fields.get("challenge").and_then(Value::as_object);
            let read_u64 = |key: &str| {
                fields
                    .get(key)
                    .or_else(|| nested.and_then(|map| map.get(key)))
                    .and_then(Value::as_u64)
            };
            let count = read_u64("c")
                .filter(|v| (1..=MAX_ITEMS as u64).contains(v))
                .ok_or_else(|| bad_params("cap_sha256 挑战数量 c 必须在 1–100 之间"))?;
            let size = read_u64("s")
                .filter(|v| (1..=MAX_CAP_SIZE as u64).contains(v))
                .ok_or_else(|| bad_params("cap_sha256 盐长度 s 必须在 1–64 之间"))?
                as usize;
            let difficulty = read_u64("d")
                .filter(|v| (1..=MAX_CAP_DIFFICULTY as u64).contains(v))
                .ok_or_else(|| bad_params("cap_sha256 难度 d 必须在 1–4 之间"))?
                as usize;
            Ok((
                Task::CapSha256 {
                    token,
                    count,
                    size,
                    difficulty,
                },
                expires,
            ))
        }
        "sha256_prefix" => {
            let raw_items = fields
                .get("items")
                .and_then(Value::as_array)
                .filter(|items| !items.is_empty() && items.len() <= MAX_ITEMS)
                .ok_or_else(|| bad_params("sha256_prefix items 数量必须在 1–100 之间"))?;
            let mut items = Vec::with_capacity(raw_items.len());
            for item in raw_items {
                let prefix = item["prefix"]
                    .as_str()
                    .filter(|v| v.len() <= MAX_PREFIX_LEN && !v.chars().any(char::is_control))
                    .ok_or_else(|| bad_params("sha256_prefix item.prefix 无效或过长"))?
                    .to_string();
                let target_nibbles = parse_nibbles(
                    item["target_hex"]
                        .as_str()
                        .ok_or_else(|| bad_params("sha256_prefix item.target_hex 缺失"))?,
                )?;
                let max_nonce = match item.get("max_nonce") {
                    None | Some(Value::Null) => MAX_NONCE_PER_ITEM,
                    Some(value) => value
                        .as_u64()
                        .filter(|v| (1..=MAX_NONCE_PER_ITEM).contains(v))
                        .ok_or_else(|| bad_params("sha256_prefix item.max_nonce 超出范围"))?,
                };
                items.push(PrefixItem {
                    prefix,
                    target_nibbles,
                    max_nonce,
                });
            }
            Ok((Task::Sha256Prefix { items }, expires))
        }
        "keccak256_match" | "deepseek_hash_v1" => {
            let prefix = fields
                .get("prefix")
                .and_then(Value::as_str)
                .filter(|v| v.len() <= MAX_PREFIX_LEN && !v.chars().any(char::is_control))
                .ok_or_else(|| bad_params("keccak256_match prefix 无效或过长"))?
                .to_string();
            let expected = decode_hex_32(
                fields
                    .get("expected_hex")
                    .and_then(Value::as_str)
                    .ok_or_else(|| bad_params("缺少 expected_hex 字段"))?,
            )?;
            let max_answer = fields
                .get("max_answer")
                .and_then(Value::as_u64)
                .filter(|v| (1..=MAX_DIFFICULTY).contains(v))
                .ok_or_else(|| bad_params("max_answer 必须在 1–2000000 之间"))?;
            Ok((
                Task::Keccak256Match {
                    prefix,
                    expected,
                    max_answer,
                },
                expires,
            ))
        }
        _ => Err(bad_params("不支持的算力算法")),
    }
}

pub(super) async fn solve(context: &Context, params: &Value) -> Result<Value, proto::WireError> {
    context.permission(CAPABILITY)?;
    let (task, expires) = parse_task(params)?;
    let mut deadline = context
        .call_deadline
        .min(Instant::now() + Duration::from_secs(MAX_SECONDS));
    if let Some(exp_ms) = expires {
        let now = crate::server::logging::now_ms();
        let lifetime = exp_ms
            .checked_sub(now)
            .filter(|ms| (1..=600_000).contains(ms))
            .ok_or_else(|| proto::WireError::with_code("算力挑战已过期或有效期无效", "pow_expired"))?;
        deadline = deadline.min(Instant::now() + Duration::from_millis(lifetime as u64));
    }

    let call_ended = context.conversation.as_ref().map(|call| call.ended_token());
    let request_cancel = context
        .sink
        .as_ref()
        .map(|sink| sink.cancel.clone())
        .unwrap_or_else(|| context.shared.cancel.child_token());

    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let slots = SLOTS
        .get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_SOLVERS)))
        .clone();
    let work = Work {
        cancel: context.shared.cancel.child_token(),
    };
    let cancel = work.cancel.clone();

    let run = async move {
        let permit = slots
            .acquire_owned()
            .await
            .map_err(|_| proto::WireError::with_code("算力计算队列已关闭", "pow_unavailable"))?;
        let inner = crate::server::core::blocking::run(move || {
            let _permit = permit;
            match task {
                Task::CapSha256 {
                    token,
                    count,
                    size,
                    difficulty,
                } => solve_cap_sha256(&token, count, size, difficulty, deadline, &cancel)
                    .map(|solutions| json!({ "solutions": solutions })),
                Task::Sha256Prefix { items } => solve_sha256_prefix(&items, deadline, &cancel)
                    .map(|solutions| json!({ "solutions": solutions })),
                Task::Keccak256Match {
                    prefix,
                    expected,
                    max_answer,
                } => solve_keccak256_match(&prefix, expected, max_answer, deadline, &cancel)
                    .map(|answer| json!({ "answer": answer })),
            }
        })
        .await
        .map_err(|_| proto::WireError::with_code("算力计算任务已中断", "pow_unavailable"))?;
        inner.map_err(|err| match err {
            PowError::Aborted => proto::WireError::with_code("算力计算已取消", proto::WireError::ABORTED),
            PowError::Timeout => proto::WireError::with_code("算力计算超时", "pow_timeout"),
            PowError::Unsolved => proto::WireError::with_code("在预算范围内未找到有效解", "pow_unsolved"),
            PowError::Invalid(msg) => proto::WireError::with_code(msg, "bad_params"),
        })
    };

    let result = tokio::select! {
        biased;
        _ = context.shared.cancel.cancelled() => {
            return Err(proto::WireError::with_code("Wasm 插件已关闭", "plugin_unavailable"));
        }
        _ = async {
            match call_ended {
                Some(token) => token.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        } => {
            return Err(proto::WireError::with_code("调用已结束，算力计算已取消", proto::WireError::ABORTED));
        }
        _ = request_cancel.cancelled() => {
            return Err(proto::WireError::with_code("算力计算已取消", proto::WireError::ABORTED));
        }
        res = tokio::time::timeout_at(deadline, run) => match res {
            Ok(inner) => inner,
            Err(_) => return Err(proto::WireError::with_code("算力计算超时", "pow_timeout")),
        }
    };
    drop(work);
    result
}

#[inline]
fn check_budget(cancel: &CancellationToken, deadline: Instant) -> Result<(), PowError> {
    if cancel.is_cancelled() {
        return Err(PowError::Aborted);
    }
    if Instant::now() >= deadline {
        return Err(PowError::Timeout);
    }
    Ok(())
}

#[inline]
fn decimal(mut value: u64, output: &mut Vec<u8>) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    output.extend_from_slice(&digits[at..]);
}

#[inline]
fn prng(seed: &str, size: usize) -> String {
    let mut state = 2_166_136_261u32;
    for byte in seed.bytes() {
        state = (state ^ byte as u32).wrapping_mul(16_777_619);
    }
    let mut output = String::new();
    while output.len() < size {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        output.push_str(&format!("{state:08x}"));
    }
    output.truncate(size);
    output
}

pub(super) fn solve_cap_sha256(
    token: &str,
    count: u64,
    size: usize,
    difficulty: usize,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<Vec<u64>, PowError> {
    if count == 0 || count > MAX_ITEMS as u64 || size == 0 || size > MAX_CAP_SIZE || difficulty == 0 || difficulty > MAX_CAP_DIFFICULTY {
        return Err(PowError::Invalid("cap_sha256 参数超出允许范围"));
    }
    let mut items = Vec::with_capacity(count as usize);
    for index in 1..=count {
        let seed = format!("{token}{index}");
        let prefix = prng(&seed, size);
        let target_nibbles = prng(&format!("{seed}d"), difficulty)
            .bytes()
            .map(|byte| match byte {
                b'0'..=b'9' => byte - b'0',
                _ => byte - b'a' + 10,
            })
            .collect();
        items.push(PrefixItem {
            prefix,
            target_nibbles,
            max_nonce: MAX_NONCE_PER_ITEM,
        });
    }
    solve_sha256_prefix(&items, deadline, cancel)
}

fn solve_sha256_prefix(
    items: &[PrefixItem],
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<Vec<u64>, PowError> {
    let mut solutions = Vec::with_capacity(items.len());
    let mut hashes = 0usize;
    let mut nonce_buf = Vec::with_capacity(20);
    for item in items {
        let mut base = Sha256::new();
        base.update(item.prefix.as_bytes());
        let mut found = None;
        for nonce in 0..item.max_nonce {
            hashes += 1;
            if hashes > MAX_HASHES {
                return Err(PowError::Unsolved);
            }
            if hashes % 4096 == 1 {
                check_budget(cancel, deadline)?;
            }
            nonce_buf.clear();
            decimal(nonce, &mut nonce_buf);
            let mut hasher = base.clone();
            hasher.update(&nonce_buf);
            let digest = hasher.finalize();
            if item.target_nibbles.iter().enumerate().all(|(idx, expected)| {
                let actual = if idx % 2 == 0 {
                    digest[idx / 2] >> 4
                } else {
                    digest[idx / 2] & 15
                };
                actual == *expected
            }) {
                found = Some(nonce);
                break;
            }
        }
        solutions.push(found.ok_or(PowError::Unsolved)?);
    }
    check_budget(cancel, deadline)?;
    Ok(solutions)
}

pub(super) fn solve_keccak256_match(
    prefix: &str,
    expected: [u8; 32],
    max_answer: u64,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<u64, PowError> {
    if max_answer == 0 || max_answer > MAX_DIFFICULTY {
        return Err(PowError::Invalid("max_answer 超出允许范围"));
    }
    let mut candidate = Vec::with_capacity(prefix.len() + 20);
    candidate.extend_from_slice(prefix.as_bytes());
    for answer in 0..=max_answer {
        if answer % CHECK_INTERVAL == 0 {
            check_budget(cancel, deadline)?;
        }
        candidate.truncate(prefix.len());
        decimal(answer, &mut candidate);
        if keccak23_hash(&candidate) == expected {
            check_budget(cancel, deadline)?;
            return Ok(answer);
        }
    }
    Err(PowError::Unsolved)
}

const ROUND: [u64; 24] = [
    0x1,
    0x8082,
    0x800000000000808a,
    0x8000000080008000,
    0x808b,
    0x80000001,
    0x8000000080008081,
    0x8000000000008009,
    0x8a,
    0x88,
    0x80008009,
    0x8000000a,
    0x8000808b,
    0x800000000000008b,
    0x8000000000008089,
    0x8000000000008003,
    0x8000000000008002,
    0x8000000000000080,
    0x800a,
    0x800000008000000a,
    0x8000000080008081,
    0x8000000000008080,
    0x80000001,
    0x8000000080008008,
];

const ROTATION: [[u32; 5]; 5] = [
    [0, 36, 3, 41, 18],
    [1, 44, 10, 45, 2],
    [62, 6, 43, 15, 61],
    [28, 55, 25, 21, 56],
    [27, 20, 39, 8, 14],
];

// DeepSeekHashV1 兼容的 23 轮 Keccak-256（跳过第 0 轮常量，填充字节 0x06）。
fn permutation(state: &mut [u64; 25]) {
    for round in &ROUND[1..] {
        let mut c = [0u64; 5];
        for x in 0..5 {
            for y in 0..5 {
                c[x] ^= state[x + 5 * y];
            }
        }
        for x in 0..5 {
            let d = c[(x + 4) % 5] ^ c[(x + 1) % 5].rotate_left(1);
            for y in 0..5 {
                state[x + 5 * y] ^= d;
            }
        }
        let mut b = [0u64; 25];
        for x in 0..5 {
            for y in 0..5 {
                b[y + 5 * ((2 * x + 3 * y) % 5)] = state[x + 5 * y].rotate_left(ROTATION[x][y]);
            }
        }
        for x in 0..5 {
            for y in 0..5 {
                state[x + 5 * y] =
                    b[x + 5 * y] ^ ((!b[(x + 1) % 5 + 5 * y]) & b[(x + 2) % 5 + 5 * y]);
            }
        }
        state[0] ^= round;
    }
}

fn absorb(state: &mut [u64; 25], block: &[u8]) {
    for (index, lane) in block.chunks_exact(8).enumerate() {
        let mut value = [0u8; 8];
        value.copy_from_slice(lane);
        state[index] ^= u64::from_le_bytes(value);
    }
    permutation(state);
}

fn keccak23_hash(data: &[u8]) -> [u8; 32] {
    const RATE: usize = 136;
    let mut state = [0u64; 25];
    let mut blocks = data.chunks_exact(RATE);
    for block in &mut blocks {
        absorb(&mut state, block);
    }
    let rest = blocks.remainder();
    let mut last = [0u8; RATE];
    last[..rest.len()].copy_from_slice(rest);
    last[rest.len()] = 0x06;
    last[RATE - 1] ^= 0x80;
    absorb(&mut state, &last);
    let mut output = [0u8; 32];
    for (index, lane) in output.chunks_exact_mut(8).enumerate() {
        lane.copy_from_slice(&state[index].to_le_bytes());
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_encode(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn solves_cap_sha256_and_verifies_digest() {
        let cancel = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        let token = "abcdef0123456789";
        let sols = solve_cap_sha256(token, 2, 16, 2, deadline, &cancel).expect("should solve");
        assert_eq!(sols.len(), 2);
        for (idx, nonce) in sols.iter().enumerate() {
            let seed = format!("{token}{}", idx + 1);
            let salt = prng(&seed, 16);
            let target = prng(&format!("{seed}d"), 2);
            let digest = hex_encode(&Sha256::digest(format!("{salt}{nonce}").as_bytes()));
            assert!(digest.starts_with(&target), "{digest} should start with {target}");
        }
    }

    #[test]
    fn solves_sha256_prefix_batch() {
        let cancel = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        let prefix = "test-prefix:";
        let expected_nonce = 42u64;
        let full = hex_encode(&Sha256::digest(format!("{prefix}{expected_nonce}").as_bytes()));
        let target_hex = &full[..3];
        let (task, _) = parse_task(&json!({
            "algorithm": "sha256_prefix",
            "items": [{ "prefix": prefix, "target_hex": target_hex, "max_nonce": 1000 }]
        }))
        .expect("parse valid task");
        let Task::Sha256Prefix { items } = task else { unreachable!() };
        let sols = solve_sha256_prefix(&items, deadline, &cancel).expect("solve");
        let digest = hex_encode(&Sha256::digest(format!("{prefix}{}", sols[0]).as_bytes()));
        assert!(digest.starts_with(target_hex));
    }

    #[test]
    fn solves_keccak256_match_and_alias() {
        let cancel = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        let prefix = "salt_1700000000_";
        let expected_hash = keccak23_hash(format!("{prefix}123").as_bytes());
        let expected_hex = hex_encode(&expected_hash);
        let (task, _) = parse_task(&json!({
            "algorithm": "deepseek_hash_v1",
            "prefix": prefix,
            "expected_hex": expected_hex,
            "max_answer": 500
        }))
        .expect("parse alias");
        let Task::Keccak256Match { prefix, expected, max_answer } = task else { unreachable!() };
        let answer = solve_keccak256_match(&prefix, expected, max_answer, deadline, &cancel).expect("solve");
        assert_eq!(answer, 123);
    }

    #[test]
    fn rejects_invalid_bounds_and_respects_cancellation() {
        assert!(parse_task(&json!({ "algorithm": "unknown" })).is_err());
        assert!(parse_task(&json!({ "algorithm": "cap_sha256", "token": "aa", "c": 1, "s": 16, "d": 5 })).is_err());
        assert!(parse_task(&json!({ "algorithm": "sha256_prefix", "items": [] })).is_err());
        assert!(parse_task(&json!({
            "algorithm": "keccak256_match",
            "prefix": "a_",
            "expected_hex": "00".repeat(32),
            "max_answer": MAX_DIFFICULTY + 1
        }))
        .is_err());

        let cancel = CancellationToken::new();
        cancel.cancel();
        let deadline = Instant::now() + Duration::from_secs(10);
        assert_eq!(
            solve_keccak256_match("a_", [0u8; 32], 100, deadline, &cancel),
            Err(PowError::Aborted)
        );
    }
}
