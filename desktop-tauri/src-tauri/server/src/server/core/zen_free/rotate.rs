//! 出口桶的设备侧网络 I/O：healthz 探针与 `/rotate` 编舞（P3 网络层）。
//!
//! 契约来自 `proxy_opencode/egress-agent`（`README.md` 与
//! `deploy/config.example.json`），与 oc2api 的 `rotate.go` 同源：
//!
//!   - `GET {agent}/healthz`：无鉴权，返回
//!     `{egress, ready, egress_ip, egress_ip_at, egress_probe_ok, ...}`；
//!   - `POST {agent}/rotate`：`Authorization: Basic <secret:secret>`（或
//!     Proxy-Authorization），设备重启 ONT 并等 IP 变化后返回。
//!
//! ── 与 oc2api 对齐的三条纪律 ─────────────────────────────────
//!   1. **探针不等于判决**：healthz 只回答"桶活着且出口 IP 是什么"，不因一次
//!      探针失败就把桶判死（那属于出口状态机 `exits` 的职责）。本模块只把
//!      观测结果交出去，判定在调用方。
//!   2. **换 IP 必须验证**：`/rotate` 返回成功不等于 IP 变了（ISP 常回同一
//!      地址）。必须轮询 healthz 直到 `egress_ip` 与换前不同，否则按失败处理
//!      并有限重拨。
//!   3. **凭据不出现在日志**：Basic 头只在内存里拼，错误文案只带桶名与状态码。
//!
//! 所有 HTTP 走 reqwest 直连设备（Tailscale 内网），**不经过**出网代理 —
//! 这是与上游请求相反的一条路。

use std::time::Duration;

use serde_json::Value;

/// 一次 healthz 观测。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Health {
    /// `egress` 名字（设备侧配置里的桶名）
    pub egress: String,
    /// 设备侧就绪标记（换 IP 期间会为 false）
    pub ready: bool,
    /// 设备观测到的出口公网 IP
    pub egress_ip: String,
    /// 探针自身是否通过（`egress_probe_ok`，缺省视为通过）
    pub probe_ok: bool,
}

impl Health {
    /// 可供请求使用的判据：ready 且探针通过且 IP 非空。
    pub fn usable(&self) -> bool {
        self.ready && self.probe_ok && !self.egress_ip.trim().is_empty()
    }
}

/// 解析 healthz JSON（容错：缺字段按最保守值）。
pub fn parse_health(value: &Value) -> Result<Health, String> {
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
    };
    let egress = text("egress").ok_or_else(|| "healthz 缺少 egress 字段".to_string())?;
    let ready = value
        .get("ready")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let egress_ip = text("egress_ip").unwrap_or_default();
    let probe_ok = value
        .get("egress_probe_ok")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Ok(Health {
        egress,
        ready,
        egress_ip,
        probe_ok,
    })
}

/// 换 IP 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rotation {
    pub ok: bool,
    /// 换前 / 换后的 IP（ok=false 时可能相同或缺失）
    pub ip_from: String,
    pub ip_to: String,
    /// 失败原因（成功时为空）
    pub detail: String,
}

/// 换 IP 的预算。
#[derive(Debug, Clone, Copy)]
pub struct RotateBudget {
    /// 触发 /rotate 后的总等待上限（ONT 重启 + PPPoE 重拨实测 ~80s，留足余量）
    pub timeout: Duration,
    /// healthz 轮询间隔
    pub poll: Duration,
}

impl Default for RotateBudget {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(420),
            poll: Duration::from_secs(10),
        }
    }
}

/// 设备侧 agent 的定位与凭据。
#[derive(Debug, Clone)]
pub struct Agent {
    /// 形如 `http://100.109.109.108:10001`（末尾斜杠容忍）
    pub base: String,
    /// 共享密钥（既是 CONNECT 也是 /rotate 的 Basic 凭据）
    pub secret: String,
}

impl Agent {
    fn healthz_url(&self) -> String {
        format!("{}/healthz", self.base.trim_end_matches('/'))
    }

    fn rotate_url(&self) -> String {
        format!("{}/rotate", self.base.trim_end_matches('/'))
    }

    /// agent 可达性（healthz 一次成功即 true；任何错误都算不可达）。
    pub async fn health(&self, client: &reqwest::Client) -> Result<Health, String> {
        let response = client
            .get(self.healthz_url())
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|error| format!("healthz 不可达：{}", describe(&error)))?;
        if !response.status().is_success() {
            return Err(format!("healthz HTTP {}", response.status().as_u16()));
        }
        let value: Value = response
            .json()
            .await
            .map_err(|error| format!("healthz 响应不是 JSON：{}", describe(&error)))?;
        parse_health(&value)
    }

    /// 发起换 IP 并等待 IP 变化。
    ///
    /// 单飞由调用方保证（同一桶同一时刻只允许一个 rotate 在跑）。
    pub async fn rotate(
        &self,
        client: &reqwest::Client,
        budget: RotateBudget,
    ) -> Rotation {
        let before = self.health(client).await.ok();
        let ip_from = before.as_ref().map(|item| item.egress_ip.clone()).unwrap_or_default();
        let request = client
            .post(self.rotate_url())
            .basic_auth(&self.secret, Some(&self.secret))
            .timeout(Duration::from_secs(30))
            .send()
            .await;
        match request {
            Ok(response) if !response.status().is_success() => {
                return Rotation {
                    ok: false,
                    ip_from,
                    ip_to: String::new(),
                    detail: format!("rotate HTTP {}", response.status().as_u16()),
                };
            }
            Ok(_) => {}
            Err(error) => {
                return Rotation {
                    ok: false,
                    ip_from,
                    ip_to: String::new(),
                    detail: format!("rotate 请求失败：{}", describe(&error)),
                };
            }
        }
        // 轮询 healthz：ready 恢复且 IP 与换前不同才算成功。IP 未变视为失败
        // （ISP 常回同一地址），由调用方按预算决定是否重拨。
        let deadline = tokio::time::Instant::now() + budget.timeout;
        let mut last_ip = ip_from.clone();
        let mut last_error = String::new();
        loop {
            if tokio::time::Instant::now() >= deadline {
                return Rotation {
                    ok: false,
                    ip_from,
                    ip_to: last_ip,
                    detail: format!(
                        "换 IP 超时（{}s）：{}",
                        budget.timeout.as_secs(),
                        if last_error.is_empty() {
                            "IP 未变化".to_string()
                        } else {
                            last_error
                        }
                    ),
                };
            }
            tokio::time::sleep(budget.poll).await;
            match self.health(client).await {
                Ok(health) => {
                    last_error.clear();
                    last_ip = health.egress_ip.clone();
                    if health.ready && !health.egress_ip.is_empty() && health.egress_ip != ip_from {
                        return Rotation {
                            ok: true,
                            ip_from,
                            ip_to: health.egress_ip,
                            detail: String::new(),
                        };
                    }
                }
                Err(error) => last_error = error,
            }
        }
    }
}

/// 描述 reqwest 错误但**不包含 URL**（URL 带 Basic 凭据时不能进日志）。
fn describe(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "超时".to_string()
    } else if error.is_connect() {
        "连接失败".to_string()
    } else if error.is_body() || error.is_decode() {
        "响应体错误".to_string()
    } else {
        "网络错误".to_string()
    }
}

/// 45 秒的"就绪宽限"判据：设备侧 ready 可能短暂为 false（重启中），
/// 调用方在宽限内继续等，超宽限才按不健康处理（对齐 proxy_opencode 的
/// PROBE_READY_GRACE_S=45s）。
pub const READY_GRACE: Duration = Duration::from_secs(45);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_health_full_shape() {
        let health = parse_health(&json!({
            "egress": "owin10-mobile",
            "ready": true,
            "egress_ip": "36.149.54.105",
            "egress_ip_at": "2026-12-13T17:07:03Z",
            "egress_probe_ok": true,
            "tunnels_active": 0
        }))
        .unwrap();
        assert_eq!(health.egress, "owin10-mobile");
        assert!(health.usable());
    }

    #[test]
    fn parse_health_missing_probe_flag_defaults_ok() {
        let health = parse_health(&json!({
            "egress": "cc9",
            "ready": true,
            "egress_ip": "122.195.202.201"
        }))
        .unwrap();
        assert!(health.probe_ok);
        assert!(health.usable());
    }

    #[test]
    fn parse_health_rejects_missing_egress_and_marks_unusable() {
        assert!(parse_health(&json!({"ready": true})).is_err());
        let health = parse_health(&json!({"egress": "x", "ready": false, "egress_ip": "1.2.3.4"})).unwrap();
        assert!(!health.usable());
        let health = parse_health(&json!({"egress": "x", "ready": true, "egress_ip": ""})).unwrap();
        assert!(!health.usable());
        let health = parse_health(&json!({"egress": "x", "ready": true, "egress_ip": "1.2.3.4", "egress_probe_ok": false})).unwrap();
        assert!(!health.usable());
    }

    #[test]
    fn agent_urls_normalize_trailing_slash() {
        let agent = Agent {
            base: "http://100.99.99.98:10007/".to_string(),
            secret: "secret".to_string(),
        };
        assert_eq!(agent.healthz_url(), "http://100.99.99.98:10007/healthz");
        assert_eq!(agent.rotate_url(), "http://100.99.99.98:10007/rotate");
    }

    #[test]
    fn rotation_result_fields_are_distinct() {
        let rotation = Rotation {
            ok: false,
            ip_from: "1.1.1.1".to_string(),
            ip_to: String::new(),
            detail: "IP 未变化".to_string(),
        };
        assert!(!rotation.ok);
        assert_eq!(rotation.ip_from, "1.1.1.1");
    }
}
