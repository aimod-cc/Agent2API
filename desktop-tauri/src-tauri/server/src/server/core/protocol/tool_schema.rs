//! 出站工具 JSON Schema 的本地 `$ref` / `$defs` / `definitions` 解引用。
//!
//! ── 为什么在共享出站层做 ────────────────────────────────────
//! MCP / zod / Pydantic 等客户端生成的工具参数 schema 普遍使用本地引用
//! （如 `"$ref": "#/$defs/BatchJobArg"` 与根部 `"$defs"` / `"definitions"`）。
//! 部分内置上游（如 WorkBuddy 国内版）不会解析本地 `$ref`，只要请求中任意一个
//! 工具含 `$ref`/`$defs`，就会整单拒绝（如 WorkBuddy `400 / 11133`）。
//!
//! ── 规则 ────────────────────────────────────────────────────
//! - 零拷贝快路径：若 `tools` 中没有任何工具的 `parameters` 含 `$ref`/`$defs`/`definitions`，
//!   直接返回 `None`；
//! - 仅解析指向当前工具 `parameters` 根对象的本地 JSON Pointer（`#/$defs/...`、`#/definitions/...`）；
//! - 递归内联展开，保留同级覆盖字段（如 `description` / `default`）；
//! - 展开完成后移除不再被引用的 `$defs` / `definitions`；
//! - 检测循环引用时保留该 `$ref`（并保留其定义以维持 schema 合法性）；
//! - 深度上限 `MAX_DEREF_DEPTH`（16）与展开节点预算上限，防止深度嵌套或 DAG 爆炸；
//! - 其余字段原样保留。本模块零 unwrap/expect/panic。

use std::collections::BTreeSet;

use serde_json::{Map, Value};

/// 本地 `$ref` 递归展开的最大深度上限。
pub const MAX_DEREF_DEPTH: usize = 16;

/// 单个工具 schema 展开过程中的节点预算上限，防止 DAG 引用指数膨胀。
const MAX_EXPANDED_NODES: usize = 32_768;

/// 对 Chat 请求体中的 `tools` 做本地 `$ref` / `$defs` / `definitions` 解引用。
///
/// 没有任何工具需要改写时返回 `None`（零拷贝）。
pub fn deref_tools_in_body(body: &Value) -> Option<(Value, usize)> {
    let tools = body.get("tools").and_then(Value::as_array)?;
    if !tools.iter().any(tool_needs_deref) {
        return None;
    }
    let mut cloned = body.clone();
    let mut changed = 0usize;
    if let Some(items) = cloned.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in items {
            if deref_tool_in_place(tool) {
                changed += 1;
            }
        }
    }
    if changed == 0 {
        None
    } else {
        Some((cloned, changed))
    }
}

/// 解引用单个工具的 `parameters` JSON Schema。
pub fn deref_json_schema(schema: &Value) -> Value {
    let Some(root_obj) = schema.as_object() else {
        return schema.clone();
    };
    if !contains_ref_or_defs(schema) {
        return schema.clone();
    }

    let mut ctx = DerefContext {
        root: schema,
        visiting: Vec::new(),
        preserved_refs: BTreeSet::new(),
        nodes: 0,
    };
    let mut out = Map::with_capacity(root_obj.len());
    for (key, value) in root_obj {
        if key == "$defs" || key == "definitions" {
            continue;
        }
        out.insert(key.clone(), ctx.resolve(value, 0));
    }

    // 若存在因循环引用或超出深度/预算而保留的本地 $ref，按传递闭包补全其依赖的定义，
    // 否则彻底移除 $defs / definitions。
    let mut expanded_refs = ctx.preserved_refs.clone();
    let mut queue: Vec<String> = ctx.preserved_refs.iter().cloned().collect();
    while let Some(ref_path) = queue.pop() {
        let Some((container_key, name)) = parse_local_def_key(&ref_path) else {
            continue;
        };
        let Some(def_val) = root_obj
            .get(container_key)
            .and_then(Value::as_object)
            .and_then(|defs| defs.get(&name))
        else {
            continue;
        };
        let mut nested = BTreeSet::new();
        collect_local_refs(def_val, &mut nested);
        for next_ref in nested {
            if expanded_refs.insert(next_ref.clone()) {
                queue.push(next_ref);
            }
        }
    }
    for container_key in ["$defs", "definitions"] {
        let needed_names: BTreeSet<String> = expanded_refs
            .iter()
            .filter_map(|ref_path| {
                let (key, name) = parse_local_def_key(ref_path)?;
                (key == container_key).then_some(name)
            })
            .collect();
        if needed_names.is_empty() {
            continue;
        }
        if let Some(defs_map) = root_obj.get(container_key).and_then(Value::as_object) {
            let mut kept = Map::new();
            for (name, def_val) in defs_map {
                if needed_names.contains(name) {
                    kept.insert(name.clone(), def_val.clone());
                }
            }
            if !kept.is_empty() {
                out.insert(container_key.to_string(), Value::Object(kept));
            }
        }
    }

    Value::Object(out)
}

struct DerefContext<'a> {
    root: &'a Value,
    visiting: Vec<String>,
    preserved_refs: BTreeSet<String>,
    nodes: usize,
}

impl<'a> DerefContext<'a> {
    fn resolve(&mut self, node: &Value, depth: usize) -> Value {
        self.nodes = self.nodes.saturating_add(1);
        if self.nodes > MAX_EXPANDED_NODES {
            collect_local_refs(node, &mut self.preserved_refs);
            return node.clone();
        }
        match node {
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|item| self.resolve(item, depth))
                    .collect(),
            ),
            Value::Object(map) => self.resolve_object(map, depth),
            other => other.clone(),
        }
    }

    fn resolve_object(&mut self, map: &Map<String, Value>, depth: usize) -> Value {
        if let Some(ref_path) = map.get("$ref").and_then(Value::as_str) {
            if is_local_defs_ref(ref_path) {
                let cyclic = self.visiting.iter().any(|seen| seen == ref_path);
                if cyclic || depth >= MAX_DEREF_DEPTH || self.nodes > MAX_EXPANDED_NODES {
                    self.preserved_refs.insert(ref_path.to_string());
                    return self.resolve_object_fields(map, depth);
                }
                if let Some(pointer) = ref_path.strip_prefix('#') {
                    if let Some(target) = self.root.pointer(pointer) {
                        self.visiting.push(ref_path.to_string());
                        let mut resolved = self.resolve(target, depth + 1);
                        self.visiting.pop();

                        // 保留同级覆盖字段（如 description / default / title）
                        if let Some(resolved_map) = resolved.as_object_mut() {
                            for (key, value) in map {
                                if key == "$ref" || key == "$defs" || key == "definitions" {
                                    continue;
                                }
                                resolved_map.insert(key.clone(), self.resolve(value, depth));
                            }
                        }
                        return resolved;
                    }
                }
                // 无法解析的本地引用原样保留
                self.preserved_refs.insert(ref_path.to_string());
            }
        }
        self.resolve_object_fields(map, depth)
    }

    fn resolve_object_fields(&mut self, map: &Map<String, Value>, depth: usize) -> Value {
        let mut out = Map::with_capacity(map.len());
        for (key, value) in map {
            out.insert(key.clone(), self.resolve(value, depth));
        }
        Value::Object(out)
    }
}

fn tool_needs_deref(tool: &Value) -> bool {
    tool_parameters(tool).is_some_and(contains_ref_or_defs)
}

fn tool_parameters(tool: &Value) -> Option<&Value> {
    tool.get("function")
        .and_then(|f| f.get("parameters"))
        .or_else(|| tool.get("parameters"))
        .or_else(|| tool.get("input_schema"))
        .or_else(|| tool.get("schema"))
}

fn deref_tool_in_place(tool: &mut Value) -> bool {
    let target = if tool.get("function").and_then(|f| f.get("parameters")).is_some() {
        tool.get_mut("function").and_then(|f| f.get_mut("parameters"))
    } else if tool.get("parameters").is_some() {
        tool.get_mut("parameters")
    } else if tool.get("input_schema").is_some() {
        tool.get_mut("input_schema")
    } else if tool.get("schema").is_some() {
        tool.get_mut("schema")
    } else {
        None
    };
    let Some(target) = target else {
        return false;
    };
    if !contains_ref_or_defs(target) {
        return false;
    }
    let next = deref_json_schema(target);
    if &next == target {
        return false;
    }
    *target = next;
    true
}

fn contains_ref_or_defs(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            if map.contains_key("$defs") || map.contains_key("definitions") {
                return true;
            }
            if map
                .get("$ref")
                .and_then(Value::as_str)
                .is_some_and(is_local_defs_ref)
            {
                return true;
            }
            map.values().any(contains_ref_or_defs)
        }
        Value::Array(items) => items.iter().any(contains_ref_or_defs),
        _ => false,
    }
}

fn is_local_defs_ref(ref_path: &str) -> bool {
    ref_path.starts_with("#/$defs/") || ref_path.starts_with("#/definitions/")
}

fn collect_local_refs(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            if let Some(ref_path) = map.get("$ref").and_then(Value::as_str) {
                if is_local_defs_ref(ref_path) {
                    out.insert(ref_path.to_string());
                }
            }
            for item in map.values() {
                collect_local_refs(item, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_local_refs(item, out);
            }
        }
        _ => {}
    }
}

fn parse_local_def_key(ref_path: &str) -> Option<(&'static str, String)> {
    for container_key in ["$defs", "definitions"] {
        let prefix = format!("#/{container_key}/");
        if let Some(rest) = ref_path.strip_prefix(&prefix) {
            if let Some(first) = rest.split('/').next().filter(|part| !part.is_empty()) {
                return Some((container_key, unescape_pointer_token(first)));
            }
        }
    }
    None
}

fn unescape_pointer_token(token: &str) -> String {
    token.replace("~1", "/").replace("~0", "~")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn fast_path_returns_none_when_no_refs_or_defs() {
        let body = json!({
            "model": "deepseek-v4.1-flash",
            "tools": [{
                "type": "function",
                "function": {
                    "name": "ping",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "host": { "type": "string" }
                        },
                        "required": ["host"]
                    }
                }
            }]
        });
        assert!(deref_tools_in_body(&body).is_none());
    }

    #[test]
    fn inlines_local_defs_and_definitions_and_removes_containers() {
        let body = json!({
            "model": "deepseek-v4.1-flash",
            "tools": [
                {
                    "type": "function",
                    "function": {
                        "name": "mcp__fastsh__run_batch",
                        "parameters": {
                            "type": "object",
                            "$defs": {
                                "BatchJobArg": {
                                    "type": "object",
                                    "properties": {
                                        "cmd": { "type": "string" },
                                        "env": { "$ref": "#/$defs/EnvMap" }
                                    },
                                    "required": ["cmd"]
                                },
                                "EnvMap": {
                                    "type": "object",
                                    "additionalProperties": { "type": "string" }
                                }
                            },
                            "properties": {
                                "jobs": {
                                    "type": "array",
                                    "items": {
                                        "$ref": "#/$defs/BatchJobArg",
                                        "description": "single job"
                                    }
                                }
                            },
                            "required": ["jobs"]
                        }
                    }
                },
                {
                    "type": "function",
                    "function": {
                        "name": "legacy_tool",
                        "parameters": {
                            "type": "object",
                            "definitions": {
                                "Mode": { "type": "string", "enum": ["fast", "safe"] }
                            },
                            "properties": {
                                "mode": { "$ref": "#/definitions/Mode" }
                            }
                        }
                    }
                }
            ]
        });

        let (next, changed) = deref_tools_in_body(&body).expect("should deref tools");
        assert_eq!(changed, 2);

        let p0 = &next["tools"][0]["function"]["parameters"];
        assert!(p0.get("$defs").is_none());
        assert_eq!(p0["properties"]["jobs"]["items"]["type"], "object");
        assert_eq!(
            p0["properties"]["jobs"]["items"]["description"],
            "single job"
        );
        assert_eq!(
            p0["properties"]["jobs"]["items"]["properties"]["cmd"]["type"],
            "string"
        );
        assert_eq!(
            p0["properties"]["jobs"]["items"]["properties"]["env"]["additionalProperties"]["type"],
            "string"
        );
        assert!(p0["properties"]["jobs"]["items"].get("$ref").is_none());

        let p1 = &next["tools"][1]["function"]["parameters"];
        assert!(p1.get("definitions").is_none());
        assert_eq!(p1["properties"]["mode"]["enum"], json!(["fast", "safe"]));
    }

    #[test]
    fn preserves_circular_ref_without_infinite_recursion() {
        let schema = json!({
            "type": "object",
            "$defs": {
                "Node": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" },
                        "children": {
                            "type": "array",
                            "items": { "$ref": "#/$defs/Node" }
                        }
                    }
                }
            },
            "properties": {
                "root": { "$ref": "#/$defs/Node" }
            }
        });

        let out = deref_json_schema(&schema);
        assert_eq!(out["properties"]["root"]["type"], "object");
        assert_eq!(
            out["properties"]["root"]["properties"]["children"]["items"]["$ref"],
            "#/$defs/Node"
        );
        // 循环引用的定义被保留以维持 schema 合法性
        assert!(out["$defs"]["Node"].is_object());
    }

    #[test]
    fn respects_max_depth_limit() {
        let mut defs = Map::new();
        for i in 0..20 {
            let next_ref = format!("#/$defs/L{}", i + 1);
            defs.insert(
                format!("L{i}"),
                json!({ "type": "object", "properties": { "next": { "$ref": next_ref } } }),
            );
        }
        defs.insert("L20".to_string(), json!({ "type": "string" }));
        let schema = json!({
            "type": "object",
            "$defs": defs,
            "properties": {
                "start": { "$ref": "#/$defs/L0" }
            }
        });

        let out = deref_json_schema(&schema);
        // 深度上限后停止展开并保留剩余 $ref 及其传递依赖定义
        let serialized = out.to_string();
        assert!(serialized.contains("\"$ref\":\"#/$defs/L16\""));
        assert!(out["$defs"]["L16"].is_object());
        assert!(out["$defs"]["L17"].is_object());
        assert!(out["$defs"]["L20"].is_object());
    }

    #[test]
    fn keeps_transitive_defs_for_preserved_circular_ref_and_supports_input_schema() {
        let body = json!({
            "tools": [{
                "name": "tree_tool",
                "input_schema": {
                    "type": "object",
                    "$defs": {
                        "Node": {
                            "type": "object",
                            "properties": {
                                "meta": { "$ref": "#/$defs/Meta" },
                                "children": {
                                    "type": "array",
                                    "items": { "$ref": "#/$defs/Node" }
                                }
                            }
                        },
                        "Meta": {
                            "type": "object",
                            "properties": {
                                "tag": { "type": "string" }
                            }
                        },
                        "Unused": { "type": "string" }
                    },
                    "properties": {
                        "root": { "$ref": "#/$defs/Node" }
                    }
                }
            }]
        });

        let (next, changed) = deref_tools_in_body(&body).expect("should deref input_schema");
        assert_eq!(changed, 1);
        let schema = &next["tools"][0]["input_schema"];
        assert!(schema["$defs"]["Node"].is_object());
        assert!(schema["$defs"]["Meta"].is_object(), "保留的循环定义依赖的二级定义必须一起保留");
        assert!(schema["$defs"].get("Unused").is_none());
    }
}
