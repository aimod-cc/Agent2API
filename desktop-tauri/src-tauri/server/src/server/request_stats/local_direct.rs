use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{Duration as ChronoDuration, NaiveDate};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use super::aggregate::{fold_into_daily, rebuild_day};
use super::clock::{date_key, day_of, local_midnight_ms};
use super::record::{DailyEntry, NewRequestEntry, RequestEntry, ORIGIN_GATEWAY, ORIGIN_LOCAL_DIRECT};
use super::{daily, sql, RequestStats};

/// 本机直连请求在数据库中的轻量定位索引：只存会话/步骤与本机路径指针，不存对话正文。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalDirectRef {
    pub request_id: String,
    pub agent_id: String,
    pub root_kind: String,
    pub source_key: String,
    pub conversation_id: String,
    pub conversation_title: String,
    pub workspace_uri: String,
    pub db_path: String,
    pub transcript_path: String,
    pub step_index: i64,
    pub response_id: String,
    pub ts: i64,
    pub created_at: i64,
    /// 来源设备唯一标识：空串代表服务器本机采集，非空代表远程桌面客户端上报。
    #[serde(default)]
    pub device_id: String,
    /// 来源设备可读名称（如电脑主机名），仅用于展示与跨机预览提示。
    #[serde(default)]
    pub device_name: String,
}

/// 单个本地数据源文件的增量扫描水位。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalDirectFileState {
    pub file_path: String,
    pub agent_id: String,
    pub mtime_ms: i64,
    pub size_bytes: i64,
    pub last_step_idx: i64,
    pub updated_at: i64,
}

/// 准备写入请求库的一条本机直连记录及其索引信息。
#[derive(Clone, Debug)]
pub struct LocalDirectIngestItem {
    pub entry: NewRequestEntry,
    pub reference: LocalDirectRef,
}

/// 批量导入统计。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalDirectIngestReport {
    pub inserted: usize,
    pub deduped_existing: usize,
    pub deduped_gateway: usize,
}

/// 每个本机直连 Agent 在库中的已导入统计摘要。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalDirectAgentStats {
    pub requests: i64,
    pub total_tokens: i64,
    pub last_ts: Option<i64>,
}

/// 待补全思考等级的历史本机直连请求定位条目。
#[derive(Clone, Debug)]
pub struct LocalDirectReasoningCandidate {
    pub row_id: i64,
    pub db_path: String,
    pub transcript_path: String,
    pub step_index: i64,
    pub response_id: String,
    pub model: String,
}

const GATEWAY_DEDUP_WINDOW_MS: i64 = 180_000;
const ZERO_TOKEN_DEDUP_WINDOW_MS: i64 = 15_000;
/// 覆盖超长单轮生成耗时（最长 30 分钟），防止请求开始时刻与客户端日志结束时刻间隔超 3 分钟而漏过去重。
const MAX_GATEWAY_SPAN_LOOKBACK_MS: i64 = 30 * 60 * 1000;

struct GatewayCandidate {
    ts: i64,
    duration_ms: i64,
    model: String,
    upstream_model: String,
    client_model: String,
    prompt_tokens: i64,
    completion_tokens: i64,
    cache_read_tokens: i64,
    cache_creation_tokens: i64,
}

pub(super) fn has_local_direct_requests(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM requests WHERE origin = ?1 AND is_test = 0 LIMIT 1)",
        params![ORIGIN_LOCAL_DIRECT],
        |row| row.get::<_, i64>(0),
    )
    .unwrap_or(0)
        != 0
}

pub(super) fn select_ref_by_request_id(
    conn: &Connection,
    id: &str,
) -> rusqlite::Result<Option<LocalDirectRef>> {
    let mut stmt = conn.prepare(
        "SELECT request_id, agent_id, root_kind, source_key, conversation_id, \
         conversation_title, workspace_uri, db_path, transcript_path, step_index, \
         response_id, ts, created_at, device_id, device_name \
         FROM local_direct_refs WHERE request_id = ?1 LIMIT 1",
    )?;
    let mut rows = stmt.query(params![id])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    Ok(Some(decode_ref(row)?))
}

/// 批量按 `request_id` 查询本机直连请求的来源设备标识与名称（供请求日志分页渲染使用）。
pub(super) fn select_devices_by_request_ids(
    conn: &Connection,
    request_ids: &[&str],
) -> rusqlite::Result<HashMap<String, (String, String)>> {
    let mut unique: Vec<&str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for id in request_ids {
        let trimmed = id.trim();
        if !trimmed.is_empty() && seen.insert(trimmed) {
            unique.push(trimmed);
        }
    }
    let mut out = HashMap::new();
    if unique.is_empty() {
        return Ok(out);
    }
    for chunk in unique.chunks(400) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT request_id, device_id, device_name \
             FROM local_direct_refs WHERE request_id IN ({placeholders})"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter().copied()))?;
        while let Some(row) = rows.next()? {
            let req_id: String = row.get(0)?;
            let device_id: String = row.get(1)?;
            let device_name: String = row.get(2)?;
            out.insert(req_id, (device_id, device_name));
        }
    }
    Ok(out)
}

fn decode_ref(row: &rusqlite::Row<'_>) -> rusqlite::Result<LocalDirectRef> {
    Ok(LocalDirectRef {
        request_id: row.get(0)?,
        agent_id: row.get(1)?,
        root_kind: row.get(2)?,
        source_key: row.get(3)?,
        conversation_id: row.get(4)?,
        conversation_title: row.get(5)?,
        workspace_uri: row.get(6)?,
        db_path: row.get(7)?,
        transcript_path: row.get(8)?,
        step_index: row.get(9)?,
        response_id: row.get(10)?,
        ts: row.get(11)?,
        created_at: row.get(12)?,
        device_id: row.get(13)?,
        device_name: row.get(14)?,
    })
}

fn normalize_model_key(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return String::new();
    }
    let after_slash = lower.rsplit('/').next().unwrap_or(&lower);
    let before_colon = after_slash.split(':').next().unwrap_or(after_slash);
    let stripped = before_colon
        .strip_suffix("-thinking")
        .unwrap_or(before_colon);
    if let Some(pos) = stripped.rfind('-') {
        let suffix = &stripped[pos + 1..];
        if (suffix.len() == 1 && suffix.chars().all(|ch| ch.is_ascii_lowercase()))
            || (suffix.len() == 8 && suffix.chars().all(|ch| ch.is_ascii_digit()))
        {
            return stripped[..pos].to_string();
        }
    }
    stripped.to_string()
}

fn models_compatible(entry: &RequestEntry, cand: &GatewayCandidate) -> bool {
    let local_names = [
        normalize_model_key(&entry.model),
        normalize_model_key(&entry.upstream_model),
    ];
    let gw_names = [
        normalize_model_key(&cand.model),
        normalize_model_key(&cand.upstream_model),
        normalize_model_key(&cand.client_model),
    ];
    for local in local_names.iter().filter(|name| !name.is_empty()) {
        for gw in gw_names.iter().filter(|name| !name.is_empty()) {
            if local == gw || local.contains(gw.as_str()) || gw.contains(local.as_str()) {
                return true;
            }
        }
    }
    local_names.iter().all(String::is_empty) || gw_names.iter().all(String::is_empty)
}

fn normalize_file_state_path(raw: &str) -> String {
    #[cfg(windows)]
    {
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
        raw.to_string()
    }
    #[cfg(not(windows))]
    {
        raw.to_string()
    }
}

fn matches_existing_gateway(conn: &Connection, entry: &RequestEntry) -> rusqlite::Result<bool> {
    let window = if entry.prompt_tokens == 0 && entry.completion_tokens == 0 {
        ZERO_TOKEN_DEDUP_WINDOW_MS
    } else {
        GATEWAY_DEDUP_WINDOW_MS
    };
    let from_ts = entry
        .ts
        .saturating_sub(window.saturating_add(MAX_GATEWAY_SPAN_LOOKBACK_MS));
    let to_ts = entry.ts.saturating_add(window);
    let mut stmt = conn.prepare_cached(
        "SELECT ts, duration_ms, model, upstream_model, client_model, prompt_tokens, completion_tokens, \
         cache_read_tokens, cache_creation_tokens \
         FROM requests \
         WHERE origin = ?1 AND ts >= ?2 AND ts <= ?3 AND status <> 0 AND is_test = 0",
    )?;
    let mut rows = stmt.query(params![ORIGIN_GATEWAY, from_ts, to_ts])?;
    let local_uncached = (entry.prompt_tokens - entry.cache_read_tokens - entry.cache_creation_tokens).max(0);
    while let Some(row) = rows.next()? {
        let cand = GatewayCandidate {
            ts: row.get(0)?,
            duration_ms: row.get::<_, i64>(1)?.clamp(0, MAX_GATEWAY_SPAN_LOOKBACK_MS),
            model: row.get(2)?,
            upstream_model: row.get(3)?,
            client_model: row.get(4)?,
            prompt_tokens: row.get(5)?,
            completion_tokens: row.get(6)?,
            cache_read_tokens: row.get(7)?,
            cache_creation_tokens: row.get(8)?,
        };
        // 将本机日志时刻与网关请求的 [开始时刻, 结束时刻] 区间求距离，避免超长单轮生成躲过去重。
        let cand_end = cand.ts.saturating_add(cand.duration_ms);
        let time_gap = if entry.ts < cand.ts {
            cand.ts - entry.ts
        } else if entry.ts > cand_end {
            entry.ts - cand_end
        } else {
            0
        };
        if time_gap > window {
            continue;
        }
        if !models_compatible(entry, &cand) {
            continue;
        }
        if entry.prompt_tokens == 0 && entry.completion_tokens == 0 {
            if cand.prompt_tokens == 0 && cand.completion_tokens == 0 {
                return Ok(true);
            }
            continue;
        }
        if entry.prompt_tokens == 0 && entry.completion_tokens > 0 {
            if time_gap <= 30_000
                && cand.completion_tokens.abs_diff(entry.completion_tokens) <= 4
            {
                return Ok(true);
            }
            continue;
        }
        if cand.completion_tokens.abs_diff(entry.completion_tokens) > 8 {
            continue;
        }
        let cand_uncached = (cand.prompt_tokens - cand.cache_read_tokens - cand.cache_creation_tokens).max(0);
        let prompt_matches = cand.prompt_tokens.abs_diff(entry.prompt_tokens) <= 32
            || cand_uncached.abs_diff(local_uncached) <= 32;
        if !prompt_matches {
            continue;
        }
        let cache_matches = cand.cache_read_tokens.abs_diff(entry.cache_read_tokens) <= 32
            || cand.cache_read_tokens == 0
            || entry.cache_read_tokens == 0;
        if cache_matches {
            return Ok(true);
        }
    }
    Ok(false)
}

impl RequestStats {
    /// 读取指定 Agent 的文件扫描水位表（Windows 下自动剥离历史 `\\?\` 扩展前缀并合并取最新水位）。
    pub fn local_direct_file_states(&self, agent_id: &str) -> HashMap<String, LocalDirectFileState> {
        let guard = self.guard();
        self.with_conn(&guard, |conn| {
            let mut stmt = conn.prepare(
                "SELECT file_path, agent_id, mtime_ms, size_bytes, last_step_idx, updated_at \
                 FROM local_direct_files WHERE agent_id = ?1",
            )?;
            let mut rows = stmt.query(params![agent_id])?;
            let mut out: HashMap<String, LocalDirectFileState> = HashMap::new();
            while let Some(row) = rows.next()? {
                let raw_path: String = row.get(0)?;
                let norm_path = normalize_file_state_path(&raw_path);
                let state = LocalDirectFileState {
                    file_path: norm_path.clone(),
                    agent_id: row.get(1)?,
                    mtime_ms: row.get(2)?,
                    size_bytes: row.get(3)?,
                    last_step_idx: row.get(4)?,
                    updated_at: row.get(5)?,
                };
                match out.get_mut(&norm_path) {
                    Some(prev) => {
                        if state.updated_at > prev.updated_at
                            || (state.updated_at == prev.updated_at
                                && state.last_step_idx > prev.last_step_idx)
                        {
                            let max_step = prev.last_step_idx.max(state.last_step_idx);
                            *prev = state;
                            prev.last_step_idx = max_step;
                        } else {
                            prev.last_step_idx = prev.last_step_idx.max(state.last_step_idx);
                        }
                    }
                    None => {
                        out.insert(norm_path, state);
                    }
                }
            }
            Ok(out)
        })
        .unwrap_or_default()
    }

    /// 重置扫描水位（「重扫全部历史」时调用；不会删除已经存在的请求，通过 source_key 自动去重）。
    pub fn clear_local_direct_file_states(&self, agent_id: Option<&str>) {
        let guard = self.guard();
        let _ = self.with_conn_mut(&guard, |conn| {
            match agent_id.map(str::trim).filter(|id| !id.is_empty()) {
                Some(id) => conn.execute("DELETE FROM local_direct_files WHERE agent_id = ?1", params![id])?,
                None => conn.execute("DELETE FROM local_direct_files", [])?,
            };
            Ok(())
        });
    }

    /// 汇总本机服务端每个采集 Agent 的已入库条数与最近活动时间。
    pub fn local_direct_agent_stats(&self) -> HashMap<String, LocalDirectAgentStats> {
        self.local_direct_agent_stats_for_device("")
    }

    /// 按来源设备标识汇总各采集 Agent 的已入库条数与最近活动时间（空串为服务端本机）。
    pub fn local_direct_agent_stats_for_device(
        &self,
        device_id: &str,
    ) -> HashMap<String, LocalDirectAgentStats> {
        let guard = self.guard();
        let target_device = device_id.trim().to_string();
        self.with_conn(&guard, |conn| {
            let mut stmt = conn.prepare(
                "SELECT l.agent_id, COUNT(*), COALESCE(SUM(r.total_tokens), 0), MAX(r.ts) \
                 FROM local_direct_refs l \
                 JOIN requests r ON r.id = l.request_id \
                 WHERE l.device_id = ?1 \
                 GROUP BY l.agent_id",
            )?;
            let mut rows = stmt.query(params![target_device])?;
            let mut out = HashMap::new();
            while let Some(row) = rows.next()? {
                let agent_id: String = row.get(0)?;
                out.insert(
                    agent_id,
                    LocalDirectAgentStats {
                        requests: row.get(1)?,
                        total_tokens: row.get(2)?,
                        last_ts: row.get(3)?,
                    },
                );
            }
            Ok(out)
        })
        .unwrap_or_default()
    }

    /// 同步更新指定客户端设备在历史本机直连记录中的展示别名。
    pub fn rename_local_direct_device(
        &self,
        device_id: &str,
        device_name: &str,
    ) -> Result<usize, String> {
        let target_id = device_id.trim().to_string();
        if target_id.is_empty() {
            return Err("缺少有效的 deviceId".to_string());
        }
        let target_name = device_name.trim().to_string();
        let guard = self.guard();
        self.with_conn_mut(&guard, |conn| {
            conn.execute(
                "UPDATE local_direct_refs SET device_name = ?1 WHERE device_id = ?2",
                params![target_name, target_id],
            )
        })
        .ok_or_else(|| "数据库不可用，无法更新设备名称".to_string())
    }

    /// 按 request rowId 或请求 id 读取本机直连索引，用于详情页按需读取本地对话文件。
    pub fn local_direct_ref_by_request(
        &self,
        row_id: Option<i64>,
        id: Option<&str>,
    ) -> Option<LocalDirectRef> {
        let guard = self.guard();
        self.with_conn(&guard, |conn| {
            if let Some(rid) = row_id.filter(|v| *v > 0) {
                let req_id: Option<String> = conn
                    .query_row("SELECT id FROM requests WHERE row_id = ?1 LIMIT 1", params![rid], |row| row.get(0))
                    .ok();
                if let Some(req_id) = req_id.filter(|v| !v.is_empty()) {
                    return select_ref_by_request_id(conn, &req_id);
                }
            }
            if let Some(req_id) = id.map(str::trim).filter(|v| !v.is_empty()) {
                return select_ref_by_request_id(conn, req_id);
            }
            Ok(None)
        })
        .flatten()
    }

    /// 查询缺少思考等级的指定采集插件历史本机直连请求，供后台原地补全使用。
    pub fn list_missing_reasoning(&self, agent_id: &str) -> Vec<LocalDirectReasoningCandidate> {
        let guard = self.guard();
        self.with_conn(&guard, |conn| {
            let mut stmt = conn.prepare(
                "SELECT r.row_id, l.db_path, l.transcript_path, l.step_index, l.response_id, r.model \
                 FROM local_direct_refs l \
                 JOIN requests r ON r.id = l.request_id \
                 WHERE l.agent_id = ?1 \
                   AND l.device_id = '' \
                   AND r.origin = ?2 \
                   AND r.client_reasoning = '' \
                   AND r.upstream_reasoning = '' \
                 ORDER BY r.row_id ASC",
            )?;
            let mut rows = stmt.query(params![agent_id, ORIGIN_LOCAL_DIRECT])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                out.push(LocalDirectReasoningCandidate {
                    row_id: row.get(0)?,
                    db_path: row.get(1)?,
                    transcript_path: row.get(2)?,
                    step_index: row.get(3)?,
                    response_id: row.get(4)?,
                    model: row.get(5)?,
                });
            }
            Ok(out)
        })
        .unwrap_or_default()
    }

    /// 按主键 `row_id` 升序分批原地回填历史本机直连请求的思考等级（单批 500 行、批次间释放锁，避免长时间占用数据库）。
    pub fn apply_local_direct_reasoning_updates(&self, updates: &[(i64, String)]) -> usize {
        if updates.is_empty() {
            return 0;
        }
        const BATCH_SIZE: usize = 500;
        let mut sorted: Vec<(i64, &str)> = updates
            .iter()
            .filter_map(|(row_id, reasoning)| {
                let level = reasoning.trim();
                (*row_id > 0 && !level.is_empty()).then_some((*row_id, level))
            })
            .collect();
        if sorted.is_empty() {
            return 0;
        }
        sorted.sort_unstable_by_key(|(row_id, _)| *row_id);

        let mut total_updated = 0usize;
        for chunk in sorted.chunks(BATCH_SIZE) {
            let guard = self.guard();
            let batch_changed = self
                .with_conn_mut(&guard, |conn| {
                    let tx = conn.transaction()?;
                    let mut changed = 0usize;
                    {
                        let mut stmt = tx.prepare(
                            "UPDATE requests \
                             SET client_reasoning = CASE WHEN client_reasoning = '' THEN ?1 ELSE client_reasoning END, \
                                 upstream_reasoning = CASE WHEN upstream_reasoning = '' THEN ?1 ELSE upstream_reasoning END \
                             WHERE row_id = ?2 AND origin = ?3 \
                               AND (client_reasoning = '' OR upstream_reasoning = '')",
                        )?;
                        for &(row_id, level) in chunk {
                            changed += stmt.execute(params![level, row_id, ORIGIN_LOCAL_DIRECT])?;
                        }
                    }
                    tx.commit()?;
                    Ok(changed)
                })
                .unwrap_or(0);
            total_updated += batch_changed;
        }

        if total_updated > 0 {
            crate::server::core::panel_events::notify_requests();
        }
        total_updated
    }

    /// 分批短事务写入本机直连请求、指针引用、日报聚合与扫描水位，自动双重去重并避免长时间占锁阻塞网关。
    pub fn ingest_local_direct(
        &self,
        items: Vec<LocalDirectIngestItem>,
        file_updates: &[LocalDirectFileState],
    ) -> Option<LocalDirectIngestReport> {
        if items.is_empty() && file_updates.is_empty() {
            return Some(LocalDirectIngestReport::default());
        }
        // 在拿数据库锁前完成条目归一化与计价，避免与其它锁嵌套。
        let normalized: Vec<(RequestEntry, LocalDirectRef)> = items
            .into_iter()
            .map(|mut item| {
                item.entry.origin = ORIGIN_LOCAL_DIRECT.to_string();
                let mut entry = item.entry.normalize();
                entry.origin = ORIGIN_LOCAL_DIRECT.to_string();
                (entry, item.reference)
            })
            .collect();

        const INGEST_CHUNK_SIZE: usize = 100;
        let mut total_report = LocalDirectIngestReport::default();
        let mut total_updated_existing = 0usize;
        let mut seen_keys: HashSet<String> = HashSet::with_capacity(normalized.len());

        let chunks: Vec<&[(RequestEntry, LocalDirectRef)]> = if normalized.is_empty() {
            vec![&[]]
        } else {
            normalized.chunks(INGEST_CHUNK_SIZE).collect()
        };
        let last_chunk_idx = chunks.len().saturating_sub(1);

        for (chunk_idx, chunk) in chunks.into_iter().enumerate() {
            let write_files = chunk_idx == last_chunk_idx && !file_updates.is_empty();
            let step = {
                let guard = self.guard();
                self.with_conn_mut(&guard, |conn| {
                    let tx = conn.transaction()?;
                    let mut report = LocalDirectIngestReport::default();
                    let mut updated_existing = 0usize;
                    let mut repaired_models = 0usize;
                    let mut dirty_days: BTreeMap<String, DailyEntry> = BTreeMap::new();
                    let mut repaired_days: BTreeSet<NaiveDate> = BTreeSet::new();
                    let mut inserted_entries: Vec<RequestEntry> = Vec::new();
                    let mut inserted_filters: Vec<(String, String, String, String, String)> = Vec::new();

                    for (entry, reference) in chunk {
                        if reference.source_key.is_empty()
                            || entry.id.is_empty()
                            || !seen_keys.insert(reference.source_key.clone())
                        {
                            report.deduped_existing += 1;
                            continue;
                        }
                        let existing_request_id =
                            find_existing_local_direct_request_id(&tx, &reference.source_key, &entry.id)?;
                        if let Some(existing_id) = existing_request_id {
                            if !entry.client_reasoning.is_empty()
                                || !entry.upstream_reasoning.is_empty()
                                || !entry.client_protocol.is_empty()
                                || !entry.upstream_protocol.is_empty()
                                || !is_placeholder_local_direct_model(
                                    &entry.model,
                                    &entry.provider,
                                    &reference.agent_id,
                                )
                            {
                                let (changed, model_repaired, days) =
                                    backfill_existing_fields_by_id(
                                        &tx,
                                        &existing_id,
                                        &reference.agent_id,
                                        entry,
                                    )?;
                                updated_existing += changed;
                                repaired_models += model_repaired;
                                repaired_days.extend(days);
                            }
                            report.deduped_existing += 1;
                            continue;
                        }
                        if matches_existing_gateway(&tx, entry)? {
                            report.deduped_gateway += 1;
                            continue;
                        }

                        sql::insert_request(&tx, entry)?;
                        tx.execute(
                            "INSERT INTO local_direct_refs \
                             (request_id, agent_id, root_kind, source_key, conversation_id, \
                              conversation_title, workspace_uri, db_path, transcript_path, \
                              step_index, response_id, ts, created_at, device_id, device_name) \
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                            params![
                                reference.request_id,
                                reference.agent_id,
                                reference.root_kind,
                                reference.source_key,
                                reference.conversation_id,
                                reference.conversation_title,
                                reference.workspace_uri,
                                reference.db_path,
                                reference.transcript_path,
                                reference.step_index,
                                reference.response_id,
                                reference.ts,
                                reference.created_at,
                                reference.device_id,
                                reference.device_name,
                            ],
                        )?;

                        if !entry.is_test && entry.status != 0 {
                            let key = date_key(day_of(entry.ts));
                            let day = match dirty_days.get_mut(&key) {
                                Some(existing) => existing,
                                None => {
                                    let loaded = daily::select_daily_row(&tx, &key)?
                                        .unwrap_or_else(|| DailyEntry::new(key.clone()));
                                    dirty_days.entry(key).or_insert(loaded)
                                }
                            };
                            fold_into_daily(day, entry);
                            inserted_entries.push(entry.clone());
                        }
                        inserted_filters.push((
                            entry.model.clone(),
                            entry.upstream_model.clone(),
                            entry.provider.clone(),
                            entry.source.client.clone(),
                            entry.source.api_key.filter_value(),
                        ));
                        report.inserted += 1;
                    }

                    for day in dirty_days.values() {
                        daily::upsert_daily(&tx, day)?;
                    }

                    for day in &repaired_days {
                        let key = date_key(*day);
                        let aggregate_requests = daily::request_count(&tx, &key)?;
                        if aggregate_requests > 0 {
                            let start = local_midnight_ms(*day);
                            let end = local_midnight_ms(*day + ChronoDuration::days(1))
                                .saturating_sub(1);
                            let non_test_count: i64 = tx.query_row(
                                "SELECT COUNT(*) FROM requests \
                                 WHERE ts >= ?1 AND ts <= ?2 AND is_test = 0 AND status <> 0",
                                params![start, end],
                                |row| row.get(0),
                            )?;
                            if non_test_count >= aggregate_requests {
                                rebuild_day(&tx, *day)?;
                            }
                        }
                    }

                    if write_files {
                        let mut file_stmt = tx.prepare_cached(
                            "INSERT INTO local_direct_files \
                             (file_path, agent_id, mtime_ms, size_bytes, last_step_idx, updated_at) \
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                             ON CONFLICT(file_path) DO UPDATE SET \
                               agent_id = excluded.agent_id, \
                               mtime_ms = excluded.mtime_ms, \
                               size_bytes = excluded.size_bytes, \
                               last_step_idx = MAX(local_direct_files.last_step_idx, excluded.last_step_idx), \
                               updated_at = excluded.updated_at",
                        )?;
                        for file in file_updates {
                            let norm_path = normalize_file_state_path(&file.file_path);
                            file_stmt.execute(params![
                                norm_path,
                                file.agent_id,
                                file.mtime_ms,
                                file.size_bytes,
                                file.last_step_idx,
                                file.updated_at,
                            ])?;
                            #[cfg(windows)]
                            if !norm_path.starts_with(r"\\") {
                                let verbatim = format!(r"\\?\{norm_path}");
                                let mut del_stmt = tx.prepare_cached(
                                    "DELETE FROM local_direct_files WHERE file_path = ?1",
                                )?;
                                let _ = del_stmt.execute(params![verbatim]);
                            }
                        }
                    }

                    tx.commit()?;
                    Ok((
                        report,
                        updated_existing,
                        repaired_models,
                        inserted_entries,
                        inserted_filters,
                    ))
                })
            };

            let (rep, upd, repaired_models, inserted_entries, inserted_filters) = step?;
            if rep.inserted > 0 || repaired_models > 0 {
                self.counts.invalidate();
            }
            if repaired_models > 0 {
                self.origin_daily_cache.invalidate();
                self.filters_cache.invalidate();
            } else {
                self.origin_daily_cache.note_recorded_many(&inserted_entries);
                for (model, upstream_model, provider, client, api_key) in &inserted_filters {
                    self.filters_cache
                        .note_written(model, upstream_model, provider, client, api_key);
                }
            }
            total_report.inserted += rep.inserted;
            total_report.deduped_existing += rep.deduped_existing;
            total_report.deduped_gateway += rep.deduped_gateway;
            total_updated_existing += upd;
            if chunk_idx < last_chunk_idx {
                std::thread::yield_now();
            }
        }

        if total_report.inserted > 0 || total_updated_existing > 0 {
            crate::server::core::panel_events::notify_requests();
        }
        Some(total_report)
    }
}

fn find_existing_local_direct_request_id(
    conn: &Connection,
    source_key: &str,
    request_id: &str,
) -> rusqlite::Result<Option<String>> {
    {
        let mut by_key = conn.prepare_cached(
            "SELECT request_id FROM local_direct_refs WHERE source_key = ?1 LIMIT 1",
        )?;
        let mut rows = by_key.query(params![source_key])?;
        if let Some(row) = rows.next()? {
            return Ok(Some(row.get(0)?));
        }
    }
    let mut by_id = conn.prepare_cached(
        "SELECT request_id FROM local_direct_refs WHERE request_id = ?1 LIMIT 1",
    )?;
    let mut rows = by_id.query(params![request_id])?;
    match rows.next()? {
        Some(row) => Ok(Some(row.get(0)?)),
        None => Ok(None),
    }
}

/// 判断本机直连记录的模型名是否为采集失败时落库的占位值（空串、提供商名或采集插件 ID，如 `antigravity`）。
fn is_placeholder_local_direct_model(model: &str, provider: &str, agent_id: &str) -> bool {
    let m = model.trim();
    if m.is_empty() {
        return true;
    }
    let p = provider.trim();
    if !p.is_empty() && m.eq_ignore_ascii_case(p) {
        return true;
    }
    let a = agent_id.trim();
    !a.is_empty() && m.eq_ignore_ascii_case(a)
}

/// 先按 `idx_requests_id`（仅带 `id = ?1`，绝不把 `origin` 放进 WHERE 以免 SQLite 误选 `idx_requests_origin_ts`
/// 对两万多条本机直连大记录做全表扫）定位主键 `row_id`，仅在思考等级/协议为空或历史模型为占位值
/// （如 `antigravity`）时按主键原地修复，返回 `(更新行数, 修复模型行数, 受影响的自然日)`。
fn backfill_existing_fields_by_id(
    conn: &Connection,
    existing_id: &str,
    agent_id: &str,
    entry: &RequestEntry,
) -> rusqlite::Result<(usize, usize, Vec<NaiveDate>)> {
    let incoming_real_model =
        !is_placeholder_local_direct_model(&entry.model, &entry.provider, agent_id);
    let mut meta_targets: Vec<i64> = Vec::new();
    let mut model_targets: Vec<(i64, String, String, Option<NaiveDate>)> = Vec::new();

    {
        let mut sel = conn.prepare_cached(
            "SELECT row_id, origin, provider, model, client_model, upstream_model, \
                    client_reasoning, upstream_reasoning, client_protocol, upstream_protocol, \
                    ts, is_test, status \
             FROM requests WHERE id = ?1",
        )?;
        let mut rows = sel.query(params![existing_id])?;
        while let Some(row) = rows.next()? {
            let row_id: i64 = row.get(0)?;
            let origin: String = row.get(1)?;
            if origin != ORIGIN_LOCAL_DIRECT {
                continue;
            }
            let cur_provider: String = row.get(2)?;
            let cur_model: String = row.get(3)?;
            let cur_client_model: String = row.get(4)?;
            let cur_upstream_model: String = row.get(5)?;
            let cur_client_r: String = row.get(6)?;
            let cur_upstream_r: String = row.get(7)?;
            let cur_client_p: String = row.get(8)?;
            let cur_upstream_p: String = row.get(9)?;
            let cur_ts: i64 = row.get(10)?;
            let cur_is_test: i64 = row.get(11)?;
            let cur_status: i64 = row.get(12)?;

            let needs_model_repair = incoming_real_model
                && is_placeholder_local_direct_model(&cur_model, &cur_provider, agent_id);
            if needs_model_repair {
                let next_client_model =
                    if is_placeholder_local_direct_model(&cur_client_model, &cur_provider, agent_id)
                    {
                        entry.client_model.clone()
                    } else {
                        cur_client_model
                    };
                let next_upstream_model = if is_placeholder_local_direct_model(
                    &cur_upstream_model,
                    &cur_provider,
                    agent_id,
                ) {
                    entry.upstream_model.clone()
                } else {
                    cur_upstream_model
                };
                let affected_day =
                    (cur_is_test == 0 && cur_status != 0 && cur_ts > 0).then(|| day_of(cur_ts));
                model_targets.push((row_id, next_client_model, next_upstream_model, affected_day));
                continue;
            }

            if (cur_client_r.is_empty() && !entry.client_reasoning.is_empty())
                || (cur_upstream_r.is_empty() && !entry.upstream_reasoning.is_empty())
                || (cur_client_p.is_empty() && !entry.client_protocol.is_empty())
                || (cur_upstream_p.is_empty() && !entry.upstream_protocol.is_empty())
            {
                meta_targets.push(row_id);
            }
        }
    }

    let mut changed = 0usize;
    let mut repaired_models = 0usize;
    let mut affected_days = Vec::new();

    if !model_targets.is_empty() {
        let mut upd_model = conn.prepare_cached(
            "UPDATE requests \
             SET model = ?1, \
                 client_model = ?2, \
                 upstream_model = ?3, \
                 cost_usd = ?4, \
                 client_reasoning = CASE WHEN client_reasoning = '' THEN ?5 ELSE client_reasoning END, \
                 upstream_reasoning = CASE WHEN upstream_reasoning = '' THEN ?6 ELSE upstream_reasoning END, \
                 client_protocol = CASE WHEN client_protocol = '' THEN ?7 ELSE client_protocol END, \
                 upstream_protocol = CASE WHEN upstream_protocol = '' THEN ?8 ELSE upstream_protocol END \
             WHERE row_id = ?9",
        )?;
        for (row_id, next_client_model, next_upstream_model, day_opt) in model_targets {
            let n = upd_model.execute(params![
                entry.model,
                next_client_model,
                next_upstream_model,
                entry.cost_usd,
                entry.client_reasoning,
                entry.upstream_reasoning,
                entry.client_protocol,
                entry.upstream_protocol,
                row_id
            ])?;
            changed += n;
            repaired_models += n;
            if n > 0 {
                if let Some(d) = day_opt {
                    affected_days.push(d);
                }
            }
        }
    }

    if !meta_targets.is_empty() {
        let mut upd_meta = conn.prepare_cached(
            "UPDATE requests \
             SET client_reasoning = CASE WHEN client_reasoning = '' THEN ?1 ELSE client_reasoning END, \
                 upstream_reasoning = CASE WHEN upstream_reasoning = '' THEN ?2 ELSE upstream_reasoning END, \
                 client_protocol = CASE WHEN client_protocol = '' THEN ?3 ELSE client_protocol END, \
                 upstream_protocol = CASE WHEN upstream_protocol = '' THEN ?4 ELSE upstream_protocol END \
             WHERE row_id = ?5",
        )?;
        for row_id in meta_targets {
            changed += upd_meta.execute(params![
                entry.client_reasoning,
                entry.upstream_reasoning,
                entry.client_protocol,
                entry.upstream_protocol,
                row_id
            ])?;
        }
    }

    Ok((changed, repaired_models, affected_days))
}
