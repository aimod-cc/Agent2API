//! DeepSeek 网页版 DeepSeekHashV1 工作量证明的受控宿主计算。
//! 仅限 deepseek-web 在真实对话调用中使用，避免纯 Wasm 循环耗尽指令燃料。

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use agent2api_provider_protocol as proto;
use base64::Engine;
use serde_json::{json, Value};
use tokio::{sync::Semaphore, time::Instant};
use tokio_util::sync::CancellationToken;

use super::context::Context;

const MAX_DIFFICULTY: u64 = super::pow::MAX_DIFFICULTY;
const MAX_SECONDS: u64 = 20;
const MAX_CONCURRENT_SOLVERS: usize = super::pow::MAX_CONCURRENT_SOLVERS;

struct Challenge {
    path: String,
    target: String,
    expected: [u8; 32],
    difficulty: u64,
    salt: String,
    signature: String,
    expiry: i64,
}

struct Work {
    cancel: CancellationToken,
}

impl Drop for Work {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn http_error(status: u16, code: Option<&str>, message: impl Into<String>) -> proto::WireError {
    proto::WireError::with_code(
        message,
        format!("provider_http:{}", json!({ "status": status, "code": code })),
    )
}

fn parse_challenge(params: &Value) -> Result<Challenge, proto::WireError> {
    let fields = params
        .as_object()
        .filter(|fields| {
            fields.len() == 2 && fields.contains_key("challenge") && fields.contains_key("path")
        })
        .ok_or_else(|| http_error(400, Some("bad_params"), "DeepSeek 验证参数无效"))?;
    let path = fields["path"]
        .as_str()
        .filter(|value| matches!(*value, "/api/v0/chat/completion" | "/api/v0/file/upload_file"))
        .ok_or_else(|| http_error(400, None, "DeepSeek 验证目标路径无效"))?;
    let challenge = &fields["challenge"];
    if !challenge.is_object() {
        return Err(http_error(502, None, "DeepSeek 没有返回有效的验证挑战"));
    }
    if challenge["algorithm"].as_str() != Some("DeepSeekHashV1") {
        return Err(http_error(502, None, "DeepSeek 网页验证算法已变化，请更新插件"));
    }
    let target = challenge["challenge"]
        .as_str()
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| http_error(502, None, "DeepSeek 验证摘要无效"))?;
    let mut expected = [0u8; 32];
    for (index, byte) in expected.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&target[index * 2..index * 2 + 2], 16)
            .map_err(|_| http_error(502, None, "DeepSeek 验证摘要无效"))?;
    }
    let difficulty = challenge["difficulty"]
        .as_u64()
        .filter(|value| *value > 0 && *value <= MAX_DIFFICULTY)
        .ok_or_else(|| http_error(502, None, "DeepSeek 验证难度过高或无效"))?;
    let salt = challenge["salt"]
        .as_str()
        .filter(|value| {
            !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        })
        .ok_or_else(|| http_error(502, None, "DeepSeek 验证盐无效"))?;
    let signature = challenge["signature"]
        .as_str()
        .filter(|value| {
            !value.is_empty() && value.len() <= 8192 && !value.chars().any(char::is_control)
        })
        .ok_or_else(|| http_error(502, None, "DeepSeek 验证签名缺失或无效"))?;
    if challenge
        .get("target_path")
        .is_some_and(|value| value.as_str() != Some(path))
    {
        return Err(http_error(502, None, "DeepSeek 验证挑战不属于本次目标路径"));
    }
    let expiry = challenge["expire_at"]
        .as_i64()
        .filter(|value| *value > 0)
        .ok_or_else(|| http_error(502, None, "DeepSeek 验证缺少有效期"))?;
    Ok(Challenge {
        path: path.to_string(),
        target: target.to_string(),
        expected,
        difficulty,
        salt: salt.to_string(),
        signature: signature.to_string(),
        expiry,
    })
}

/// 在受控阻塞线程池中执行 DeepSeekHashV1 挑战计算并返回 Base64 证明。
pub(super) async fn solve(context: &Context, params: &Value) -> Result<Value, proto::WireError> {
    context.permission("crypto.deepseek-pow.v1")?;
    if context.shared.options.provider != "deepseek-web" {
        return Err(proto::WireError::with_code(
            "DeepSeek 网页验证计算能力不能跨提供商使用",
            "forbidden",
        ));
    }
    let call = context.conversation.as_ref().ok_or_else(|| {
        proto::WireError::with_code("DeepSeek 网页验证计算只能在真实对话调用中执行", "forbidden")
    })?;
    call.validate_context(&context.shared, &context.account)?;

    let challenge = parse_challenge(params)?;
    let deadline = context
        .call_deadline
        .min(Instant::now() + Duration::from_secs(MAX_SECONDS));
    let call_ended = call.ended_token();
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
        let permit = slots.acquire_owned().await.map_err(|_| {
            http_error(
                503,
                Some("deepseek_pow_unavailable"),
                "DeepSeek 网页验证计算队列已关闭",
            )
        })?;
        crate::server::core::blocking::run(move || {
            let _permit = permit;
            calculate(&challenge, deadline, &cancel)
        })
        .await
        .map_err(|_| {
            http_error(
                502,
                Some("deepseek_pow_unavailable"),
                "DeepSeek 网页验证计算任务已中断",
            )
        })?
    };
    let encoded = tokio::select! {
        biased;
        _ = context.shared.cancel.cancelled() => {
            return Err(proto::WireError::with_code("Wasm 插件已关闭", "plugin_unavailable"));
        }
        _ = call_ended.cancelled() => {
            return Err(proto::WireError::with_code("Wasm 对话调用已结束", proto::WireError::ABORTED));
        }
        _ = request_cancel.cancelled() => {
            return Err(proto::WireError::with_code("DeepSeek 网页验证计算已取消", proto::WireError::ABORTED));
        }
        result = tokio::time::timeout_at(deadline, run) => match result {
            Ok(solved) => solved?,
            Err(_) => return Err(http_error(504, Some("deepseek_pow_timeout"), "DeepSeek 网页验证计算超时，未提交对应请求")),
        }
    };
    drop(work);
    call.validate_context(&context.shared, &context.account)?;
    Ok(json!({ "response": encoded }))
}

fn calculate(
    challenge: &Challenge,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<String, proto::WireError> {
    // expire_at 逐字用于挑战前缀；不猜单位，不把它改写成另一时间戳。
    let prefix = format!("{}_{}_", challenge.salt, challenge.expiry);
    match super::pow::solve_keccak256_match(
        &prefix,
        challenge.expected,
        challenge.difficulty,
        deadline,
        cancel,
    ) {
        Ok(answer) => {
            let value = json!({
                "algorithm": "DeepSeekHashV1",
                "challenge": challenge.target,
                "salt": challenge.salt,
                "answer": answer,
                "signature": challenge.signature,
                "target_path": challenge.path,
            });
            Ok(base64::engine::general_purpose::STANDARD.encode(value.to_string()))
        }
        Err(super::pow::PowError::Aborted) => Err(proto::WireError::with_code(
            "DeepSeek 网页验证计算已取消",
            proto::WireError::ABORTED,
        )),
        Err(super::pow::PowError::Timeout) => Err(http_error(
            504,
            Some("deepseek_pow_timeout"),
            "DeepSeek 网页验证计算超时，未提交对应请求",
        )),
        Err(super::pow::PowError::Unsolved | super::pow::PowError::Invalid(_)) => Err(http_error(
            502,
            Some("deepseek_pow_unsolved"),
            "DeepSeek 网页验证没有找到有效答案，未提交对应请求",
        )),
    }
}
