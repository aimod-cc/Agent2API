//! 自定义 MCP 与自定义 Skill 的管理接口（`/api/tools/custom-mcps*`、`/api/tools/custom-skills*`）。

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query};
use axum::response::Response;
use serde_json::{json, Value};

use crate::server::core::blocking;
use crate::server::core::tool_services::{self, custom_mcp, custom_skill};
use crate::server::errors;
use crate::server::http::{ok_json, parse_body};

fn wants_uninstall(query: &HashMap<String, String>) -> bool {
    matches!(
        query.get("uninstall_clients").map(String::as_str),
        Some("1" | "true" | "yes")
    )
}

fn outcomes_json(outcomes: &[tool_services::InstallOutcome]) -> Vec<Value> {
    outcomes
        .iter()
        .map(tool_services::InstallOutcome::to_json)
        .collect()
}

/* ─── 自定义 MCP ───────────────────────────────────────────── */

/// POST /api/tools/custom-mcps
pub async fn create_mcp(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let input: custom_mcp::CustomMcpInput = match serde_json::from_value(payload) {
        Ok(input) => input,
        Err(error) => return errors::management_error(400, format!("自定义 MCP 参数无效：{error}")),
    };
    match custom_mcp::create(input) {
        Ok(server) => ok_json(json!({
            "service": custom_mcp::service_info(&server),
            "mcp": custom_mcp::detail_info(&server),
        })),
        Err(error) => errors::management_error(400, error),
    }
}

/// GET /api/tools/custom-mcps/{id}
pub async fn get_mcp(Path(id): Path<String>) -> Response {
    let Some(server) = custom_mcp::find(&id) else {
        return errors::management_error(404, "未找到该自定义 MCP");
    };
    ok_json(json!({
        "service": custom_mcp::service_info(&server),
        "mcp": custom_mcp::detail_info(&server),
    }))
}

/// PUT /api/tools/custom-mcps/{id}
pub async fn update_mcp(Path(id): Path<String>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let input: custom_mcp::CustomMcpInput = match serde_json::from_value(payload) {
        Ok(input) => input,
        Err(error) => return errors::management_error(400, format!("自定义 MCP 参数无效：{error}")),
    };
    match custom_mcp::update_item(&id, input) {
        Ok(server) => ok_json(json!({
            "service": custom_mcp::service_info(&server),
            "mcp": custom_mcp::detail_info(&server),
        })),
        Err(error) => errors::management_error(400, error),
    }
}

/// DELETE /api/tools/custom-mcps/{id}?uninstall_clients=1
pub async fn delete_mcp(
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let uninstall = wants_uninstall(&query);
    let installed_clients = if uninstall {
        let id_clone = id.clone();
        match blocking::run(move || {
            let targets = tool_services::mcp_targets(&id_clone);
            tool_services::installed_client_ids(&targets)
        })
        .await
        {
            Ok(clients) => clients,
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };

    let removed = match custom_mcp::delete(&id) {
        Ok(server) => server,
        Err(error) => return errors::management_error(404, error),
    };

    if uninstall && !installed_clients.is_empty() {
        let server_name = removed.server_name.clone();
        let outcomes = match blocking::run(move || {
            tool_services::uninstall_mcp_by_name(&server_name, &installed_clients)
        })
        .await
        {
            Ok(results) => results,
            Err(_) => Vec::new(),
        };
        return ok_json(json!({
            "success": true,
            "uninstall_results": outcomes_json(&outcomes),
        }));
    }

    ok_json(json!({ "success": true }))
}

/* ─── 自定义 Skill ─────────────────────────────────────────── */

/// POST /api/tools/custom-skills/inspect
pub async fn inspect_skill(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let input: custom_skill::PackageSourceInput = match serde_json::from_value(payload) {
        Ok(input) => input,
        Err(error) => return errors::management_error(400, format!("Skill 上传参数无效：{error}")),
    };
    match blocking::run(move || custom_skill::inspect(&input)).await {
        Ok(Ok(info)) => ok_json(info),
        Ok(Err(error)) => errors::management_error(400, error),
        Err(error) => errors::management_error(500, error.message),
    }
}

/// POST /api/tools/custom-skills
pub async fn create_skill(body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let input: custom_skill::UploadSkillInput = match serde_json::from_value(payload) {
        Ok(input) => input,
        Err(error) => return errors::management_error(400, format!("Skill 上传参数无效：{error}")),
    };
    match blocking::run(move || custom_skill::create(input)).await {
        Ok(Ok(record)) => ok_json(json!({
            "service": custom_skill::service_info(&record),
            "skill": custom_skill::detail_info(&record),
        })),
        Ok(Err(error)) => errors::management_error(400, error),
        Err(error) => errors::management_error(500, error.message),
    }
}

/// PUT /api/tools/custom-skills/{id}
pub async fn update_skill(Path(id): Path<String>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(error) => return errors::management_error(400, error.message),
    };
    let input: custom_skill::UpdateSkillInput = match serde_json::from_value(payload) {
        Ok(input) => input,
        Err(error) => return errors::management_error(400, format!("Skill 更新参数无效：{error}")),
    };
    match blocking::run(move || custom_skill::update_item(&id, input)).await {
        Ok(Ok(record)) => ok_json(json!({
            "service": custom_skill::service_info(&record),
            "skill": custom_skill::detail_info(&record),
        })),
        Ok(Err(error)) => errors::management_error(400, error),
        Err(error) => errors::management_error(500, error.message),
    }
}

/// DELETE /api/tools/custom-skills/{id}?uninstall_clients=1
pub async fn delete_skill(
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let uninstall = wants_uninstall(&query);
    let installed_clients = if uninstall {
        let id_clone = id.clone();
        match blocking::run(move || {
            let targets = tool_services::skill_targets(&id_clone);
            tool_services::installed_client_ids(&targets)
        })
        .await
        {
            Ok(clients) => clients,
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };

    let id_for_delete = id.clone();
    let removed = match blocking::run(move || custom_skill::delete(&id_for_delete)).await {
        Ok(Ok(record)) => record,
        Ok(Err(error)) => return errors::management_error(404, error),
        Err(error) => return errors::management_error(500, error.message),
    };

    if uninstall && !installed_clients.is_empty() {
        let slug = removed.slug.clone();
        let outcomes = match blocking::run(move || {
            tool_services::uninstall_skill_by_package(&id, &slug, &installed_clients)
        })
        .await
        {
            Ok(results) => results,
            Err(_) => Vec::new(),
        };
        return ok_json(json!({
            "success": true,
            "uninstall_results": outcomes_json(&outcomes),
        }));
    }

    ok_json(json!({ "success": true }))
}
