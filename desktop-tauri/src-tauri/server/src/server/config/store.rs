use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;

use serde_json::{Map, Value};

use crate::server::db::Db;

use super::load::{build, read_raw_checked};
use super::parse::*;
use super::*;


/// 进程内全局配置快照：所有模块共用，避免每个请求都读盘
pub(super) static CONFIG: RwLock<Option<RuntimeConfig>> = RwLock::new(None);

/// 当前内存快照是否来自「读库失败后的降级回落」。
/// 为 true 时禁止整份写回（`save_raw`），防止残缺/空快照触发 `stale_keys` 删光既有配置。
static DB_READ_DEGRADED: AtomicBool = AtomicBool::new(false);

/// 初始化全局配置（启动时调用一次；重复调用会重新读库，幂等）。
///
/// ── 签名为什么从 `init()` 改成接 `Db` ───────────────────────
/// 配置的真相来源从 `config.json` 变成了统一库的 `kv` 表，路径这件事由 `Db`
/// 唯一持有（`Db::file()`）。与 `LogStore::with_db` / `RequestStats::with_db`
/// / `AccountStore::with_db` 同一形态，各 store 的构造
/// 方式保持一致；`Option<Db>` 也一致（库打不开时仍能构造，只是降级）。
///
/// 装入时机是 `bootstrap` 里的第一件事（`Db::open` 之后、迁移之前）——
/// 为什么必须早于迁移，见 `read_raw` 的论证（日志/统计/报文三项迁移依赖它）。
/// 装入时只读一次并构造快照；**迁移跑完不必重新装入**：迁移是「把旧文件里的
/// 东西搬进库」，而快照已经从旧文件读到了同样的值（`merge_legacy`），
/// 重装只是白读一遍库。
pub fn init(db: Option<Db>) -> RuntimeConfig {
    let _update = plugin_task_grants::update_lock();
    if CONFIG_UPDATE_LOCK.is_poisoned() { model_key_source::fail_closed(); }
    // 先关闭原 Key 权威，再读库；相同内容初始化也不能恢复旧来源。
    model_key_source::before_reload();
    plugin_task_grants::before_reload();
    let db = db.filter(|db| {
        // 打不开的库句柄不该装进来（`Db` 只在打开成功时才有值，这里是防御）
        let _ = db;
        true
    });
    let _ = DB.set(db);
    let res = read_raw_checked();
    DB_READ_DEGRADED.store(res.db_read_failed, Ordering::Release);
    let (snapshot, _) = publish_reload_locked(res.raw, true);
    snapshot
}

/// 重读配置并替换内存快照（迁移跑完之后由调用点补一次）。
///
/// 为什么需要它：`init` 在迁移前后读到的值可能是**两种形态**（迁移前从旧文件
/// 回落读、迁移后从库读）。两者在正常情况下等价（迁移就是把旧文件搬进库），
/// 但迁移可能**部分失败**（某个键写不进、事务回滚），此时库里的配置与快照
/// 会有差异。迁移结束时调用一次，让快照与库对齐 —— 否则本次运行会用一份
/// 「迁移想写但没写成」的值跑，而用户下次启动看到的又是另一份。
///
/// 只在迁移真的产生过结果时才由调用点触发（`db::migrate` 的返回非空）；
/// 没有任何旧文件时不必多读一次库。
pub fn reload() -> RuntimeConfig {
    let _update = plugin_task_grants::update_lock();
    let (raw, skipped_keys) = if db().is_some() {
        match snapshot_from_db() {
            Ok((raw, skipped_keys)) => {
                DB_READ_DEGRADED.store(false, Ordering::Release);
                (raw, skipped_keys)
            }
            Err(err) => {
                if let Some(existing) = CONFIG.read().ok().and_then(|g| g.clone()) {
                    drop(_update);
                    crate::server::logging::log(
                        "[Config]",
                        &format!(
                            "⚠️ 重载配置时读取数据库失败，保留当前内存快照以避免空快照覆盖: {err}"
                        ),
                    );
                    return existing;
                }
                let res = read_raw_checked();
                DB_READ_DEGRADED.store(res.db_read_failed, Ordering::Release);
                (res.raw, Vec::new())
            }
        }
    } else {
        let res = read_raw_checked();
        DB_READ_DEGRADED.store(res.db_read_failed, Ordering::Release);
        (res.raw, Vec::new())
    };
    let (snapshot, _) = publish_reload_locked(raw, true);
    drop(_update);
    log_skipped_keys(&skipped_keys);
    snapshot
}

/// 仅在数据库已初始化且当前可读时从库重载配置并发布全新 Key 代次；
/// 库不可用时不做任何覆盖，避免回落空旧文件破坏内存配置。
pub(crate) fn try_reload_from_db() -> bool {
    let _update = plugin_task_grants::update_lock();
    if db().is_none() {
        return false;
    }
    let (raw, skipped_keys) = match snapshot_from_db() {
        Ok(result) => {
            DB_READ_DEGRADED.store(false, Ordering::Release);
            result
        }
        Err(err) => {
            drop(_update);
            crate::server::logging::log(
                "[Config]",
                &format!("⚠️ 尝试从数据库重载配置失败，保留当前内存快照: {err}"),
            );
            return false;
        }
    };
    let (_, published) = publish_reload_locked(raw, true);
    drop(_update);
    log_skipped_keys(&skipped_keys);
    published
}

fn log_skipped_keys(skipped_keys: &[String]) {
    if !skipped_keys.is_empty() {
        crate::server::logging::log(
            "[Config]",
            &format!(
                "⚠️ 读取配置时跳过异常配置键: {}",
                skipped_keys.join(", ")
            ),
        );
    }
}

fn snapshot_from_db() -> Result<(Map<String, Value>, Vec<String>), String> {
    let Some(db) = db() else {
        return Err("数据库不可用".to_string());
    };
    let snap = sql::read_snapshot(&db)?;
    let raw = if snap.migrated {
        snap.raw
    } else {
        merge_legacy(snap.raw)
    };
    Ok((raw, snap.skipped_keys))
}

fn publish_reload_locked(
    raw: Map<String, Value>,
    clear_replacement: bool,
) -> (RuntimeConfig, bool) {
    if CONFIG_UPDATE_LOCK.is_poisoned() { model_key_source::fail_closed(); }
    if clear_replacement {
        model_key_source::before_reload();
        plugin_task_grants::before_reload();
    }
    let snapshot = build(raw);
    crate::server::core::providers::catalog::invalidate();
    let published = plugin_task_grants::publish(snapshot.clone());
    if published {
        CONFIG_UPDATE_LOCK.clear_poison();
        model_key_source::republish_from_db(&snapshot, clear_replacement);
    } else {
        model_key_source::fail_closed();
    }
    crate::server::core::providers::catalog::invalidate();
    (snapshot, published)
}

pub(super) fn write_snapshot_or_recover() -> Option<RuntimeConfig> {
    if CONFIG_UPDATE_LOCK.is_poisoned() || model_key_source::is_failed() {
        model_key_source::fail_closed();
        if let Ok((raw, skipped_keys)) = snapshot_from_db() {
            let (_, published) = publish_reload_locked(raw, false);
            if published {
                DB_READ_DEGRADED.store(false, Ordering::Release);
            }
            log_skipped_keys(&skipped_keys);
        }
    }
    let snapshot = plugin_task_grants::write_snapshot();
    if snapshot.is_none() {
        model_key_source::fail_closed();
    }
    snapshot
}

/// 进程级库句柄（与 `logging` / `core::debug_traffic` 同一模式）。
///
/// `OnceLock<Option<Db>>` 而不是 `OnceLock<Db>`：`Db::open` 可能失败，而
/// `init` 的签名要接 `Option<Db>`（调用点手里就是它）—— 包在 `Option` 里让
/// 「未初始化」与「初始化了但库不可用」共用同一条取值路径（都是 `None`）。
static DB: std::sync::OnceLock<Option<Db>> = std::sync::OnceLock::new();

/// 进程级库句柄（未初始化或库不可用时为 `None`）
pub(super) fn db() -> Option<Db> {
    DB.get().and_then(|slot| slot.as_ref()).cloned()
}

pub(crate) fn shared_db() -> Option<Db> {
    db()
}

/// 读取当前生效配置的克隆。
///
/// 未初始化时按「空磁盘 + 环境变量」临时构造一份，保证任何初始化顺序都不会 panic。
/// 返回克隆而不是引用：避免调用方持有读锁跨越 await 与文件 IO。
pub fn current() -> RuntimeConfig {
    if let Ok(guard) = CONFIG.read() {
        if let Some(config) = guard.as_ref() {
            return config.clone();
        }
    }
    build(Map::new())
}

pub(crate) fn model_rules_snapshot() -> std::sync::Arc<crate::server::core::model_rules::ModelRules> {
    if let Some(rules) = CONFIG.read().ok().and_then(|config| config.as_ref().map(|config| config.model_rules.clone())) {
        return rules;
    }
    std::sync::Arc::new(crate::server::core::model_rules::ModelRules::default())
}

pub(crate) fn custom_providers_snapshot() -> std::sync::Arc<Vec<Value>> {
    if let Some(items) = CONFIG.read().ok().and_then(|config| config.as_ref().map(|config| config.custom_providers.clone())) {
        return items;
    }
    std::sync::Arc::new(Vec::new())
}

/// 在配置读锁内跑一个**只读、短小**的闭包，只借出快照的 `raw` 表（**不克隆**）。
///
/// ── 为什么需要它（与上面各 `*_enabled` 轻量读取同一动机）──────
/// `current()` 每次调用都会克隆整份 `raw`（含提示词全文那几百行）。有些读取
/// 点只想要 `raw` 里的**一两个键**，却跑在热路径上：典型是账号列表构建时
/// 按 provider 查一个自定义提供商记录里的方案字段（逐账号一次）。为它们付
/// 整份克隆的代价没必要，而逐个键写一个 `*_of()` 访问器又会让本模块认识
/// 别的模块的数据形状。
///
/// ── 闭包的约束（持有读锁，务必短小）────────────────────────
/// 闭包执行期间配置的**读锁是持有的**：写侧 `update()` 会被它挡住。因此闭包里
/// 只允许「取键、比较、拷出一两个值」这类纯内存动作 —— 不得做文件 / 网络 IO，
/// 不得再获取任何其它锁（本进程有多个 RwLock，交叉持锁是死锁的经典配方）。
///
/// 未初始化时返回 `None`（与 `current()` 回落空配置不同：这里没有可借的表，
/// 调用方按「查不到」处理）。
pub fn with_raw<R>(reader: impl FnOnce(&Map<String, Value>) -> R) -> Option<R> {
    let guard = CONFIG.read().ok()?;
    let config = guard.as_ref()?;
    Some(reader(config.raw()))
}


/// 用一个变换函数原子地更新配置（读 → 改 → 落库 → 回写内存）。
///
/// `mutate` 只改内存快照；落库由本函数统一负责，避免两处都写库。
///
/// 「原子」有两层：内存快照的替换是一次写锁（`CONFIG.write()`），而库那一侧
/// 由 `sql::write_all` 的一个事务保证（多行 UPSERT + 删除要么全成、要么全不成）。
pub(super) static CONFIG_UPDATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

enum PersistMode<'a> {
    Full,
    SingleKey(&'a str),
    ReplaceKey { write: &'a str, remove: &'a str },
}

pub(super) fn update<F>(mutate: F) -> bool
where
    F: FnOnce(&mut RuntimeConfig),
{
    apply_update(PersistMode::Full, true, mutate)
}

/// 仅改动单个配置键并直写该键，避免为简单开关重写整张 `kv` 表或抢占无关锁。
pub(super) fn update_single_key<F>(key: &str, require_usage_lock: bool, mutate: F) -> bool
where
    F: FnOnce(&mut RuntimeConfig),
{
    apply_update(PersistMode::SingleKey(key), require_usage_lock, mutate)
}

fn apply_update<F>(mode: PersistMode<'_>, require_usage_lock: bool, mutate: F) -> bool
where
    F: FnOnce(&mut RuntimeConfig),
{
    let _usage_guard = require_usage_lock.then(crate::server::core::usage_query::config::lock);
    // 读改写必须串行，否则两个模型的独立配置会互相覆盖。
    let _update_guard = plugin_task_grants::update_lock();
    let Some(mut next) = write_snapshot_or_recover() else {
        return false;
    };
    let previous = next.clone();
    let before = synced_fingerprint(&next.raw);
    mutate(&mut next);
    // CONFIG 克隆门已释放；本门撤销完成后才允许存储或新的配置发布。
    model_key_source::before_change(&previous, &next);
    plugin_task_grants::before_change(&previous.raw, &next.raw);
    if previous.raw().get(crate::server::core::model_rules::KEY_MODEL_RULES)
        != next.raw().get(crate::server::core::model_rules::KEY_MODEL_RULES) {
        next.model_rules = std::sync::Arc::new(crate::server::core::model_rules::ModelRules::from_raw(&next.raw));
    }
    if previous.raw().get(crate::server::core::custom_providers::KEY_CUSTOM_PROVIDERS)
        != next.raw().get(crate::server::core::custom_providers::KEY_CUSTOM_PROVIDERS) {
        next.custom_providers = std::sync::Arc::new(
            crate::server::core::custom_providers::parse_items_from_raw(&next.raw),
        );
    }
    let saved = match mode {
        PersistMode::SingleKey(key) => {
            save_single_key(key, next.raw.get(key).unwrap_or(&Value::Null))
        }
        PersistMode::ReplaceKey { write, remove } => {
            save_key_and_remove(write, next.raw.get(write).unwrap_or(&Value::Null), remove)
        }
        PersistMode::Full => save_raw(&next.raw),
    };
    // 先算改动后的指纹再交出所有权：`next` 要移进内存快照
    let changed = before != synced_fingerprint(&next.raw);
    let catalog_changed = crate::server::core::providers::catalog::config_changed(&previous, &next);
    if catalog_changed { crate::server::core::providers::catalog::invalidate(); }
    // 只有 CONFIG 确认发布后才能启用新 Key 代；失败永久关闭，不复活旧对象。
    let key_snapshot = next.clone();
    if plugin_task_grants::publish(next) {
        model_key_source::published(&key_snapshot, false);
    } else {
        model_key_source::fail_closed();
    }
    if catalog_changed { crate::server::core::providers::catalog::invalidate(); }
    // 云同步的自动上传：只有**同步范围内的键**真的变了才发信号。
    //
    // ── 为什么在这里而不是在 `save_raw` 里 ─────────────────────
    // `save_raw` 也被迁移等路径调用，而那些路径不该触发上传（迁移跑在启动期，
    // 远端还没配）。`update` 是「运行期改配置」的唯一入口（所有 setter 都经它），
    // 语义正好。
    //
    // ── 为什么要在改之前先算一份指纹 ───────────────────────────
    // `set_debug_mode` 这类 setter 会在「值没变」时也调 `update`（界面拨回原值）。
    // 不比对的话每次拨动都会上传一次；比对之后只有真变了才发信号。
    if changed {
        crate::server::core::cloud_sync::auto_sync::notify_change();
    }
    saved
}

/// 同步范围内 kv 键的指纹：键名 + 值的稳定序列化。
///
/// 只用于「这次 `update` 有没有改动云同步关心的内容」，因此不必是密码学哈希
/// —— 但用 sha256 可以避免把整份配置（含提示词全文）留在内存里做比较。
pub(super) fn synced_fingerprint(raw: &Map<String, Value>) -> String {
    use crate::server::core::cloud_sync::snapshot::is_synced_kv_key;
    use sha2::{Digest as _, Sha256};

    let mut hasher = Sha256::new();
    // `raw` 是 `serde_json::Map`（默认 BTreeMap），迭代顺序稳定
    for (key, value) in raw {
        if !is_synced_kv_key(key) {
            continue;
        }
        hasher.update(key.as_bytes());
        hasher.update(b"\0");
        hasher.update(value.to_string().as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

/// 把整份配置写进统一库（对应 Node 版 `saveConfig`）。
///
/// ── 与文件形态的语义差异（必须看清）─────────────────────────
/// 改造前这是「整文件覆盖」：`raw` 里没有的键自然就不在文件里了，于是
/// 「删掉一个配置项」（`set_api_key(None)` 会 `raw.remove`）能生效。
/// 进库后行是**逐键**存在的，如果只做 UPSERT，被删掉的键会留在库里 ——
/// 用户下次启动会看到刚清掉的那项又回来了。所以
/// `sql::write_all` 在同一个事务里做「逐键 UPSERT + 删掉不在 `raw` 里的配置键」，
/// 删除范围**排除** `db::schema::RESERVED_KV_KEYS`（那些是别的模块的状态）。
///
/// ── 为什么成功与否都要让内存快照生效 ────────────────────────
/// 本函数只负责落库；内存快照由调用方（`update`）在之后统一刷新。写失败
/// （库不可用、事务回滚）返回 `false`，但**本次运行内的改动仍然生效** ——
/// 与改造前「写文件失败只打日志、不中断请求」一致：失败影响的只是
/// 「重启后还在不在」，不该让正在跑的请求或被改的配置报错。
///
/// ── 日志为什么在 {@link sql::write_all} 之外打 ──────────────
/// `Db::with` 持的是**全局唯一那把连接锁**，而 `logging::log` 的入库那一路
/// 要往同一个库写 `logs` 表 —— `std::sync::Mutex` 不可重入，在闭包里打日志
/// 等于当场死锁。所以 `write_all` 只把 `Result` 交出来，这里在锁外记
/// （与日志库的处置相同）。
///
/// 注意本函数**在日志库初始化之前就可能被调用**（`bootstrap` 里
/// `config::init` 早于 `logging::init_store`）：那时 `logging::log` 的入库
/// 那一路会静默丢弃，只剩控制台 —— 这也正是它该用的通道（`console_line`
/// 与 `log` 的控制台部分是同一个输出）。
fn persist_write(result: Result<(), String>) -> bool {
    match result {
        Ok(()) => true,
        Err(error) => {
            crate::server::logging::log("[Config]", &format!("❌ 保存失败: {error}"));
            false
        }
    }
}

fn persist_write_all(result: Result<Vec<String>, String>) -> bool {
    match result {
        Ok(deleted_keys) => {
            if !deleted_keys.is_empty() {
                crate::server::logging::log(
                    "[Config]",
                    &format!(
                        "⚠️ 整份配置写回时移除了以下配置键: {}",
                        deleted_keys.join(", ")
                    ),
                );
            }
            true
        }
        Err(error) => {
            crate::server::logging::log("[Config]", &format!("❌ 保存失败: {error}"));
            false
        }
    }
}

pub(super) fn save_raw_with_degraded(
    db: Option<&Db>,
    raw: &Map<String, Value>,
    degraded: bool,
) -> bool {
    if degraded {
        crate::server::logging::log(
            "[Config]",
            "⚠️ 当前配置快照来自读库失败后的降级回落，已拒绝整份配置写回以防误删既有设置",
        );
        return false;
    }
    let Some(db) = db else {
        crate::server::logging::log(
            "[Config]",
            "❌ 保存失败: 数据库不可用（本次改动仅内存生效）",
        );
        return false;
    };
    persist_write_all(sql::write_all(db, raw))
}

pub fn save_raw(raw: &Map<String, Value>) -> bool {
    let handle = db();
    save_raw_with_degraded(
        handle.as_ref(),
        raw,
        DB_READ_DEGRADED.load(Ordering::Acquire),
    )
}

fn save_single_key(key: &str, value: &Value) -> bool {
    let Some(db) = db() else {
        crate::server::logging::log(
            "[Config]",
            "❌ 保存失败: 数据库不可用（本次改动仅内存生效）",
        );
        return false;
    };
    persist_write(sql::write_key(&db, key, value))
}

fn save_key_and_remove(key: &str, value: &Value, remove_key: &str) -> bool {
    let Some(db) = db() else {
        crate::server::logging::log(
            "[Config]",
            "❌ 保存失败: 数据库不可用（本次改动仅内存生效）",
        );
        return false;
    };
    persist_write(sql::write_key_and_remove(&db, key, value, remove_key))
}

/// 设置 API Key：`None` 表示删除（对应 Node 版 `body.apiKey === null` 分支）。
/// 返回是否写盘成功；无论成功与否内存快照都已更新（本次运行立即生效）。
///
/// ── 写入侧落的是 `enc1:` 信封，不是明文 ───────────────────────
/// 界面（管理页 POST /api/config）填的当然是明文，但落进 `raw`（= 磁盘那一行）的
/// 值先经 `crypto::seal(…, SecretScope::Accounts)` —— 密钥域与 `apiKeys` 数组里的
/// `key`、旧字段的原地加密迁移**共用同一个**（理由见 `api_keys` 模块头，不新增域）。
/// 不在这里加密的后果是一段本可以不存在的明文窗口：面板上刚设的 Key 会以明文躺在
/// 库里，直到下次启动的原地加密迁移（`core::legacy_api_key`）才被收敛 —— 而迁移的
/// 前提是「那次启动跑得起来」，这期间任何一次「单独拷走库文件」都带走网关口令。
///
/// 内存快照 `config.api_key` 存**磁盘原值**（即上面的信封），与 `update_raw_field`
/// （原地加密迁移走它）及 `build` 逐字同一条口径：该字段的唯一读者是
/// `RuntimeConfig::masked_api_key`，解密也在那里。在这一层或调用方先解一遍，同一个
/// 字段就会出现两种解释（明文 / 密文），掩码、比对、迁移三处迟早各按各的读法走。
///
/// ── 加密失败：fail closed，绝不静默落明文 ─────────────────────
/// 加密失败只发生在保护最该生效的异常环境（密钥文件或配置目录建不出来、系统随机源
/// 不可用），此时静默写明文等于「越该保护越失效」，而界面上完全看不出区别。
/// 所以失败即 `Err` 上抛、**一个字节都不写**（`raw` 与内存快照都保持原样，旧 Key
/// 照常可用），调用方（`api::config_api::post_config`）把错误报给用户 ——
/// 与 `api_keys::save` 同一取向（那里的完整论证见 `ApiKeyEntry::to_value`）。
/// 与它相对的是「落库失败」：那只影响「重启后还在不在」，沿用配置层的既有语义
/// （`Ok(false)`，内存已更新，不升级成一次请求错误，见 `save_raw` 的说明）。
pub fn set_api_key(api_key: Option<String>) -> Result<bool, String> {
    let Some(key) = api_key else {
        // 删除分支与原先逐字相同：删掉键而不是写空值（多处注释引用的既有语义，
        // 见 `set_update_proxy` / `set_prompt` 的「与 set_api_key(None) 同一语义」）。
        // 这条路不经过加密，因此 `Err` 不可能出现
        return Ok(update(|config| {
            config.raw.remove(crate::server::core::api_keys::KEY_API_KEY);
            config.api_key = None;
        }));
    };
    // 加密必须在 `update` **之前**做：`update` 的闭包只能改内存、没法中止保存，
    // 把加密塞进闭包的话，加密失败时手里就只剩「写明文」或「写空值」两条路 ——
    // 两条都是静默的形态错误。放在外面则失败时一个字节都不写（下面这一行不会执行）
    let envelope = crate::server::core::crypto::seal(
        key.as_bytes(),
        crate::server::core::crypto::SecretScope::Accounts,
    )?;
    Ok(update(move |config| {
        config.raw.insert(
            crate::server::core::api_keys::KEY_API_KEY.to_string(),
            Value::String(envelope.clone()),
        );
        // 快照存磁盘原值（信封）而不是明文：解密在唯一读者 `masked_api_key`，
        // 见函数头的说明
        config.api_key = Some(envelope);
    }))
}

/// 整份替换 `apiKeys` 列表，并删掉旧的单 Key 字段 `apiKey`（从此只有一份真相；
/// 环境变量注入的 Key 不在文件里，`active_api_keys` 仍会把它算进去）。
pub fn replace_api_keys(list: Value) -> bool {
    apply_update(
        PersistMode::ReplaceKey {
            write: crate::server::core::api_keys::KEY_API_KEYS,
            remove: crate::server::core::api_keys::KEY_API_KEY,
        },
        true,
        move |config| {
            config
                .raw
                .insert(crate::server::core::api_keys::KEY_API_KEYS.to_string(), list.clone());
            config.raw.remove(crate::server::core::api_keys::KEY_API_KEY);
            config.api_key = None;
        },
    )
}

/// 更新语言（只接受非空字符串，对应 Node 版 `typeof body.locale === 'string' && body.locale`）
pub fn set_locale(locale: &str) -> bool {
    let locale = locale.to_string();
    update(|config| {
        config.raw.insert("locale".to_string(), Value::String(locale.clone()));
        config.locale = locale.clone();
    })
}

/// 读取「新导入/添加的账号默认设为禁用」开关（默认 false）。
pub fn new_accounts_disabled_by_default() -> bool {
    current()
        .raw
        .get(KEY_NEW_ACCOUNTS_DISABLED_BY_DEFAULT)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// 更新「新导入/添加的账号默认设为禁用」开关，立即生效。
pub fn set_new_accounts_disabled_by_default(enabled: bool) -> bool {
    update(|config| {
        config
            .raw
            .insert(KEY_NEW_ACCOUNTS_DISABLED_BY_DEFAULT.to_string(), Value::Bool(enabled));
    })
}

/// 读取 Codex 网关全局默认推理速度档位（"" / "default" / "priority" / "ultrafast"）。
pub fn codex_default_service_tier() -> String {
    current()
        .raw
        .get(KEY_CODEX_DEFAULT_SERVICE_TIER)
        .and_then(Value::as_str)
        .and_then(crate::server::core::service_tier::normalize)
        .unwrap_or("default")
        .to_string()
}

/// 更新 Codex 网关全局默认推理速度档位，立即热生效。
pub fn set_codex_default_service_tier(tier: &str) -> bool {
    let normalized = crate::server::core::service_tier::normalize(tier).unwrap_or("default");
    update(|config| {
        if normalized == "default" {
            config.raw.remove(KEY_CODEX_DEFAULT_SERVICE_TIER);
        } else {
            config.raw.insert(
                KEY_CODEX_DEFAULT_SERVICE_TIER.to_string(),
                Value::String(normalized.to_string()),
            );
        }
    })
}

/// 记住本次请求用的模型（对应 Node 版 rememberRequestModel：仅在变化时写盘）
pub fn remember_request_model(model: &str) {
    let trimmed = model.trim();
    if trimmed.is_empty() || current().last_request_model.as_deref() == Some(trimmed) {
        return;
    }
    let value = trimmed.to_string();
    update_single_key("lastRequestModel", false, |config| {
        config
            .raw
            .insert("lastRequestModel".to_string(), Value::String(value.clone()));
        config.last_request_model = Some(value.clone());
    });
}

/// 写入 config.json 里任意字段（其他字段原样保留）。低频路径专用。
pub fn update_raw_field(key: &str, value: Value) -> bool {
    update_raw_field_with(key, move |current| *current = value)
}

/// 一次改动多个配置键（整份 raw 交给调用方）。用于启动期一次性迁移：
/// 逐键 `update_raw_field` 会每键落一次库，且派生快照只重建被点名的几项；
/// 批量改完由调用方补一次 `reload()`，让所有派生快照与库对齐。
pub(crate) fn update_raw_fields(mutate: impl FnOnce(&mut Map<String, Value>)) -> bool {
    update(move |config| mutate(&mut config.raw))
}

pub(crate) fn update_raw_field_with(key: &str, mutate: impl FnOnce(&mut Value)) -> bool {
    let key = key.to_string();
    update(move |config| {
        mutate(config.raw.entry(key.clone()).or_insert(Value::Null));
        // apiKey 属于「生效字段」，写它时要同步内存里的值。这里存的是**磁盘原值**
        // （本函数也会被用来往这个键里写 `enc1:` 信封，见 `core::legacy_api_key`
        // 的原地加密迁移），给界面看的解密在 `RuntimeConfig::masked_api_key` 里
        // —— 为什么不在这一层解密，那里有说明。
        if key == crate::server::core::api_keys::KEY_API_KEY {
            config.api_key = string_field(&config.raw, crate::server::core::api_keys::KEY_API_KEY);
        }
        if key == routing_profiles::KEY_ROUTING_PROFILES {
            config.routing_profiles = routing_profiles::from_raw(&config.raw);
        }
        if key == compact_routes::KEY_COMPACT_ROUTES {
            config.compact_routes = compact_routes::from_raw(&config.raw);
        }
        if key == safeguards::KEY_SAFEGUARDS {
            config.safeguards = safeguards::from_raw(&config.raw);
        }
        if key == title_routes::KEY_TITLE_ROUTES {
            config.title_routes = title_routes::from_raw(&config.raw);
        }
        if key == client_identification::KEY_CLIENT_IDENTIFICATION {
            config.client_identification = client_identification::from_raw(&config.raw);
        }
        if key == vision_compat::KEY_VISION_COMPAT {
            config.vision_compat = vision_compat::from_raw(&config.raw);
        }
        if key == account_sort::KEY_ACCOUNT_SORT {
            config.account_sort = account_sort::from_raw(&config.raw);
        }
        if key == provider_groups::KEY_PROVIDER_GROUPS {
            config.provider_groups = provider_groups::from_raw(&config.raw);
        }
        if key == usage_schedule::KEY_USAGE_SCHEDULE {
            config.usage_schedule = usage_schedule::from_raw(&config.raw);
        }
    })
}


/// 按当前快照解析出的三类数据保存目录（**只服务迁移项找旧文件**）。
#[derive(Clone, Debug)]
pub struct StorageDirs {
    /// 事件日志旧文件（`logs.jsonl`）的目录
    pub log_dir: PathBuf,
    /// 请求日志旧文件（`requests.jsonl` + `request-daily.jsonl`）的目录
    pub request_stats_dir: PathBuf,
    /// 调试模式原始报文旧文件（`debug-traffic.jsonl`）的目录
    pub debug_dir: PathBuf,
}

/// 解析三类数据的保存目录：配置里写了**绝对路径**就用它，否则回落配置目录。
///
/// 「写坏回落而不是报错」的取舍：目录是启动期就要用的值（迁移项找旧文件的
/// 候选目录），这里报错只会让迁移整批跳过 —— 而相对路径 / 空串最多是
/// 「手改文件写得不规范」，回落到默认目录是任何情况下都安全的行为。
pub fn storage_dirs() -> StorageDirs {
    let base = config_dir();
    // 只从内存快照读（`init` 之后才有意义；未初始化时回落默认 —— 与
    // `retention_settings()` 同一兜底取向）。三次读锁合成一次，减少锁往返。
    let (log_dir, request_stats_dir, debug_dir) = match CONFIG.read() {
        Ok(guard) => match guard.as_ref() {
            Some(config) => (
                resolve_dir(config.log_dir.as_deref(), &base),
                resolve_dir(config.request_stats_dir.as_deref(), &base),
                resolve_dir(config.debug_dir.as_deref(), &base),
            ),
            None => (base.clone(), base.clone(), base.clone()),
        },
        // 锁中毒：配置快照读不出来，回落默认目录（与各读取函数同一取向）
        Err(_) => (base.clone(), base.clone(), base.clone()),
    };
    StorageDirs {
        log_dir,
        request_stats_dir,
        debug_dir,
    }
}

/// 单个目录的解析：非空 + 绝对路径才算数，其余回落 `base`
fn resolve_dir(raw: Option<&str>, base: &Path) -> PathBuf {
    raw.map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| base.to_path_buf())
}
