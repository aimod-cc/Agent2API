//! 模型行为指纹检测管理 API：
//!
//!   GET  /api/models/fingerprint/status         查询本地指纹参考库状态、模型列表与示例探针
//!   POST /api/models/fingerprint/refresh        检查并下载 / 更新本地指纹参考库
//!   POST /api/models/fingerprint/challenges     生成 1..=3 条跨语言随机整数探针
//!   POST /api/models/fingerprint/analyze        本地比对 1..=3 轮探针回答并输出候选排序
//!   GET  /api/models/fingerprint/records        读取全部已固化的模型指纹标记
//!   POST /api/models/fingerprint/records        持久化保存或覆盖单条模型指纹标记
//!   POST /api/models/fingerprint/records/delete 删除单条已固化的模型指纹标记
//!
//! 探针的实际模型调用仍直接走 `POST /api/models/test`（共用账号钉住、代理覆盖、
//! 协议互转、`is_test` 记账与 `terminateStatsRequest` 中止能力），本模块负责
//! 参考库生命周期、探针生成、本地评分与结果持久化，不直接发起任何上游模型对话。

use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;

use crate::server::core::fingerprint::{self, records::SavedFingerprintRecord, ProbeOutput};
use crate::server::errors;
use crate::server::http::{ok_json, parse_body};
use crate::server::ServerState;

#[derive(Deserialize)]
struct ChallengesRequest {
    #[serde(default = "default_challenge_count")]
    count: usize,
    #[serde(default)]
    used_lengths: Vec<u64>,
}

fn default_challenge_count() -> usize {
    3
}

#[derive(Deserialize)]
struct AnalyzeRequest {
    outputs: Vec<ProbeOutput>,
    #[serde(default)]
    reference_model: Option<String>,
}

#[derive(Deserialize)]
struct DeleteRecordRequest {
    provider: String,
    model: String,
}

/// GET /api/models/fingerprint/status
pub async fn get_status(State(_state): State<ServerState>) -> Response {
    let status = fingerprint::store::status();
    ok_json(json!({
        "status": status,
        "sample_probe": fingerprint::challenge::sample_probe_prompt(),
    }))
}

/// POST /api/models/fingerprint/refresh
pub async fn refresh_bank(State(_state): State<ServerState>) -> Response {
    let result = fingerprint::store::refresh().await;
    ok_json(json!({
        "updated": result.updated,
        "message": result.message,
        "status": result.status,
        "sample_probe": fingerprint::challenge::sample_probe_prompt(),
    }))
}

/// POST /api/models/fingerprint/challenges
pub async fn generate_challenges(State(_state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(err) => return errors::management_error(400, err.message),
    };
    let req: ChallengesRequest = match serde_json::from_value(payload) {
        Ok(parsed) => parsed,
        Err(err) => return errors::management_error(400, format!("请求体格式错误：{err}")),
    };

    match fingerprint::challenge::generate_challenges(req.count, &req.used_lengths) {
        Ok(challenges) => ok_json(json!({ "challenges": challenges })),
        Err(message) => errors::management_error(400, message),
    }
}

/// POST /api/models/fingerprint/analyze
pub async fn analyze(State(_state): State<ServerState>, body: Bytes) -> Response {
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(err) => return errors::management_error(400, err.message),
    };
    let req: AnalyzeRequest = match serde_json::from_value(payload) {
        Ok(parsed) => parsed,
        Err(err) => return errors::management_error(400, format!("请求体格式错误：{err}")),
    };

    match fingerprint::analyze(&req.outputs, req.reference_model.as_deref()).await {
        Ok(analysis) => ok_json(json!({
            "analysis": analysis,
            "status": fingerprint::store::status(),
        })),
        Err(message) => errors::management_error(400, message),
    }
}

/// GET /api/models/fingerprint/records
pub async fn list_records(State(state): State<ServerState>) -> Response {
    let records = state
        .db()
        .map(fingerprint::records::list)
        .unwrap_or_default();
    let status = fingerprint::store::status();
    ok_json(json!({
        "records": records,
        "bank_built_at": status.built_at,
    }))
}

/// POST /api/models/fingerprint/records
pub async fn save_record(State(state): State<ServerState>, body: Bytes) -> Response {
    let Some(db) = state.db() else {
        return errors::management_error(503, "本地数据库不可用，无法保存指纹标记");
    };
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(err) => return errors::management_error(400, err.message),
    };
    let record: SavedFingerprintRecord = match serde_json::from_value(payload) {
        Ok(parsed) => parsed,
        Err(err) => return errors::management_error(400, format!("请求体格式错误：{err}")),
    };
    match fingerprint::records::upsert(db, record) {
        Ok(saved) => ok_json(json!({ "record": saved })),
        Err(message) => errors::management_error(400, message),
    }
}

/// POST /api/models/fingerprint/records/delete
pub async fn delete_record(State(state): State<ServerState>, body: Bytes) -> Response {
    let Some(db) = state.db() else {
        return errors::management_error(503, "本地数据库不可用，无法删除指纹标记");
    };
    let payload = match parse_body(&body) {
        Ok(value) => value,
        Err(err) => return errors::management_error(400, err.message),
    };
    let req: DeleteRecordRequest = match serde_json::from_value(payload) {
        Ok(parsed) => parsed,
        Err(err) => return errors::management_error(400, format!("请求体格式错误：{err}")),
    };
    match fingerprint::records::delete(db, &req.provider, &req.model) {
        Ok(deleted) => ok_json(json!({ "deleted": deleted })),
        Err(message) => errors::management_error(400, message),
    }
}
