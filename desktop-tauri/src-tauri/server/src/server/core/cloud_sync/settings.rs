//! 云同步的**设置与状态**（kv 保留键 `cloudSync`）与配置读写。
//!
//! ── 为什么不放进 `config` 的顶层键 ───────────────────────────
//! 它含远端凭据与同步密码的信封，属于「其它零散状态」；更关键的是**它自己
//! 不能被云同步上传**（否则远端凭据会被传到远端，换机时还会被旧凭据覆盖）。
//! 放进 `RESERVED_KV_KEYS` 之后，快照的键筛选天然排除它 —— 这条安全性靠
//! 「键的类别」表达，而不是靠一份容易漏改的黑名单。
//!
//! ── 密码 / Secret 的存放 ────────────────────────────────────
//! 全部经 `crypto::seal`（`SecretScope::CloudSync`）加密后落库，明文只在
//! 「保存的那一刻」与「发起请求的那一刻」存在于内存。界面读设置时只回
//! `hasPassword` / `hasSecretKey`，绝不回显凭据本体。
//!
//! ── 为什么同步密码是必填 ────────────────────────────────────
//! 它封装的是**账号加密密钥**（`account.key`）。允许留空就等于允许把账号
//! 密钥以可被任何拿到存储权限的人解开的形式上云；而本项目所有账号凭证都是
//! 用那把密钥加密的，泄露它的后果与直接泄露全部账号相同。

use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::server::core::crypto::{self, SecretScope};
use crate::server::db::Db;

use super::manifest;

/// `kv` 表里的键名（保留键，见 `db::schema::RESERVED_KV_KEYS`）
pub(crate) const KV_KEY: &str = "cloudSync";

/// 服务商标识
pub(crate) const PROVIDER_WEBDAV: &str = "webdav";
pub(crate) const PROVIDER_S3: &str = "s3";

/// 默认远程根目录。与 cc-switch 的 `cc-switch-sync` 同一思路：给一个**不会被
/// 别的程序占用**的名字，用户不改也不会撞上同目录下其它应用的文件。
pub(crate) const DEFAULT_REMOTE_ROOT: &str = "agent2api-sync";
/// 默认档案名（多套配置分开存放时改它）
pub(crate) const DEFAULT_PROFILE: &str = "default";

/// 同步密码最短长度。8 位是底线：它派生出加密账号密钥的对称密钥，
/// 太短会让「云盘泄露 + 弱密码」变成可离线爆破的组合。
pub(crate) const MIN_PASSWORD_LEN: usize = 8;
pub(crate) const DEFAULT_AUTO_SYNC_INTERVAL_MINUTES: u32 = 5;
/// 上限取 3 天（4320 分钟）。
///
/// 云盘（尤其坚果云免费版）按**上传流量**计费，而快照动辄几 MB；间隔给到天级，
/// 用户才能在「换台机器接着用」与「流量额度」之间自己取舍。上限放在这里而不是
/// 界面里，是为了让手改库 / 旧配置也能被同一套校验兜住。
pub(crate) const MAX_AUTO_SYNC_INTERVAL_MINUTES: u32 = 4_320;

fn default_auto_sync_interval_minutes() -> u32 {
    DEFAULT_AUTO_SYNC_INTERVAL_MINUTES
}

/// WebDAV 设置（界面上那一组输入框）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WebDavConfig {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub username: String,
    /// `enc1:` 信封（见模块头）。空串 = 未设置
    #[serde(default)]
    pub password: String,
    /// 自定义 User-Agent。空串 = 用默认。部分服务（如中国科技云数据胶囊）
    /// 按 User-Agent 校验客户端类型，要求它包含凭据绑定的应用名
    #[serde(default)]
    pub user_agent: String,
}

/// S3 兼容存储设置
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct S3Config {
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub bucket: String,
    #[serde(default)]
    pub access_key_id: String,
    /// `enc1:` 信封。空串 = 未设置
    #[serde(default)]
    pub secret_access_key: String,
    /// 自定义端点（`minio.example.com:9000`）；空 = AWS 官方
    #[serde(default)]
    pub endpoint: String,
    /// 地址风格：`auto`（自动识别）/ `virtual_host`（虚拟主机风格）/ `path`（路径风格）
    #[serde(default = "default_s3_url_style")]
    pub url_style: String,
    /// 自定义 User-Agent。空串 = 用默认。部分服务（如中国科技云数据胶囊）
    /// 按 User-Agent 校验客户端类型，要求它包含凭据绑定的应用名
    #[serde(default)]
    pub user_agent: String,
}

fn default_s3_url_style() -> String {
    super::s3::URL_STYLE_AUTO.to_string()
}

/// 同步状态（服务端维护，界面只读）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncStatus {
    /// 上次成功同步的时刻（毫秒）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_at: Option<i64>,
    /// 上次成功的动作：`upload` / `download`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_action: Option<String>,
    /// 上次成功的快照 id
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_snapshot_id: Option<String>,
    /// 上次成功同步的业务指纹，与文件完整性校验分开。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_local_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_target_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_upload_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_attempt_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<i64>,
    #[serde(default)]
    pub consecutive_failures: u32,
    /// 上次上传时账号密钥的指纹（本机密钥换了就必须重传）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_key_fingerprint: Option<String>,
    /// 上次失败的原因
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// 失败来源：`manual` / `auto`。界面据此决定是否常驻展示（自动同步失败
    /// 用户没盯着，必须留痕；手动失败当场就有 toast）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_source: Option<String>,
}

/// 整份云同步设置
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CloudSyncSettings {
    /// 当前生效的服务商：`webdav` / `s3`。两套配置同时保留，切换不丢已填内容
    #[serde(default = "default_provider")]
    pub provider: String,
    #[serde(default)]
    pub webdav: WebDavConfig,
    #[serde(default)]
    pub s3: S3Config,
    /// 同步密码的 `enc1:` 信封。空串 = 未设置
    #[serde(default)]
    pub sync_password: String,
    /// 总开关。关着时手动上传 / 下载也会被拒（与 cc-switch 的 `enabled` 同义）
    #[serde(default)]
    pub enabled: bool,
    /// 本地数据变化后自动上传
    #[serde(default)]
    pub auto_sync: bool,
    #[serde(default = "default_auto_sync_interval_minutes")]
    pub auto_sync_interval_minutes: u32,
    #[serde(default = "default_remote_root")]
    pub remote_root: String,
    #[serde(default = "default_profile")]
    pub profile: String,
    #[serde(default)]
    pub status: SyncStatus,
}

fn default_provider() -> String {
    PROVIDER_WEBDAV.to_string()
}

fn default_remote_root() -> String {
    DEFAULT_REMOTE_ROOT.to_string()
}

fn default_profile() -> String {
    DEFAULT_PROFILE.to_string()
}

impl Default for CloudSyncSettings {
    fn default() -> Self {
        Self {
            provider: default_provider(),
            webdav: WebDavConfig::default(),
            s3: S3Config {
                url_style: default_s3_url_style(),
                ..S3Config::default()
            },
            sync_password: String::new(),
            enabled: false,
            auto_sync: false,
            auto_sync_interval_minutes: DEFAULT_AUTO_SYNC_INTERVAL_MINUTES,
            remote_root: default_remote_root(),
            profile: default_profile(),
            status: SyncStatus::default(),
        }
    }
}

impl CloudSyncSettings {
    /// 收口空白字段并补默认值（保存时调用）
    pub(crate) fn normalize(&mut self) {
        if self.provider != PROVIDER_S3 {
            self.provider = PROVIDER_WEBDAV.to_string();
        }
        self.webdav.base_url = self.webdav.base_url.trim().to_string();
        self.webdav.username = self.webdav.username.trim().to_string();
        self.webdav.user_agent = self.webdav.user_agent.trim().to_string();
        self.s3.region = self.s3.region.trim().to_string();
        self.s3.bucket = self.s3.bucket.trim().to_string();
        self.s3.access_key_id = self.s3.access_key_id.trim().to_string();
        self.s3.endpoint = self.s3.endpoint.trim().to_string();
        self.s3.url_style = super::s3::normalize_url_style(&self.s3.url_style).to_string();
        self.s3.user_agent = self.s3.user_agent.trim().to_string();
        self.remote_root = self.remote_root.trim().to_string();
        self.profile = self.profile.trim().to_string();
        if self.remote_root.is_empty() {
            self.remote_root = default_remote_root();
        }
        if self.profile.is_empty() {
            self.profile = default_profile();
        }
        if !(1..=MAX_AUTO_SYNC_INTERVAL_MINUTES).contains(&self.auto_sync_interval_minutes) {
            self.auto_sync_interval_minutes = DEFAULT_AUTO_SYNC_INTERVAL_MINUTES;
        }
        if self.status.last_upload_at.is_none() && self.status.last_action.as_deref() == Some("upload") {
            self.status.last_upload_at = self.status.last_sync_at;
        }
    }

    pub(crate) fn target_id(&self) -> String {
        let remote = if self.provider == PROVIDER_S3 {
            json!([self.s3.endpoint, self.s3.region, self.s3.bucket,
                self.s3.access_key_id, self.s3.secret_access_key])
        } else {
            json!([self.webdav.base_url.trim_end_matches('/'), self.webdav.username, self.webdav.password])
        };
        super::sha256_hex(json!([
            self.provider, remote,
            manifest::remote_dir_segments(&self.remote_root, &self.profile).ok(),
            self.sync_password,
        ]).to_string().as_bytes())
    }

    pub(crate) fn auto_sync_due_at(&self) -> i64 {
        let previous = self.status.last_upload_at.unwrap_or(0)
            .max(self.status.last_attempt_at.unwrap_or(0));
        let interval = i64::from(self.auto_sync_interval_minutes) * 60_000;
        let next = if previous > 0 { previous.saturating_add(interval) } else { 0 };
        next.max(self.status.retry_at.unwrap_or(0))
    }

    /// 间隔改小后，把旧的失败退避一并收紧。
    ///
    /// ── 为什么需要它 ────────────────────────────────────────────
    /// `auto_sync_due_at()` 取「上次尝试 + 间隔」与 `retry_at` 的较大值，而
    /// `retry_at` 是失败当时按**旧间隔**算出来的（间隔 3 天时退避至少 3 天）。
    /// 用户把间隔从 3 天改回 5 分钟后，若不动 `retry_at`，下一次上传仍要等满
    /// 三天 —— 界面上的新间隔形同虚设。
    ///
    /// ── 为什么只在改小时收紧且保留指数退避下限 ──────────────────
    /// 1. 调大间隔时（例如 5 分钟连续失败已退避到 60 分钟，用户改大到 15 分钟）
    ///    绝不能把既有的 60 分钟退避反向缩短成 15 分钟；
    /// 2. 改小间隔时按新间隔与当前连续失败次数重算退避上限，既摆脱旧的大间隔
    ///    等待，也不绕过连续失败累积出的指数退避保护。
    fn tighten_retry_after_interval_change(&mut self, previous_minutes: u32, new_minutes: u32) {
        if new_minutes >= previous_minutes {
            return;
        }
        let Some(retry_at) = self.status.retry_at else {
            return;
        };
        let Some(anchor) = self.status.last_attempt_at.filter(|at| *at > 0) else {
            return;
        };
        let backoff =
            super::auto_sync::retry_backoff_ms(new_minutes, self.status.consecutive_failures);
        let ceiling = anchor.saturating_add(backoff);
        if ceiling < retry_at {
            self.status.retry_at = Some(ceiling);
        }
    }

    /// 保存前的校验：只校验**当前服务商**的必填项。
    ///
    /// 另一家的配置可能只填了一半（用户切过去看过又切回来），不该因此拦住保存 ——
    /// 但它也不会被用到，因为 `provider` 只有一个值。
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.sync_password.is_empty() {
            return Err("请设置同步密码（用于加密上云的账号密钥）".to_string());
        }
        self.validate_remote()
    }

    /// 只校验「能连上远端」所需的部分（不含同步密码）。
    ///
    /// ── 为什么下载 / 远端预览不能用完整校验 ────────────────────
    /// 新机器第一次下载时，本机**还没有**同步密码（它本来就不存在云端，
    /// 设计如此）。完整校验会把「预览远端」和「下载」在用户输入密码之前就
    /// 挡掉，而输入密码那一步（`import-key`）本身又需要先连上远端读密钥文件 ——
    /// 于是整个换机流程死锁。所以这两条路径只要求远端地址 / 凭据齐全。
    pub(crate) fn validate_remote(&self) -> Result<(), String> {
        manifest::remote_dir_segments(&self.remote_root, &self.profile)?;
        match self.provider.as_str() {
            PROVIDER_S3 => {
                if self.s3.bucket.is_empty() {
                    return Err("S3 存储桶不能为空".to_string());
                }
                if self.s3.region.is_empty() {
                    return Err("S3 区域不能为空（Cloudflare R2 填 auto）".to_string());
                }
                if self.s3.access_key_id.is_empty() {
                    return Err("S3 Access Key ID 不能为空".to_string());
                }
                if self.s3.secret_access_key.is_empty() {
                    return Err("S3 Secret Access Key 不能为空".to_string());
                }
            }
            _ => {
                if self.webdav.base_url.is_empty() {
                    return Err("WebDAV 地址不能为空".to_string());
                }
                if self.webdav.username.is_empty() {
                    return Err("WebDAV 用户名不能为空".to_string());
                }
            }
        }
        Ok(())
    }

    /// 界面形态：密码 / Secret 只给「有没有」，绝不回显。
    pub(crate) fn public_json(&self) -> Value {
        json!({
            "provider": self.provider,
            "webdav": {
                "baseUrl": self.webdav.base_url,
                "username": self.webdav.username,
                "hasPassword": !self.webdav.password.is_empty(),
                "userAgent": self.webdav.user_agent,
            },
            "s3": {
                "region": self.s3.region,
                "bucket": self.s3.bucket,
                "accessKeyId": self.s3.access_key_id,
                "endpoint": self.s3.endpoint,
                "urlStyle": super::s3::normalize_url_style(&self.s3.url_style),
                "hasSecretKey": !self.s3.secret_access_key.is_empty(),
                "userAgent": self.s3.user_agent,
            },
            "hasSyncPassword": !self.sync_password.is_empty(),
            "enabled": self.enabled,
            "autoSync": self.auto_sync,
            "autoSyncIntervalMinutes": self.auto_sync_interval_minutes,
            "remoteRoot": self.remote_root,
            "profile": self.profile,
            "status": self.status,
            "remotePath": manifest::remote_dir_display(&self.remote_root, &self.profile),
            "keyFingerprint": crypto::key_fingerprint(SecretScope::Accounts),
        })
    }

    /// 解出同步密码明文（未设置 → `None`）
    pub(crate) fn sync_password_plain(&self) -> Result<Option<String>, String> {
        if self.sync_password.is_empty() {
            return Ok(None);
        }
        let bytes = crypto::open(&self.sync_password, SecretScope::CloudSync)?;
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| "同步密码不是合法 UTF-8 文本".to_string())
    }

    /// 解出 WebDAV 密码明文（未设置 → 空串）
    pub(crate) fn webdav_password_plain(&self) -> Result<String, String> {
        if self.webdav.password.is_empty() {
            return Ok(String::new());
        }
        let bytes = crypto::open(&self.webdav.password, SecretScope::CloudSync)?;
        String::from_utf8(bytes).map_err(|_| "WebDAV 密码不是合法 UTF-8 文本".to_string())
    }

    /// 解出 S3 Secret 明文（未设置 → 空串）
    pub(crate) fn s3_secret_plain(&self) -> Result<String, String> {
        if self.s3.secret_access_key.is_empty() {
            return Ok(String::new());
        }
        let bytes = crypto::open(&self.s3.secret_access_key, SecretScope::CloudSync)?;
        String::from_utf8(bytes).map_err(|_| "S3 Secret Access Key 不是合法 UTF-8 文本".to_string())
    }
}

// ─── 进程级库句柄 ─────────────────────────────────────────────

static DB: OnceLock<Option<Db>> = OnceLock::new();
static SETTINGS_LOCK: Mutex<()> = Mutex::new(());

/// 装库句柄（`bootstrap` 里调用一次，与其它 kv 状态模块同形）
pub(crate) fn install(db: Option<Db>) {
    let _ = DB.set(db);
}

fn database() -> Option<&'static Db> {
    DB.get().and_then(Option::as_ref)
}

// ─── 读写 ─────────────────────────────────────────────────────

/// 读整份设置。键不存在 / 解析失败 / 库不可用一律回落默认值 ——
/// 与 `settings::load` 的容错取向一致（读不出来 = 还没配过）。
pub(crate) fn load() -> CloudSyncSettings {
    let Some(db) = database() else {
        return CloudSyncSettings::default();
    };
    let text = db
        .with(|conn| {
            conn.query_row(
                "SELECT value FROM kv WHERE key = ?1",
                rusqlite::params![KV_KEY],
                |row| row.get::<_, String>(0),
            )
            .ok()
        })
        .flatten();
    let Some(text) = text else {
        return CloudSyncSettings::default();
    };
    let mut settings: CloudSyncSettings = serde_json::from_str(&text).unwrap_or_default();
    // 老版本 / 手改数据里的空路径要收口，否则远端路径会算成 `/v1/default`
    settings.normalize();
    settings
}

/// 整份写回（增删改都走它）。返回落库结果，调用方在锁外记日志。
pub(crate) fn save(settings: &CloudSyncSettings) -> Result<(), String> {
    let db = database().ok_or_else(|| "数据库不可用，云同步设置未保存".to_string())?;
    let text = serde_json::to_string(settings)
        .map_err(|error| format!("云同步设置序列化失败: {error}"))?;
    db.with(|conn| {
        conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![KV_KEY, text],
        )
        .map(|_| ())
        .map_err(|error| format!("保存云同步设置失败: {error}"))
    })
    .ok_or_else(|| "数据库不可用，云同步设置未保存".to_string())?
}

/// 只更新状态字段（成功后 / 失败后调用）。读-改-写整份。
pub(crate) fn update_status(patch: impl FnOnce(&mut SyncStatus)) {
    let result = {
        let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut settings = load();
        patch(&mut settings.status);
        save(&settings)
    };
    if let Err(error) = result {
        crate::server::logging::log("[CloudSync]", &format!("⚠️ 同步状态写入失败: {error}"));
    }
}

pub(crate) fn update_status_for(
    target: &CloudSyncSettings,
    patch: impl FnOnce(&mut SyncStatus),
) -> Result<(), String> {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut settings = load();
    if settings.target_id() != target.target_id() {
        return Ok(());
    }
    patch(&mut settings.status);
    save(&settings)
}

/// 一次自动上传失败的结果：**无论是否写库成功**都带出本次算好的退避。
///
/// ── 为什么不是 `Result` ────────────────────────────────────
/// 写库失败（DB 只读 / 磁盘满）时，等待循环仍必须按本次算出的 `retry_at` 退避；
/// 只返回 `Err` 会让调用方拿不到截止时间，只能立刻重试 —— 上传与写库同时失败
/// 就是一条没有间隔的热循环。
pub(crate) struct AutoFailureRecord {
    /// 本次失败尝试的时刻。与持久化的 `last_attempt_at` 对齐，用来判断
    /// 「库里的状态是不是这一次写的」。
    pub attempt_at: i64,
    /// 本次应等待到的时刻（`0` = 目标已变，不该再等）
    pub retry_at: i64,
    pub last_sync_at: Option<i64>,
    /// 写库失败的原因；有值时调用方只记日志，退避仍用 `retry_at`
    pub save_error: Option<String>,
}

/// 记录一次自动上传失败，退避按**写入时**生效的间隔计算。
///
/// ── 为什么不在调用方算好再写 ────────────────────────────────
/// `run_once` 手里那份设置是上传开始时的快照。上传期间用户可能把间隔改小，
/// 而失败回来再用快照里的旧间隔算退避，就会把「3 天后」写回去，覆盖用户刚
/// 保存的值 —— 界面显示新间隔，实际仍等旧间隔。所以退避必须在 `SETTINGS_LOCK`
/// 内、基于重新读出的设置计算，与写入同一次临界区完成。
///
/// `backoff_for` 把「退避策略」留在调用方（`auto_sync` 里有失败次数的指数退避），
/// 这里只保证「算的时候用的是当前间隔」。
pub(crate) fn record_auto_failure(
    target: &CloudSyncSettings,
    backoff_for: impl FnOnce(u32, u32) -> i64,
    error: &str,
) -> AutoFailureRecord {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut settings = load();
    let now = crate::server::logging::now_ms();
    if settings.target_id() != target.target_id() {
        // 目标已经变了，这次失败不属于当前通道：不写状态，也不制造退避
        return AutoFailureRecord {
            attempt_at: now,
            retry_at: 0,
            last_sync_at: settings.status.last_sync_at,
            save_error: None,
        };
    }
    let failures = settings.status.consecutive_failures.saturating_add(1);
    let backoff = backoff_for(settings.auto_sync_interval_minutes, failures);
    let retry_at = now.saturating_add(backoff);
    settings.status.last_attempt_at = Some(now);
    settings.status.retry_at = Some(retry_at);
    settings.status.consecutive_failures = failures;
    settings.status.last_error = Some(error.to_string());
    settings.status.last_error_source = Some("auto".to_string());
    let last_sync_at = settings.status.last_sync_at;
    let save_error = save(&settings).err();
    AutoFailureRecord {
        attempt_at: now,
        retry_at,
        last_sync_at,
        save_error,
    }
}

/// 保存请求：界面传来的形态 → 落库形态。
///
/// 密码 / Secret 的**沿用语义**：请求里 `hasPassword` 为真且 `password` 为空串
/// = 用户没动过这一栏，保留库里那份；`password` 非空 = 换新（重新加密）。
/// 这一条与 cc-switch 的 `passwordTouched` 同一手法，但方向反过来 ——
/// 那边是前端决定要不要发空串，这里是后端按「有没有新值」判断，前端少一个状态。
pub(crate) struct SaveInput {
    pub provider: String,
    pub webdav_base_url: String,
    pub webdav_username: String,
    pub webdav_password: String,
    pub webdav_user_agent: String,
    pub s3_region: String,
    pub s3_bucket: String,
    pub s3_access_key_id: String,
    pub s3_secret_access_key: String,
    pub s3_endpoint: String,
    pub s3_url_style: String,
    pub s3_user_agent: String,
    pub sync_password: String,
    pub enabled: bool,
    pub auto_sync: bool,
    pub auto_sync_interval_minutes: Option<u32>,
    pub remote_root: String,
    pub profile: String,
}

/// 应用一次保存请求，返回落库后的设置。
pub(crate) fn apply_save(input: SaveInput) -> Result<CloudSyncSettings, String> {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut settings = load();
    let previous_target = settings.target_id();
    if let Some(minutes) = input.auto_sync_interval_minutes {
        if !(1..=MAX_AUTO_SYNC_INTERVAL_MINUTES).contains(&minutes) {
            return Err(format!(
                "最小自动上传间隔必须是 1–{MAX_AUTO_SYNC_INTERVAL_MINUTES} 分钟的整数"
            ));
        }
        let previous_interval = settings.auto_sync_interval_minutes;
        if minutes != previous_interval {
            settings.auto_sync_interval_minutes = minutes;
            // 间隔改小时，旧的失败退避是按旧间隔算的，需按新间隔收紧（改大时不动）
            settings.tighten_retry_after_interval_change(previous_interval, minutes);
        }
    }
    settings.provider = input.provider;
    settings.webdav.base_url = input.webdav_base_url;
    settings.webdav.username = input.webdav_username;
    settings.webdav.user_agent = input.webdav_user_agent;
    // 空串 = 沿用旧值；非空 = 换新（加密后落库）
    if !input.webdav_password.is_empty() {
        settings.webdav.password = crypto::seal(
            input.webdav_password.as_bytes(),
            SecretScope::CloudSync,
        )?;
    }
    settings.s3.region = input.s3_region;
    settings.s3.bucket = input.s3_bucket;
    settings.s3.access_key_id = input.s3_access_key_id;
    if !input.s3_secret_access_key.is_empty() {
        settings.s3.secret_access_key = crypto::seal(
            input.s3_secret_access_key.as_bytes(),
            SecretScope::CloudSync,
        )?;
    }
    settings.s3.endpoint = input.s3_endpoint;
    settings.s3.url_style = input.s3_url_style;
    settings.s3.user_agent = input.s3_user_agent;
    if !input.sync_password.is_empty() {
        if input.sync_password.chars().count() < MIN_PASSWORD_LEN {
            return Err(format!("同步密码至少需要 {MIN_PASSWORD_LEN} 位"));
        }
        settings.sync_password =
            crypto::seal(input.sync_password.as_bytes(), SecretScope::CloudSync)?;
    }
    settings.enabled = input.enabled;
    settings.auto_sync = input.auto_sync && input.enabled;
    settings.remote_root = input.remote_root;
    settings.profile = input.profile;
    settings.normalize();
    settings.validate()?;
    if settings.target_id() != previous_target {
        settings.status = SyncStatus::default();
    }
    save(&settings)?;
    drop(_guard);
    super::auto_sync::notify_change();
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_paths_are_stable() {
        let settings = CloudSyncSettings::default();
        assert_eq!(settings.remote_root, "agent2api-sync");
        assert_eq!(settings.profile, "default");
        assert_eq!(settings.provider, PROVIDER_WEBDAV);
    }

    #[test]
    fn normalize_restores_blank_paths() {
        let mut settings = CloudSyncSettings {
            remote_root: "  ".to_string(),
            profile: "".to_string(),
            ..CloudSyncSettings::default()
        };
        settings.normalize();
        assert_eq!(settings.remote_root, DEFAULT_REMOTE_ROOT);
        assert_eq!(settings.profile, DEFAULT_PROFILE);
    }

    #[test]
    fn validate_rejects_blank_sync_password() {
        let mut settings = CloudSyncSettings {
            sync_password: String::new(),
            webdav: WebDavConfig {
                base_url: "https://dav.example.com/dav".to_string(),
                username: "u".to_string(),
                password: "x".to_string(),
                ..WebDavConfig::default()
            },
            ..CloudSyncSettings::default()
        };
        settings.normalize();
        assert!(settings.validate().is_err());
    }

    #[test]
    fn validate_only_checks_active_provider() {
        let mut settings = CloudSyncSettings {
            provider: PROVIDER_WEBDAV.to_string(),
            sync_password: "sealed".to_string(),
            webdav: WebDavConfig {
                base_url: "https://dav.example.com/dav".to_string(),
                username: "u".to_string(),
                password: "x".to_string(),
                ..WebDavConfig::default()
            },
            ..CloudSyncSettings::default()
        };
        settings.normalize();
        // S3 那半边全空也不该拦住 WebDAV 的保存
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn normalize_accepts_three_day_interval_and_resets_out_of_range() {
        let mut settings = CloudSyncSettings {
            auto_sync_interval_minutes: MAX_AUTO_SYNC_INTERVAL_MINUTES,
            ..CloudSyncSettings::default()
        };
        settings.normalize();
        assert_eq!(settings.auto_sync_interval_minutes, 4_320);

        settings.auto_sync_interval_minutes = MAX_AUTO_SYNC_INTERVAL_MINUTES + 1;
        settings.normalize();
        assert_eq!(settings.auto_sync_interval_minutes, DEFAULT_AUTO_SYNC_INTERVAL_MINUTES);
    }

    #[test]
    fn tighten_retry_shrinks_long_interval_backoff_but_preserves_raising_and_exponential_floor() {
        let anchor = 1_700_000_000_000i64;

        // 3 天间隔失败 1 次后改小为 5 分钟：退避应从 3 天收紧为 5 分钟
        let mut settings = CloudSyncSettings {
            auto_sync_interval_minutes: 5,
            status: SyncStatus {
                last_attempt_at: Some(anchor),
                retry_at: Some(anchor + 4_320 * 60_000),
                consecutive_failures: 1,
                ..SyncStatus::default()
            },
            ..CloudSyncSettings::default()
        };
        settings.tighten_retry_after_interval_change(4_320, 5);
        assert_eq!(settings.status.retry_at, Some(anchor + 5 * 60_000));

        // 5 分钟间隔连续失败 7 次（退避 60 分钟），调大为 15 分钟：不应反过来缩短到 15 分钟
        let mut raised = CloudSyncSettings {
            auto_sync_interval_minutes: 15,
            status: SyncStatus {
                last_attempt_at: Some(anchor),
                retry_at: Some(anchor + 60 * 60_000),
                consecutive_failures: 7,
                ..SyncStatus::default()
            },
            ..CloudSyncSettings::default()
        };
        raised.tighten_retry_after_interval_change(5, 15);
        assert_eq!(raised.status.retry_at, Some(anchor + 60 * 60_000));

        // 30 分钟间隔连续失败 7 次（退避 60 分钟），改小为 5 分钟：仍应尊重 60 分钟指数退避下限
        let mut reduced_with_failures = CloudSyncSettings {
            auto_sync_interval_minutes: 5,
            status: SyncStatus {
                last_attempt_at: Some(anchor),
                retry_at: Some(anchor + 60 * 60_000),
                consecutive_failures: 7,
                ..SyncStatus::default()
            },
            ..CloudSyncSettings::default()
        };
        reduced_with_failures.tighten_retry_after_interval_change(30, 5);
        assert_eq!(reduced_with_failures.status.retry_at, Some(anchor + 60 * 60_000));
    }
}
