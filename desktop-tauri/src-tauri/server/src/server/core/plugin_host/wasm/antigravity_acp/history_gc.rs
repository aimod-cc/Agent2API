//! `agy` 本地历史会话自动回收：防止 `antigravity-cli/conversations/` 与 `brain/` 在高频使用时无限增长。
//!
//! 安全约束：
//! 1. 只清理登记在网关私有 `{runtime_root}/made-sessions.json` 中的会话；
//! 2. 正在进程池中活跃的会话（`held_ids`）永不删除；
//! 3. 同时检查登记时间与磁盘文件最后修改时间（均早于 48 小时才删除）；
//! 4. 校验目标路径严格位于账号隔离目录内部，绝不跟随或删除符号链接。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

const HISTORY_TTL_MS: i64 = 48 * 60 * 60 * 1000;
const PRUNE_MIN_GAP_MS: i64 = 60 * 60 * 1000;
const MADE_SESSIONS_FILE: &str = "made-sessions.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct MadeEntry {
    dir: String,
    at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct MadeStore {
    version: u32,
    #[serde(default)]
    pruned_at: i64,
    #[serde(default)]
    sessions: HashMap<String, MadeEntry>,
}

impl Default for MadeStore {
    fn default() -> Self {
        Self {
            version: 1,
            pruned_at: 0,
            sessions: HashMap::new(),
        }
    }
}

fn state_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn store_path() -> PathBuf {
    super::profile::runtime_root().join(MADE_SESSIONS_FILE)
}

fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

/// 登记网关新打开或刚复用的 `agy` 会话，供后续超过 48 小时后回收其本地落盘文件。
pub(super) fn record_session(gemini_dir: &Path, session_id: &str) {
    if !valid_session_id(session_id) {
        return;
    }
    let agy_dir = gemini_dir.join("antigravity-cli");
    let Some(dir_str) = agy_dir.to_str().map(str::to_string) else {
        return;
    };
    let sid = session_id.to_string();
    let now = crate::server::logging::now_ms();
    crate::spawn_task(async move {
        let _ = tokio::task::spawn_blocking(move || {
            let _guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
            let path = store_path();
            let mut store = read_store(&path).unwrap_or_default();
            store
                .sessions
                .entry(sid)
                .and_modify(|e| {
                    if now > e.at {
                        e.at = now;
                    }
                    e.dir = dir_str.clone();
                })
                .or_insert(MadeEntry { dir: dir_str, at: now });
            let _ = write_store(&path, &store);
        })
        .await;
    });
}

/// 按需在后台清理超过 48 小时的旧历史会话（每小时最多执行一次，绝不阻塞对话路径）。
pub(super) fn maybe_prune_in_background(held_ids: HashSet<String>) {
    let now = crate::server::logging::now_ms();
    crate::spawn_task(async move {
        let _ = tokio::task::spawn_blocking(move || {
            prune_sync(&store_path(), &held_ids, now, HISTORY_TTL_MS, PRUNE_MIN_GAP_MS);
        })
        .await;
    });
}

fn read_store(path: &Path) -> Option<MadeStore> {
    let text = std::fs::read_to_string(path).ok()?;
    let parsed: MadeStore = serde_json::from_str(&text).ok()?;
    (parsed.version == 1).then_some(parsed)
}

fn write_store(path: &Path, store: &MadeStore) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec(store)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension(format!("tmp-{}", super::binary::random_hex(6)));
    std::fs::write(&tmp, &bytes)?;
    #[cfg(windows)]
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn prune_sync(
    path: &Path,
    held_ids: &HashSet<String>,
    now_ms: i64,
    ttl_ms: i64,
    min_gap_ms: i64,
) -> usize {
    if ttl_ms <= 0 {
        return 0;
    }
    let _guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut store) = read_store(path) else {
        return 0;
    };
    if store.pruned_at <= now_ms && now_ms.saturating_sub(store.pruned_at) < min_gap_ms {
        return 0;
    }
    let cutoff_ms = now_ms.saturating_sub(ttl_ms);
    let mut removed_ids = Vec::new();
    for (id, entry) in &store.sessions {
        if entry.at > cutoff_ms || held_ids.contains(id) || !valid_session_id(id) {
            continue;
        }
        if remove_session_files(Path::new(&entry.dir), id, cutoff_ms) {
            removed_ids.push(id.clone());
        }
    }
    let count = removed_ids.len();
    for id in removed_ids {
        store.sessions.remove(&id);
    }
    store.pruned_at = now_ms;
    let _ = write_store(path, &store);
    count
}

fn file_mtime_ms(meta: &std::fs::Metadata) -> Option<i64> {
    let dur = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(dur.as_millis()).ok()
}

fn real_inside(root: &Path, child: &str) -> Option<PathBuf> {
    let target = root.join(child);
    if !target.exists() {
        return None;
    }
    let real = std::fs::canonicalize(&target).ok()?;
    real.starts_with(root).then_some(real)
}

/// 删除单条过期会话对应的 `conversations/<id>*` 与 `brain/<id>`；返回 true 表示文件已清理或本就不存在。
fn remove_session_files(agy_dir: &Path, session_id: &str, cutoff_ms: i64) -> bool {
    if !agy_dir.is_absolute() || !valid_session_id(session_id) {
        return false;
    }
    let root = match std::fs::canonicalize(agy_dir) {
        Ok(r) => r,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return true,
        Err(_) => return false,
    };

    let mut targets: Vec<(PathBuf, bool)> = Vec::new();
    if let Some(conv_dir) = real_inside(&root, "conversations") {
        if let Ok(entries) = std::fs::read_dir(&conv_dir) {
            let prefix = format!("{session_id}.");
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                if name_str != session_id && !name_str.starts_with(&prefix) {
                    continue;
                }
                let p = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&p) else {
                    return false;
                };
                if meta.file_type().is_symlink() {
                    return false;
                }
                if file_mtime_ms(&meta).is_none_or(|m| m > cutoff_ms) {
                    return false;
                }
                targets.push((p, meta.is_dir()));
            }
        }
    }
    if let Some(brain_dir) = real_inside(&root, "brain") {
        let p = brain_dir.join(session_id);
        match std::fs::symlink_metadata(&p) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return false;
                }
                if file_mtime_ms(&meta).is_none_or(|m| m > cutoff_ms) {
                    return false;
                }
                targets.push((p, meta.is_dir()));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }

    for (target, is_dir) in targets {
        let Ok(real) = std::fs::canonicalize(&target) else {
            continue;
        };
        if !real.starts_with(&root) {
            return false;
        }
        let res = if is_dir {
            std::fs::remove_dir_all(&target)
        } else {
            std::fs::remove_file(&target)
        };
        if res.is_err() {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prunes_expired_sessions_and_keeps_held_ones() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let agy_dir = tmp.path().join("antigravity-cli");
        let conv = agy_dir.join("conversations");
        let brain_old = agy_dir.join("brain").join("sess-old-1");
        let brain_held = agy_dir.join("brain").join("sess-held-1");
        std::fs::create_dir_all(&conv).unwrap();
        std::fs::create_dir_all(&brain_old).unwrap();
        std::fs::create_dir_all(&brain_held).unwrap();
        std::fs::write(conv.join("sess-old-1.db"), b"old").unwrap();
        std::fs::write(conv.join("sess-held-1.db"), b"held").unwrap();
        std::fs::write(brain_old.join("out.txt"), b"x").unwrap();

        let store_file = tmp.path().join("made-sessions.json");
        let mut store = MadeStore::default();
        store.sessions.insert(
            "sess-old-1".into(),
            MadeEntry {
                dir: agy_dir.to_string_lossy().into_owned(),
                at: 1_000,
            },
        );
        store.sessions.insert(
            "sess-held-1".into(),
            MadeEntry {
                dir: agy_dir.to_string_lossy().into_owned(),
                at: 1_000,
            },
        );
        write_store(&store_file, &store).unwrap();

        let mut held = HashSet::new();
        held.insert("sess-held-1".to_string());
        // 使用足够大的未来时刻让新创建的临时文件也早于 cutoff
        let future_now = crate::server::logging::now_ms() + HISTORY_TTL_MS + 60_000;
        let pruned = prune_sync(&store_file, &held, future_now, HISTORY_TTL_MS, 0);
        assert_eq!(pruned, 1);
        assert!(!conv.join("sess-old-1.db").exists());
        assert!(!brain_old.exists());
        assert!(conv.join("sess-held-1.db").exists());
        assert!(brain_held.exists());
    }
}
