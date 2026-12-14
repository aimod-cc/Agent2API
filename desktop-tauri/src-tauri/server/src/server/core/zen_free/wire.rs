//! v2 车道的出站线形：请求体整形与头集合。
//!
//! ── 请求体（形状门）──────────────────────────────────────────
//! 免费档只接「智能体形状」的流量：`stream: true`，且 `tools` 里至少 **4 个
//! distinct 内置真名**（schema/description 不校验，形状门实测 2026-10-29）。
//! 本模块做三件事：
//!
//!   1. 强制 `stream: true`；
//!   2. 把客户端工具**改名成不透明线名**（`t0`、`t1`…），并返回还原表 ——
//!      客户端工具名不上线（上游对"看起来像客户端自己的工具"有额外校验），
//!      响应侧由调用方按表还原；
//!   3. 追加官方 2.x 工具集（13 个真名，完整抓包定义）：既满足 ≥4 真名，
//!      又让请求体读起来像官方 CLI 的会话。客户端原本没有工具时补
//!      `tool_choice: "none"`，免得模型真去调桩工具。
//!
//! ── 头集合（v2 车道）──────────────────────────────────────────
//! 与 v1（`emulation::apply_headers`：四会话头 + `x-opencode-request`）的
//! 区别是**多发即 403**：v2 门拒绝 `x-opencode-request` 与 `prj_*` 形态的
//! project；session 用 descending（见 `session` 模块），root 与 child 分开。
//! 精确集合见 [`apply_v2_headers`] 的注释。
//!
//! 权威：oc2api `internal/gateway/toolshape.go`、`internal/gateway/upstream.go`
//! 的 `setV2Headers`、`docs/PROTOCOL_FACTS.md` §2.1。

use serde_json::{json, Map, Value};

use super::DEFAULT_CLIENT_VERSION;

/// 官方 2.x 工具集（顺序固定，来自抓包）。
pub const OFFICIAL_TOOL_ORDER: [&str; 13] = [
    "edit", "execute", "glob", "grep", "question", "read", "shell", "skill", "subagent",
    "webfetch", "websearch", "write", "patch",
];

/// 抓包的官方工具定义（description + parameters）
pub const TOOLS_ASSET: &str = include_str!("assets/opencode_tools_v2.json");

/// `tools` 里至少要有这么多 distinct 内置真名（形状门）。
pub const MIN_OFFICIAL_NAMES: usize = 4;

/// 一个请求体整形后的副作用：**响应侧还原表**。
///
/// `wire -> client`：被改名的客户端工具在线名与原名之间的映射。响应里的
/// `tool_calls[].function.name` 与消息历史里的引用都要按它还原，否则客户端
/// 拿到不认识的工具名。
#[derive(Debug, Default, Clone)]
pub struct ToolRenames {
    mappings: Vec<(String, String)>,
}

impl ToolRenames {
    /// 线上名 → 客户端原名（命中才返回）。
    pub fn restore(&self, wire_name: &str) -> Option<&str> {
        self.mappings
            .iter()
            .find(|(wire, _)| wire == wire_name)
            .map(|(_, client)| client.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.mappings.is_empty()
    }

    pub fn pairs(&self) -> &[(String, String)] {
        &self.mappings
    }
}

fn official_definitions() -> Map<String, Value> {
    serde_json::from_str::<Map<String, Value>>(TOOLS_ASSET).unwrap_or_default()
}

/// 一个内置真名的线形工具（`type:function`，v2 统一 `strict:false`）。
fn official_tool(name: &str, definitions: &Map<String, Value>) -> Value {
    let (description, parameters) = definitions
        .get(name)
        .map(|definition| {
            (
                definition
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                definition
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
            )
        })
        .unwrap_or_else(|| {
            (
                format!("Agent tool {name}"),
                json!({"type": "object", "properties": {}}),
            )
        });
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": parameters,
            "strict": false,
        }
    })
}

/// 请求体现有 `tools` 里的 function 名（兼容 `{type,function:{name}}` 与裸
/// `{name,parameters}` 两种形态；非对象条目跳过）。
fn declared_tool_names(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .filter_map(|tool| {
            tool.get("function")
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
                .or_else(|| tool.get("name").and_then(Value::as_str))
                .map(str::to_string)
        })
        .collect()
}

/// 把一个工具条目的名字改成 `wire_name`（两种形态都覆盖）。
fn set_tool_name(tool: &mut Value, wire_name: &str) {
    if let Some(function) = tool.get_mut("function").and_then(Value::as_object_mut) {
        function.insert("name".to_string(), Value::String(wire_name.to_string()));
    } else if let Some(object) = tool.as_object_mut() {
        object.insert("name".to_string(), Value::String(wire_name.to_string()));
    }
}

/// 请求体整形（形状门 + 智能体形态）。
///
/// 幂等：已带官方工具名集合的请求体（网关之间互转）不再重复追加。
///
/// 返回改名表，供响应侧还原。
pub fn shape_body(body: &mut Value) -> ToolRenames {
    let mut renames = ToolRenames::default();
    let Some(object) = body.as_object_mut() else {
        return renames;
    };
    // 1) 免费档只接流式
    if object.get("stream").and_then(Value::as_bool) != Some(true) {
        object.insert("stream".to_string(), Value::Bool(true));
    }
    let definitions = official_definitions();
    let had_tools = object
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty());
    let mut tools: Vec<Value> = object
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    // 2) 客户端工具改名（跳过本来就是内置真名的条目 —— 那些是网关自己补的）
    let mut index = 0usize;
    for tool in tools.iter_mut() {
        let Some(name) = tool
            .get("function")
            .and_then(|function| function.get("name"))
            .and_then(Value::as_str)
            .or_else(|| tool.get("name").and_then(Value::as_str))
            .map(str::to_string)
        else {
            continue;
        };
        if OFFICIAL_TOOL_ORDER.contains(&name.as_str()) {
            continue;
        }
        let wire_name = format!("t{index}");
        index += 1;
        set_tool_name(tool, &wire_name);
        renames.mappings.push((wire_name, name));
    }
    // 3) 追加官方工具集：与 oc2api 一致 —— 追加**完整**官方集（已声明的
    //    同名工具保留客户端定义，不覆盖）；形状门只数名字，完整集同时让
    //    请求体读起来像官方 CLI 会话。幂等：官方名全在时不再追加。
    let declared = declared_tool_names(&tools);
    for name in OFFICIAL_TOOL_ORDER {
        if declared.iter().any(|item| item == name) {
            continue;
        }
        tools.push(official_tool(name, &definitions));
    }
    object.insert("tools".to_string(), Value::Array(tools));
    // 4) 客户端没有工具 → 桩工具不许被调用
    if !had_tools && !object.contains_key("tool_choice") {
        object.insert("tool_choice".to_string(), Value::String("none".to_string()));
    }
    renames
}

/// v2 车道的 User-Agent：`opencode/latest/<version>/cli`。
pub fn user_agent(version: &str) -> String {
    format!("opencode/latest/{version}/cli")
}

/// 解析客户端版本：`AGENT2API_OPENCODE_CLIENT_VERSION` 覆盖，否则编译下限。
pub fn resolved_client_version() -> String {
    std::env::var("AGENT2API_OPENCODE_CLIENT_VERSION")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_CLIENT_VERSION.to_string())
}

/// v2 车道的出站头集合。
///
/// 精确集合（多一个少一个都可能 403）：
///   - `User-Agent`: `opencode/latest/<ver>/cli`
///   - `x-opencode-client`: `cli`
///   - 根会话（`x-opencode-session`、`x-session-affinity`、`X-Session-Id`）
///   - 子会话 `x-opencode-session-id`（无子会话时与根同值）
///   - `x-opencode-project`: 裸 40-hex（**不发** `prj_*`、不发
///     `x-opencode-request`、不发 `x-opencode-parent-session-id` —— 无父会话时）
///   - 凭证：账号有 key 用它，否则匿名 `public`
///
/// 同名覆盖、其余追加（与 `emulation::merge` 同一口径）。
pub fn apply_v2_headers(
    headers: &mut Vec<(String, String)>,
    api_key: &str,
    root_session: &str,
    child_session: Option<&str>,
    project: &str,
    client_version: &str,
) {
    let credential = if api_key.trim().is_empty() {
        "public"
    } else {
        api_key.trim()
    };
    let child = child_session.unwrap_or(root_session);
    let pairs = [
        ("Authorization".to_string(), format!("Bearer {credential}")),
        ("User-Agent".to_string(), user_agent(client_version)),
        ("x-opencode-client".to_string(), "cli".to_string()),
        ("x-opencode-session".to_string(), root_session.to_string()),
        ("x-opencode-session-id".to_string(), child.to_string()),
        ("x-session-affinity".to_string(), root_session.to_string()),
        ("X-Session-Id".to_string(), root_session.to_string()),
        ("x-opencode-project".to_string(), project.to_string()),
    ];
    for (key, value) in pairs {
        match headers
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case(&key))
        {
            Some(slot) => slot.1 = value,
            None => headers.push((key, value)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_forces_stream_and_injects_official_tools() {
        let mut body = json!({"model": "big-pickle", "messages": []});
        let renames = shape_body(&mut body);
        assert!(renames.is_empty());
        assert_eq!(body["stream"], true);
        let names = declared_tool_names(body["tools"].as_array().unwrap());
        assert_eq!(names.len(), OFFICIAL_TOOL_ORDER.len());
        for name in OFFICIAL_TOOL_ORDER {
            assert!(names.iter().any(|item| item == name), "missing {name}");
        }
        assert_eq!(body["tool_choice"], "none");
    }

    #[test]
    fn shape_renames_client_tools_and_keeps_restore_table() {
        let mut body = json!({
            "stream": true,
            "tools": [
                {"type": "function", "function": {"name": "get_weather", "description": "x", "parameters": {"type": "object"}}},
                {"name": "search_docs", "description": "y", "parameters": {"type": "object"}}
            ],
            "tool_choice": "auto"
        });
        let renames = shape_body(&mut body);
        assert_eq!(renames.pairs().len(), 2);
        assert_eq!(renames.restore("t0"), Some("get_weather"));
        assert_eq!(renames.restore("t1"), Some("search_docs"));
        let names = declared_tool_names(body["tools"].as_array().unwrap());
        assert!(names.contains(&"t0".to_string()));
        assert!(names.contains(&"t1".to_string()));
        for official in OFFICIAL_TOOL_ORDER {
            assert!(names.contains(&official.to_string()));
        }
        // 客户端原本有工具 → 不动它的 tool_choice
        assert_eq!(body["tool_choice"], "auto");
    }

    #[test]
    fn shape_idempotent_for_official_sets() {
        let mut body = json!({"messages": []});
        shape_body(&mut body);
        let first = body["tools"].as_array().unwrap().len();
        let renames = shape_body(&mut body);
        assert!(renames.is_empty());
        assert_eq!(body["tools"].as_array().unwrap().len(), first);
    }

    #[test]
    fn user_agent_matches_v2_shape() {
        assert_eq!(user_agent("2.4.3"), "opencode/latest/2.4.3/cli");
    }

    #[test]
    fn headers_exact_v2_set() {
        let mut headers = Vec::new();
        apply_v2_headers(
            &mut headers,
            "secret",
            "ses_root",
            None,
            "0123456789abcdef0123456789abcdef01234567",
            "2.4.3",
        );
        let names: Vec<String> = headers.iter().map(|(name, _)| name.to_ascii_lowercase()).collect();
        for required in [
            "authorization",
            "user-agent",
            "x-opencode-client",
            "x-opencode-session",
            "x-opencode-session-id",
            "x-session-affinity",
            "x-session-id",
            "x-opencode-project",
        ] {
            assert!(names.contains(&required.to_string()), "missing {required}");
        }
        assert!(
            !names.contains(&"x-opencode-request".to_string()),
            "v2 must not send x-opencode-request"
        );
        // 无子会话时 child 与 root 同值
        let session = headers.iter().find(|(name, _)| name == "x-opencode-session-id").unwrap();
        assert_eq!(session.1, "ses_root");
    }

    #[test]
    fn headers_use_anonymous_credential_without_key() {
        let mut headers = Vec::new();
        apply_v2_headers(&mut headers, "", "ses", None, "p", "2.4.3");
        let auth = headers.iter().find(|(name, _)| name == "Authorization").unwrap();
        assert_eq!(auth.1, "Bearer public");
    }
}
