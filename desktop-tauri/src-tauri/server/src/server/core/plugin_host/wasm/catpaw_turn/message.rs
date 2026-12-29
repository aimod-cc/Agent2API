use agent2api_provider_protocol as proto;
use serde_json::{Map, Value};

use super::json_text;

const FORBIDDEN_MESSAGE_FIELDS: &[&str] = &[
    "toolCalls",
    "tool_calls",
    "function_call",
    "reasoning_content",
];
const FORBIDDEN_TEXT_BLOCK_FIELDS: &[&str] = &[
    "reasoning_content",
    "toolCallId",
    "toolName",
    "toolParams",
];

/// 校验上游 CatPaw `assistant` 消息顶层结构。
/// 保留必需字段与关键关联 ID 校验，允许上游新增的无害元数据字段（与插件端解析口径对齐），
/// 同时拒绝顶层工具走私字段或非法的 `reasoning_content`。
pub(super) fn fields(message: &Value) -> Result<&Map<String, Value>, proto::WireError> {
    let fields = message.as_object().ok_or_else(super::error::protocol)?;
    if !fields.contains_key("type") || !fields.contains_key("content") {
        return Err(super::error::protocol());
    }
    if FORBIDDEN_MESSAGE_FIELDS
        .iter()
        .any(|name| fields.get(*name).is_some_and(|value| !value.is_null()))
    {
        return Err(super::error::protocol());
    }
    for (name, maximum) in [("messageId", 256), ("conversationId", 256)] {
        if fields
            .get(name)
            .filter(|value| !value.is_null())
            .is_some_and(|value| {
                value
                    .as_str()
                    .is_none_or(|text| !json_text::identifier(text, maximum))
            })
        {
            return Err(super::error::protocol());
        }
    }
    Ok(fields)
}

/// 校验并提取上游 `type == "text"` 内容块中的 `text` 与 `reasoningContent`。
/// 允许上游附带额外元数据字段及将单个可选字段置为 `null`，但拒绝 `reasoning_content` 与工具字段混入。
pub(super) fn text_block(block: &Value) -> Result<(Option<&str>, Option<&str>), proto::WireError> {
    let fields = block.as_object().ok_or_else(super::error::protocol)?;
    if fields.get("type").and_then(Value::as_str) != Some("text") {
        return Err(super::error::protocol());
    }
    if FORBIDDEN_TEXT_BLOCK_FIELDS
        .iter()
        .any(|name| fields.get(*name).is_some_and(|value| !value.is_null()))
    {
        return Err(super::error::protocol());
    }
    if !fields.contains_key("text") && !fields.contains_key("reasoningContent") {
        return Err(super::error::protocol());
    }
    let text = match fields.get("text").filter(|value| !value.is_null()) {
        Some(value) => Some(value.as_str().ok_or_else(super::error::protocol)?),
        None => None,
    };
    let reasoning = match fields
        .get("reasoningContent")
        .filter(|value| !value.is_null())
    {
        Some(value) => Some(value.as_str().ok_or_else(super::error::protocol)?),
        None => None,
    };
    Ok((text, reasoning))
}

/// 校验并提取上游 `type == "tool_use"` 内容块中的必需工具字段，允许附带无害元数据字段。
pub(super) fn tool_use_block(block: &Value) -> Result<(&str, &str, &str), proto::WireError> {
    let fields = block.as_object().ok_or_else(super::error::protocol)?;
    if fields.get("type").and_then(Value::as_str) != Some("tool_use") {
        return Err(super::error::protocol());
    }
    let id = fields
        .get("toolCallId")
        .and_then(Value::as_str)
        .ok_or_else(super::error::protocol)?;
    let name = fields
        .get("toolName")
        .and_then(Value::as_str)
        .ok_or_else(super::error::protocol)?;
    let arguments = fields
        .get("toolParams")
        .and_then(Value::as_str)
        .ok_or_else(super::error::protocol)?;
    Ok((id, name, arguments))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::server::core::plugin_host::wasm::catpaw_turn::{
        output_view::ExpectedOutput, protocol::Protocol,
    };

    #[test]
    fn accepts_extra_upstream_metadata_and_nullable_text_fields() {
        let message = json!({
            "type": "assistant",
            "messageId": "0c3debcd-1ac8-4539-a8db-f69dc1bf7285",
            "conversationId": "eb63d730-7578-4ee9-b742-7b2875201bbe",
            "model": "glm-5.3-flashx-mt",
            "modelDisplayName": "GLM-5.3-FlashX",
            "status": 1,
            "createTime": "2026-12-18T07:02:25.020+00:00",
            "updateTime": "2026-12-18T07:02:31.850+00:00",
            "finishReason": "stop",
            "thinkingDurationMs": 3200,
            "extra": {"source": "catpaw"},
            "finished": true,
            "content": [
                {
                    "type": "text",
                    "reasoningContent": "The user just greeted.",
                    "text": "",
                    "reasoningDuration": 3200,
                    "status": "done"
                },
                {
                    "type": "text",
                    "reasoningContent": null,
                    "text": "Hello!",
                    "index": 1
                }
            ]
        });

        assert!(fields(&message).is_ok());
        let blocks = message["content"].as_array().unwrap();
        assert_eq!(
            text_block(&blocks[0]).unwrap(),
            (Some(""), Some("The user just greeted."))
        );
        assert_eq!(text_block(&blocks[1]).unwrap(), (Some("Hello!"), None));
        assert!(ExpectedOutput::from_message(&message).is_ok());
    }

    #[test]
    fn rejects_smuggled_tool_or_snake_case_reasoning_fields() {
        let smuggled_msg = json!({
            "type": "assistant",
            "content": [{"type": "text", "text": "hi"}],
            "tool_calls": [{"id": "c1"}]
        });
        assert!(fields(&smuggled_msg).is_err());

        let snake_block = json!({
            "type": "text",
            "text": "hi",
            "reasoning_content": "secret"
        });
        assert!(text_block(&snake_block).is_err());

        let smuggled_block = json!({
            "type": "text",
            "text": "hi",
            "toolCallId": "call_1"
        });
        assert!(text_block(&smuggled_block).is_err());
    }

    #[test]
    fn protocol_accepts_stream_with_extra_metadata_fields_end_to_end() {
        let conv = "eb63d730-7578-4ee9-b742-7b2875201bbe";
        let mut protocol = Protocol::new(conv);
        let frame1 = json!({
            "conversationId": conv,
            "message": {
                "content": [{"reasoningContent": "The", "text": "", "type": "text"}],
                "conversationId": conv,
                "createTime": "2026-12-18T07:02:25.020+00:00",
                "finished": false,
                "messageId": "0c3debcd-1ac8-4539-a8db-f69dc1bf7285",
                "model": "glm-5.3-flashx-mt",
                "modelDisplayName": "GLM-5.3-FlashX",
                "status": 1,
                "type": "assistant",
                "updateTime": "2026-12-18T07:02:25.020+00:00"
            }
        });
        let frame2 = json!({
            "conversationId": conv,
            "message": {
                "content": [{
                    "reasoningContent": "The user",
                    "text": "Hi!",
                    "type": "text",
                    "reasoningDuration": 1200
                }],
                "conversationId": conv,
                "createTime": "2026-12-18T07:02:25.020+00:00",
                "finished": true,
                "finishReason": "stop",
                "messageId": "0c3debcd-1ac8-4539-a8db-f69dc1bf7285",
                "model": "glm-5.3-flashx-mt",
                "modelDisplayName": "GLM-5.3-FlashX",
                "status": 2,
                "type": "assistant",
                "updateTime": "2026-12-18T07:02:28.000+00:00"
            }
        });
        let sse = format!(":connected\n\ndata:{frame1}\n\ndata:{frame2}\n\ndata:[DONE]\n\n");
        protocol.push(sse.as_bytes()).expect("push sse");
        protocol.finish().expect("finish sse");
        assert!(protocol.complete());
        assert!(!protocol.is_balance_notice());
        protocol
            .check_no_tools(&json!({"tool_choice": "auto"}))
            .expect("no-tool settlement check");
    }

    #[test]
    fn protocol_identifies_official_balance_notice_and_ignores_normal_or_rich_replies() {
        let conv = "eb63d730-7578-4ee9-b742-7b2875201bbe";
        let notice = "当前余额不足以完成本次操作。[去购买更多](https://credit.catpaw.meituan.com/#/plan)，即可继续使用全部功能。";
        let make_stream = |content: Value| {
            let mut protocol = Protocol::new(conv);
            let frame = json!({
                "conversationId": conv,
                "message": {
                    "type": "assistant",
                    "messageId": "m1",
                    "finished": true,
                    "content": content
                }
            });
            let sse = format!("data:{frame}\n\ndata:[DONE]\n\n");
            protocol.push(sse.as_bytes()).expect("push sse");
            protocol.finish().expect("finish sse");
            protocol
        };

        assert!(make_stream(json!([{"type": "text", "text": notice}])).is_balance_notice());
        assert!(!make_stream(json!([{"type": "text", "text": "当前余额不足，请去充值。"}])).is_balance_notice());
        assert!(!make_stream(json!([{"type": "text", "reasoningContent": "思考", "text": notice}])).is_balance_notice());
        let long = format!("{notice}{}", "正常回答。".repeat(200));
        assert!(!make_stream(json!([{"type": "text", "text": long}])).is_balance_notice());

        // 未收尾前不可判为余额不足
        let mut incomplete = Protocol::new(conv);
        let frame = json!({
            "conversationId": conv,
            "message": {
                "type": "assistant",
                "messageId": "m2",
                "finished": false,
                "content": [{"type": "text", "text": notice}]
            }
        });
        incomplete.push(format!("data:{frame}\n\n").as_bytes()).expect("push partial");
        assert!(!incomplete.is_balance_notice());
    }
}
