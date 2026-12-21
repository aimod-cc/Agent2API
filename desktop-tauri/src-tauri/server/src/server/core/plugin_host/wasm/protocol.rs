//! 只做协议转换，不发网络请求；句柄和输入缓冲均归当前 Wasm 调用所有。

use agent2api_provider_protocol as proto;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::context::Context;
use super::super::script;

pub(super) const MAX_CONVERTERS: usize = 8;
pub(super) const MAX_CHUNK_BYTES: usize = 64 * 1024;
/// 流式协议转换单次分片输出上限（`protocol.push`）；`protocol.request` 改按当前插件消息通道上限约束。
pub(super) const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;
const MAX_EVENT_BYTES: usize = 1024 * 1024;
/// 宿主向 Wasm 回包时会包裹一层 `{"result":...}`；校验 `protocol.request` 尺寸时预留这层信封字节，
/// 避免转换结果刚过校验却在回包写回阶段撞上 `message_limit()`。
const REPLY_ENVELOPE_BYTES: usize = r#"{"result":}"#.len();

fn bad_params(message: &str) -> proto::WireError {
    proto::WireError::with_code(message, "bad_params")
}

fn limited(message: &str) -> proto::WireError {
    proto::WireError::with_code(message, "plugin_resource_limit")
}

fn fields(params: &Value, required: &[&str], optional: &[&str]) -> Result<(), proto::WireError> {
    let object = params.as_object().ok_or_else(|| bad_params("协议转换参数必须是对象"))?;
    if required.iter().any(|key| !object.contains_key(*key))
        || object.keys().any(|key| !required.contains(&key.as_str()) && !optional.contains(&key.as_str())) {
        return Err(bad_params("协议转换缺少参数或包含未声明字段"));
    }
    Ok(())
}

fn text<'a>(params: &'a Value, key: &str, max: usize) -> Result<&'a str, proto::WireError> {
    params[key].as_str().filter(|value| value.len() <= max && !value.chars().any(char::is_control))
        .ok_or_else(|| bad_params("协议转换文本字段无效或超过长度限制"))
}

fn protocol(params: &Value, streaming: bool) -> Result<&str, proto::WireError> {
    let value = text(params, "protocol", 32)?;
    if !matches!(value, "chat" | "anthropic" | "responses") && !(streaming && value == "gemini") {
        return Err(proto::WireError::with_code("不支持指定的协议转换", proto::WireError::UNSUPPORTED));
    }
    Ok(value)
}

fn request_oversize(bytes: usize, channel_limit: usize, legacy: bool, is_conversation: bool) -> proto::WireError {
    let mib = 1024.0 * 1024.0;
    let size_mib = bytes as f64 / mib;
    let limit_mib = channel_limit as f64 / mib;
    let message = if legacy {
        let hint = if is_conversation { "，或新建会话、减少图片后重试" } else { "" };
        format!("协议转换请求或结果约 {size_mib:.1} MiB，超过当前插件版本的协议转换上限 {limit_mib:.0} MiB；请更新插件后重试{hint}")
    } else {
        let hint = if is_conversation { "；请新建会话或减少图片后重试" } else { "" };
        format!("协议转换请求或结果约 {size_mib:.1} MiB，超过协议转换上限 {limit_mib:.0} MiB{hint}")
    };
    proto::WireError::with_code(message, "plugin_request_too_large")
}

pub(super) struct Conversion {
    id: String,
    line: Vec<u8>,
    event_bytes: usize,
    total_bytes: usize,
}

impl Conversion {
    fn check_line(&self) -> Result<(), proto::WireError> {
        let line = std::str::from_utf8(&self.line).map_err(|_| bad_params("协议转换输入不是有效 UTF-8"))?;
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(data) = line.strip_prefix("data:").map(str::trim) {
            if !data.is_empty() && data != "[DONE]" {
                let value: Value = serde_json::from_str(data).map_err(|_| bad_params("协议转换收到无效的 JSON 事件"))?;
                if !value.is_object() { return Err(bad_params("协议转换事件必须是 JSON 对象")); }
            }
        }
        Ok(())
    }

    fn observe(&mut self, bytes: &[u8], finish: bool) -> Result<(), proto::WireError> {
        self.total_bytes = self.total_bytes.saturating_add(bytes.len());
        if self.total_bytes > MAX_STREAM_BYTES { return Err(limited("单个协议转换流输入超过 64 MiB 限制")); }
        for &byte in bytes {
            self.event_bytes = self.event_bytes.saturating_add(1);
            if self.event_bytes > MAX_EVENT_BYTES { return Err(limited("协议转换单个事件超过 1 MiB 限制")); }
            if byte == b'\n' {
                self.check_line()?;
                if self.line.is_empty() || self.line == b"\r" { self.event_bytes = 0; }
                self.line.clear();
            } else {
                self.line.push(byte);
            }
        }
        if finish && !self.line.is_empty() { self.check_line()?; self.line.clear(); }
        Ok(())
    }
}

impl Drop for Conversion {
    fn drop(&mut self) { script::close_stream(&json!({ "id": self.id })); }
}

impl Context {
    fn check_request_size(&self, value: &Value) -> Result<(), proto::WireError> {
        let bytes = serde_json::to_vec(value).map_err(|_| bad_params("协议转换内容无法序列化"))?;
        let channel_limit = self.message_limit();
        let max_bytes = channel_limit.saturating_sub(REPLY_ENVELOPE_BYTES);
        if bytes.len() > max_bytes {
            let legacy = self.verification.is_none() && self.message_limit_legacy;
            return Err(request_oversize(bytes.len(), channel_limit, legacy, self.conversation.is_some()));
        }
        Ok(())
    }

    pub(super) fn protocol(&mut self, method: &str, params: &Value) -> Result<Value, proto::WireError> {
        self.permission("protocol.convert.v1")?;
        match method {
            "protocol.request" => {
                fields(params, &["protocol", "body", "model"], &[])?;
                let target_protocol = protocol(params, false)?.to_string();
                text(params, "model", 512)?;
                let body = &params["body"];
                if !body.is_object() || ["messages", "tools"].iter().any(|key|
                    body.get(*key).is_some_and(|value| value.as_array().is_none_or(|items| items.iter().any(|item| !item.is_object())))) {
                    return Err(bad_params("协议转换请求体必须是对象，消息和工具必须是对象数组"));
                }
                self.check_request_size(body)?;
                let result = script::convert_request(params)
                    .map_err(|_| bad_params("请求协议转换失败，请检查消息与工具格式"))?;
                if !result.is_object() { return Err(super::error("请求协议转换未返回对象")); }
                self.check_request_size(&result)?;
                self.note_upstream_protocol(&target_protocol, true);
                Ok(result)
            }
            "protocol.open" => {
                fields(params, &["protocol", "model"], &["session"])?;
                let protocol = protocol(params, true)?.to_string();
                let model = text(params, "model", 512)?;
                let session = if params.get("session").is_some() { text(params, "session", 1024)? } else { self.session.as_str() };
                if self.converters.len() >= MAX_CONVERTERS {
                    return Err(limited("单次调用协议转换器超过 8 个"));
                }
                // Gemini 核心转换器会记工具签名；不能把插件提供的会话串当跨账号全局键。
                let session = if protocol == "gemini" && !session.is_empty() {
                    let mut digest = Sha256::new();
                    for part in [self.shared.options.provider.as_str(), self.account.as_str(), self.identity.as_str(), session] {
                        digest.update((part.len() as u64).to_le_bytes());
                        digest.update(part.as_bytes());
                    }
                    format!("wasm:{:x}", digest.finalize())
                } else { String::new() };
                let id = format!("wasm-{}", crate::server::core::protocol::random_id("convert"));
                let value = script::open_stream(&json!({ "id": id, "protocol": protocol, "model": model, "session": session }))?;
                let converter = Conversion { id: id.clone(), line: Vec::new(), event_bytes: 0, total_bytes: 0 };
                if value["id"].as_str() != Some(id.as_str()) { return Err(super::error("协议转换句柄无效")); }
                self.converters.insert(id.clone(), converter);
                self.note_upstream_protocol(&protocol, true);
                Ok(json!({ "id": id }))
            }
            "protocol.push" | "protocol.close" => {
                let id = text(params, "id", 80)?;
                // 先移出本地登记；后续任何校验/转换错误由 Drop 释放，仅成功且未 finish 才归还。
                let mut converter = self.converters.remove(id).ok_or_else(||
                    proto::WireError::with_code("协议转换器不属于当前调用或已结束", "forbidden"))?;
                if method == "protocol.close" {
                    fields(params, &["id"], &[])?;
                    return Ok(Value::Null);
                }
                fields(params, &["id", "data", "finish"], &[])?;
                let finish = params["finish"].as_bool().ok_or_else(|| bad_params("协议转换 finish 必须是布尔值"))?;
                let encoded = params["data"].as_str().ok_or_else(|| bad_params("协议转换 data 必须是 base64 文本"))?;
                if encoded.len() > MAX_CHUNK_BYTES.div_ceil(3) * 4 { return Err(limited("协议转换输入分片超过 64 KiB")); }
                let bytes = base64::engine::general_purpose::STANDARD.decode(encoded)
                    .map_err(|_| bad_params("协议转换输入不是有效 base64"))?;
                if bytes.len() > MAX_CHUNK_BYTES { return Err(limited("协议转换输入分片超过 64 KiB")); }
                if finish && !bytes.is_empty() { return Err(bad_params("协议转换收尾必须传空数据，请先提交最后一片内容")); }
                converter.observe(&bytes, finish)?;
                let result = script::push_stream(params)?;
                let data = result["data"].as_str().ok_or_else(|| super::error("协议转换结果缺少字节内容"))?;
                if data.len() > MAX_OUTPUT_BYTES.div_ceil(3) * 4 { return Err(limited("协议转换结果超过 4 MiB 限制")); }
                let decoded = base64::engine::general_purpose::STANDARD.decode(data)
                    .map_err(|_| super::error("协议转换结果编码无效"))?;
                if decoded.len() > MAX_OUTPUT_BYTES { return Err(limited("协议转换结果超过 4 MiB 限制")); }
                if !finish { self.converters.insert(id.to_string(), converter); }
                Ok(result)
            }
            _ => Err(proto::WireError::with_code("不支持指定的协议转换操作", proto::WireError::NO_METHOD)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::server::core::plugin_host::wasm::context::{Context, Shared};
    use crate::server::core::plugin_host::wasm::manifest::{Manifest, Options};

    fn test_context(message_limit: usize, legacy: bool) -> Context {
        let manifest: Manifest = serde_json::from_value(json!({
            "abi": 1,
            "requires": ["protocol.convert.v1"],
            "origins": []
        }))
        .expect("测试 manifest 有效");
        let options = Options::for_test("phanthy", manifest);
        let shared = Shared::new(options, Arc::new(crate::server::core::plugin_host::tests::TestCallbacks));
        let mut ctx = Context::new(
            shared,
            &json!({ "account": "acc-1" }),
            None,
            tokio::time::Instant::now() + std::time::Duration::from_secs(30),
        );
        ctx.message_limit = message_limit;
        ctx.message_limit_legacy = legacy;
        ctx
    }

    #[test]
    fn protocol_request_allows_payloads_above_4_mib_within_channel_limit() {
        let mut ctx = test_context(crate::server::core::plugin_host::wasm::MAX_MESSAGE, false);
        let large_text = "a".repeat(4 * 1024 * 1024 + 512 * 1024);
        let params = json!({
            "protocol": "anthropic",
            "model": "claude-sonnet-4-5",
            "body": {
                "model": "claude-sonnet-4-5",
                "messages": [{ "role": "user", "content": large_text }]
            }
        });
        let converted = ctx
            .protocol("protocol.request", &params)
            .expect("4.5 MiB 请求应在 128 MiB 通道上限内顺利完成协议转换");
        assert_eq!(converted["model"], "claude-sonnet-4-5");
        assert!(converted["messages"].is_array());
    }

    #[test]
    fn protocol_request_over_channel_limit_returns_request_too_large() {
        let mut ctx = test_context(1024 * 1024, false);
        let oversize_text = "b".repeat(1024 * 1024 + 4096);
        let params = json!({
            "protocol": "anthropic",
            "model": "claude-sonnet-4-5",
            "body": {
                "model": "claude-sonnet-4-5",
                "messages": [{ "role": "user", "content": oversize_text }]
            }
        });
        let err = ctx
            .protocol("protocol.request", &params)
            .expect_err("超过通道上限的请求应被拒绝");
        assert_eq!(err.code.as_deref(), Some("plugin_request_too_large"));
        assert!(err.message.contains("协议转换请求或结果约"));
        assert!(err.message.contains("超过协议转换上限 1 MiB"));
    }

    #[test]
    fn protocol_request_over_legacy_limit_guides_plugin_update() {
        let mut ctx = test_context(1024 * 1024, true);
        let oversize_text = "c".repeat(1024 * 1024 + 4096);
        let params = json!({
            "protocol": "anthropic",
            "model": "claude-sonnet-4-5",
            "body": {
                "model": "claude-sonnet-4-5",
                "messages": [{ "role": "user", "content": oversize_text }]
            }
        });
        let err = ctx
            .protocol("protocol.request", &params)
            .expect_err("超过旧插件通道上限的请求应被拒绝");
        assert_eq!(err.code.as_deref(), Some("plugin_request_too_large"));
        assert!(err.message.contains("当前插件版本的协议转换上限 1 MiB"));
        assert!(err.message.contains("请更新插件后重试"));
    }
}
