//! 与领取状态 CAS 同锁提交的状态转换。检查失败或版本冲突均不能占用/消费租约。
use super::*;
use crate::server::core::login::sms::{
    check_alicom4_response, check_geetest4_response, check_tcaptcha_response, check_token_response,
    check_yidun_response, valid_alicom4_captcha_id, valid_aliyun_config, valid_dingxiang_config,
    valid_geetest4_config, valid_hcaptcha_config, valid_recaptcha_config, valid_tcaptcha_config,
    valid_turnstile_config, valid_yidun_config,
};

pub(super) struct Transition {
    pub value: Option<Value>,
    change: Change,
}

enum Change {
    None,
    Publish(String, Value),
    Assign(String, String),
    Submit(String, bool),
    Consume(String),
}

impl Transition {
    fn none() -> Self { Self { value: None, change: Change::None } }
    pub fn commit(self, leases: &mut Registry, state: &mut Transient, context: &Context) {
        match self.change {
            Change::None => {}
            Change::Publish(id, meta) => {
                if let Some(entry) = leases.entries.get_mut(&id) {
                    entry.meta = Some(meta);
                }
                crate::server::core::panel_events::notify(
                    crate::server::core::panel_events::Change::ClaimVerification,
                );
            }
            Change::Assign(id, client) => { if let Some(entry) = leases.entries.get_mut(&id) { entry.client = Some(client); } }
            Change::Submit(id, terminal) => {
                if terminal { leases.remove(&id, state); }
                else if let Some(entry) = leases.entries.get_mut(&id) { entry.phase = Phase::Submitted; }
                if let Some(call) = &context.verification { call.committed.store(true, Ordering::Release); }
            }
            Change::Consume(id) => { leases.remove(&id, state); }
        }
    }
}

fn denied() -> proto::WireError { failure(403, "forbidden", "领取验证状态与宿主租约不匹配") }

fn valid_state(value: &Value, now: i64) -> Result<(), proto::WireError> {
    let fields = value.as_object().ok_or_else(denied)?;
    if fields.keys().any(|key| !["binding", "clients", "request", "consumed"].contains(&key.as_str()))
        || value.to_string().len() > 64 * 1024 { return Err(denied()); }
    text(value, "binding", 256)?;
    let clients = value["clients"].as_object().filter(|clients| clients.len() <= 32).ok_or_else(denied)?;
    for (id, client) in clients {
        if id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control)
            || !client["ready"].is_boolean() || client.as_object().is_none_or(|fields| fields.len() != 2)
            || client["seenAt"].as_i64().is_none_or(|at| at <= 0 || at > now || now.saturating_sub(at) >= 40_000) {
            return Err(denied());
        }
    }
    let consumed = value["consumed"].as_array().filter(|items| items.len() <= 128).ok_or_else(denied)?;
    for item in consumed {
        if item.as_object().is_none_or(|fields| fields.len() != 2)
            || item["hash"].as_str().is_none_or(|hash| hash.len() != 32 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
            || item["at"].as_i64().is_none_or(|at| at <= 0 || at > now || now.saturating_sub(at) >= 120_000) {
            return Err(denied());
        }
    }
    if !value["request"].is_null() && !value["request"].is_object() { return Err(denied()); }
    Ok(())
}

fn opt_str_field<'a>(config: &'a Value, key: &str) -> Result<Option<&'a str>, proto::WireError> {
    match config.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(denied()),
    }
}

fn validate_claim_config(entry: &Entry, config: &Value) -> Result<(), proto::WireError> {
    let fields = config.as_object().ok_or_else(denied)?;
    if config["enabled"] != true
        || config["provider"] != entry.binding.provider
        || config["accountId"] != entry.binding.account
        || config["configId"] != entry.config
    {
        return Err(denied());
    }
    if let Some(skip) = config.get("skipModelRequest") {
        if !skip.is_boolean() {
            return Err(denied());
        }
    }
    let engine = config.get("engine").and_then(Value::as_str).ok_or_else(denied)?;
    const COMMON_KEYS: &[&str] = &["enabled", "engine", "provider", "accountId", "configId", "skipModelRequest"];
    let engine_keys: &[&str] = match engine {
        "aliyun" => &["prefix", "sceneId", "region", "protocol"],
        "tcaptcha" => &["appId", "aidEncrypted", "region"],
        "geetest4" => &["captchaId", "riskType"],
        "alicom4" => &["captchaId"],
        "geetest" => &["gt", "challenge", "success", "new_captcha"],
        "yidun" => &["captchaId", "mode"],
        "dingxiang" => &["appId", "style"],
        "turnstile" => &["siteKey", "action", "cData"],
        "recaptcha" => &["siteKey", "mirror", "size"],
        "hcaptcha" => &["siteKey", "size"],
        _ => return Err(denied()),
    };
    if fields.keys().any(|key| !COMMON_KEYS.contains(&key.as_str()) && !engine_keys.contains(&key.as_str())) {
        return Err(denied());
    }
    let valid = match engine {
        "aliyun" => {
            let prefix = text(config, "prefix", 256)?;
            let scene_id = text(config, "sceneId", 256)?;
            let region = text(config, "region", 256)?;
            let protocol = opt_str_field(config, "protocol")?;
            valid_aliyun_config(protocol, prefix, scene_id, region)
        }
        "tcaptcha" => {
            let app_id = text(config, "appId", 64)?;
            let aid_encrypted = opt_str_field(config, "aidEncrypted")?;
            let region = opt_str_field(config, "region")?;
            valid_tcaptcha_config(app_id, aid_encrypted, region)
        }
        "geetest4" => {
            let captcha_id = text(config, "captchaId", 128)?;
            let risk_type = opt_str_field(config, "riskType")?;
            valid_geetest4_config(captcha_id, risk_type)
        }
        "alicom4" => {
            let captcha_id = text(config, "captchaId", 128)?;
            valid_alicom4_captcha_id(captcha_id)
        }
        "geetest" => {
            let gt = text(config, "gt", 128)?;
            let challenge = text(config, "challenge", 256)?;
            !gt.is_empty() && !challenge.is_empty()
                && config.get("success").is_some_and(Value::is_boolean)
                && config.get("new_captcha").is_some_and(Value::is_boolean)
        }
        "yidun" => {
            let captcha_id = text(config, "captchaId", 128)?;
            let mode = opt_str_field(config, "mode")?;
            valid_yidun_config(captcha_id, mode)
        }
        "dingxiang" => {
            let app_id = text(config, "appId", 128)?;
            let style = opt_str_field(config, "style")?;
            valid_dingxiang_config(app_id, style)
        }
        "turnstile" => {
            let site_key = text(config, "siteKey", 256)?;
            let action = opt_str_field(config, "action")?;
            let c_data = opt_str_field(config, "cData")?;
            valid_turnstile_config(site_key, action, c_data)
        }
        "recaptcha" => {
            let site_key = text(config, "siteKey", 256)?;
            let mirror = opt_str_field(config, "mirror")?;
            let size = opt_str_field(config, "size")?;
            valid_recaptcha_config(site_key, mirror, size)
        }
        "hcaptcha" => {
            let site_key = text(config, "siteKey", 256)?;
            let size = opt_str_field(config, "size")?;
            valid_hcaptcha_config(site_key, size)
        }
        _ => false,
    };
    if !valid {
        return Err(denied());
    }
    Ok(())
}

fn validate_claim_proof(config: &Value, proof: &str) -> Result<(), proto::WireError> {
    let invalid_proof = || failure(400, "bad_params", "领取验证回传凭据与引擎格式不匹配");
    let engine = config.get("engine").and_then(Value::as_str).ok_or_else(invalid_proof)?;
    if engine == "aliyun" {
        return Ok(());
    }
    let parsed: Value = serde_json::from_str(proof).map_err(|_| invalid_proof())?;
    let valid = match engine {
        "tcaptcha" => check_tcaptcha_response(&parsed),
        "geetest4" => check_geetest4_response(&parsed),
        "alicom4" => check_alicom4_response(&parsed),
        "yidun" => check_yidun_response(&parsed),
        "dingxiang" | "turnstile" => check_token_response(&parsed, 4096),
        "recaptcha" | "hcaptcha" => check_token_response(&parsed, 8192),
        "geetest" => {
            let challenge = config.get("challenge").and_then(Value::as_str).unwrap_or("");
            !challenge.is_empty()
                && parsed.as_object().is_some_and(|object| object.len() == 3)
                && parsed["geetest_challenge"].as_str().is_some_and(|val| {
                    !val.is_empty()
                        && val.len() <= 512
                        && !val.chars().any(char::is_control)
                        && val.starts_with(challenge)
                })
                && ["geetest_validate", "geetest_seccode"].iter().all(|key| {
                    parsed[*key].as_str().is_some_and(|val| {
                        !val.is_empty() && val.len() <= 1024 && !val.chars().any(char::is_control)
                    })
                })
        }
        _ => false,
    };
    if valid { Ok(()) } else { Err(invalid_proof()) }
}

fn meta(entry: &Entry, id: &str, request: &Value) -> Result<Value, proto::WireError> {
    if request.as_object().is_none_or(|fields| fields.len() != 10 || fields.keys().any(|key|
        !["requestId", "provider", "accountId", "planId", "planName", "configId", "config", "expiresAt", "clientId", "reply"].contains(&key.as_str())))
        || request["requestId"] != id || request["provider"] != entry.binding.provider || request["accountId"] != entry.binding.account
        || request["planId"] != entry.plan || request["configId"] != entry.config || request["expiresAt"].as_i64() != Some(entry.expires) {
        return Err(denied());
    }
    if request["planName"].as_str().is_none_or(|name| name.len() > 512 || name.chars().any(char::is_control)) { return Err(denied()); }
    validate_claim_config(entry, &request["config"])?;
    let mut result = request.clone();
    result.as_object_mut().ok_or_else(denied)?.remove("clientId");
    result.as_object_mut().ok_or_else(denied)?.remove("reply");
    Ok(result)
}

fn prune_public(before: &Value, now: i64) -> Value {
    if !before.is_object() { return json!({ "binding": null, "clients": {}, "request": null, "consumed": [] }); }
    let mut value = before.clone();
    if let Some(clients) = value["clients"].as_object_mut() {
        clients.retain(|_, client| client["seenAt"].as_i64().is_some_and(|at| at > 0 && at <= now && now.saturating_sub(at) < 40_000));
    }
    if let Some(used) = value["consumed"].as_array_mut() {
        used.retain(|item| item["at"].as_i64().is_some_and(|at| at > 0 && at <= now && now.saturating_sub(at) < 120_000));
    }
    value
}

fn poll_fields(call: &VerificationCall, before: &Value, next: &Value, bound: bool, now: i64) -> Result<(), proto::WireError> {
    let mut expected = prune_public(before, now);
    if !before.is_object() || !bound && expected["binding"] != next["binding"] {
        expected = json!({ "binding": next["binding"], "clients": {}, "request": null, "consumed": [] });
    }
    let client = call.payload["clientId"].as_str().ok_or_else(denied)?;
    if !expected["clients"].is_object() { expected["clients"] = json!({}); }
    let supplied = &next["clients"][client];
    if supplied["ready"] != call.payload["ready"] { return Err(denied()); }
    expected["clients"][client] = supplied.clone();
    if expected["binding"] != next["binding"] || expected["clients"] != next["clients"]
        || expected["consumed"] != next["consumed"] { return Err(denied()); }
    Ok(())
}

pub(super) fn prepare(leases: &Registry, context: &Context, namespace: &str, key: &str,
    params: &Value, before: &Value) -> Result<Transition, proto::WireError> {
    let next = &params["value"];
    let now = crate::server::logging::now_ms();
    let call = context.verification.as_ref().filter(|call| call.action.claim());
    let slot = leases.entries.iter().find(|(_, entry)| entry.namespace == namespace && entry.slot.key == key);
    if context.verification.as_ref().is_some_and(|call| !call.action.claim()) {
        if slot.is_none() { return Ok(Transition::none()); }
        return Err(denied());
    }
    if call.is_none() && slot.is_none() && !(context.claim_owner.is_some() && key == "claim-verification") {
        return Ok(Transition::none());
    }
    if let Some(call) = call {
        if params["ttl_ms"].as_i64().is_none_or(|ttl| !(1000..=120_000).contains(&ttl)) { return Err(denied()); }
        // 执行体/凭据已在锁外复核；锁内只处理已绑定字段及原子状态。
        // 一旦本账号有活租约，轮询/回传不能借其权限写另一个状态槽。
        if leases.entries.values().any(|entry| entry.binding.provider == call.provider && entry.binding.account == call.account
            && (entry.namespace != namespace || entry.slot.key != key)) { return Err(denied()); }
        if params["key"] != key || params["scope"] != "conversation" { return Err(denied()); }
    }
    valid_state(next, now)?;
    let Some((id, entry)) = slot else {
        if !next["request"].is_null() { return Err(denied()); }
        if let Some(call) = call {
            if call.action == Action::ClaimPoll { poll_fields(call, before, next, false, now)?; }
            else {
                let mut expected = prune_public(before, now);
                if !expected.is_object() || expected["binding"] != next["binding"] {
                    expected = json!({ "binding": next["binding"], "clients": {}, "request": null, "consumed": [] });
                }
                expected["request"] = Value::Null;
                if expected != *next { return Err(denied()); }
            }
        }
        return Ok(Transition::none());
    };
    if !entry.alive() || !entry.access(context) || params["schema"].as_u64() != Some(entry.slot.schema as u64) { return Err(denied()); }
    let old = &before["request"];
    let request = &next["request"];
    let owner = context.claim_owner.as_ref().is_some_and(|owner| owner.life.id == entry.owner_id);
    if owner {
        if request.is_null() {
            if old["requestId"] != *id { return Ok(Transition::none()); }
            let expected = prune_public(before, now);
            if next["binding"] != expected["binding"] || next["clients"] != expected["clients"]
                || next["consumed"] != expected["consumed"] { return Err(denied()); }
            return Ok(Transition { value: None, change: Change::Consume(id.clone()) });
        }
        let metadata = meta(entry, id, request)?;
        if let Some(saved) = &entry.meta {
            let expected = prune_public(before, now);
            if *saved != metadata || old != request || before["binding"] != next["binding"]
                || expected["clients"] != next["clients"] || expected["consumed"] != next["consumed"] { return Err(denied()); }
            return Ok(Transition::none());
        }
        if !old.is_null() || !request["clientId"].is_null() || !request["reply"].is_null() { return Err(denied()); }
        let expected = prune_public(before, now);
        if before["binding"] != next["binding"] || expected["clients"] != next["clients"] || expected["consumed"] != next["consumed"] {
            return Err(denied());
        }
        return Ok(Transition { value: None, change: Change::Publish(id.clone(), metadata) });
    }
    let call = call.ok_or_else(denied)?;
    if old.is_null() && entry.meta.is_none() {
        if !request.is_null() || call.action != Action::ClaimPoll { return Err(denied()); }
        poll_fields(call, before, next, true, now)?;
        return Ok(Transition::none());
    }
    if entry.meta.as_ref() != Some(&meta(entry, id, old)?) || old["clientId"].as_str() != entry.client.as_deref() {
        return Err(denied());
    }
    if call.action == Action::ClaimPoll {
        poll_fields(call, before, next, true, now)?;
        if request.is_null() || entry.meta.as_ref() != Some(&meta(entry, id, request)?) || old["reply"] != request["reply"] { return Err(denied()); }
        if old["clientId"] == request["clientId"] { return Ok(Transition::none()); }
        if entry.phase != Phase::Waiting || entry.client.is_some() || call.payload["ready"] != true
            || request["clientId"] != call.payload["clientId"] { return Err(denied()); }
        return Ok(Transition { value: None, change: Change::Assign(id.clone(), text(&call.payload, "clientId", 128)?.to_string()) });
    }
    if call.action == Action::ClaimComplete && call.payload["requestId"] != *id {
        if *next != prune_public(before, now) { return Err(denied()); }
        return Ok(Transition::none());
    }
    if call.action == Action::ClaimComplete && (call.payload["planId"] != entry.plan
        || call.payload["configId"] != entry.config || entry.client.as_deref() != call.payload["clientId"].as_str()) { return Err(denied()); }
    if call.action == Action::ClaimComplete && entry.phase == Phase::Submitted {
        if *next != prune_public(before, now) { return Err(denied()); }
        return Ok(Transition::none());
    }
    if call.action != Action::ClaimComplete || entry.phase != Phase::Waiting || call.committed.load(Ordering::Acquire)
        || call.payload["requestId"] != *id || call.payload["planId"] != entry.plan || call.payload["configId"] != entry.config
        || entry.client.as_deref() != call.payload["clientId"].as_str() || entry.client.is_none() || !old["reply"].is_null()
        || request.is_null() || entry.meta.as_ref() != Some(&meta(entry, id, request)?)
        || old["clientId"] != request["clientId"] { return Err(denied()); }
    let expected = prune_public(before, now);
    if next["binding"] != before["binding"] || next["clients"] != expected["clients"] { return Err(denied()); }
    let verified = call.payload["status"] == "verified";
    let proof = if verified { call.payload["param"].as_str().ok_or_else(denied)? } else { "" };
    if request["reply"] != json!({ "status": call.payload["status"], "param": proof }) { return Err(denied()); }
    let mut consumed = expected["consumed"].as_array().cloned().ok_or_else(denied)?;
    if verified {
        validate_claim_proof(&old["config"], proof)?;
        use sha2::{Digest, Sha256};
        let hash = format!("{:x}", Sha256::digest(proof.as_bytes()))[..32].to_string();
        if consumed.iter().any(|item| item["hash"] == hash) { return Err(failure(428, "verification_replayed", "这份领取验证已经使用，请重新验证")); }
        let appended = next["consumed"].as_array().and_then(|items| items.last()).filter(|item| item["hash"] == hash).ok_or_else(denied)?;
        consumed.push(appended.clone());
    }
    if next["consumed"] != json!(consumed) { return Err(denied()); }
    let mut value = next.clone();
    if !verified { value["request"] = Value::Null; }
    Ok(Transition { value: Some(value), change: Change::Submit(id.clone(), !verified) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_entry() -> Entry {
        Entry {
            owner: Weak::new(),
            owner_id: 1,
            binding: Binding {
                provider: "notrat".into(),
                account: "acc-1".into(),
                identity: "acc-1".into(),
                raw_identity: json!("acc-1"),
                credential: [0u8; 32],
            },
            slot: Slot {
                conversation: "notrat-daily-claim".into(),
                key: "claim-verification".into(),
                schema: 1,
            },
            namespace: "ns".into(),
            plan: "daily".into(),
            config: "cfg-1".into(),
            deadline: Instant::now() + Duration::from_secs(30),
            expires: 1_900_000_000_000,
            client: None,
            phase: Phase::Waiting,
            meta: None,
            end: CancellationToken::new(),
        }
    }

    fn base_cfg(engine: &str, extra: Value) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("enabled".into(), json!(true));
        obj.insert("engine".into(), json!(engine));
        obj.insert("provider".into(), json!("notrat"));
        obj.insert("accountId".into(), json!("acc-1"));
        obj.insert("configId".into(), json!("cfg-1"));
        if let Value::Object(map) = extra {
            for (k, v) in map {
                obj.insert(k, v);
            }
        }
        Value::Object(obj)
    }

    #[test]
    fn validates_all_ten_claim_captcha_configs() {
        let entry = test_entry();
        let valid_cases = vec![
            base_cfg("aliyun", json!({ "prefix": "hk1r5l", "sceneId": "1pkmy0x3", "region": "cn", "skipModelRequest": false, "protocol": "v2" })),
            base_cfg("aliyun", json!({ "prefix": "hk1r5l", "sceneId": "1pkmy0x3", "region": "sgp" })),
            base_cfg("tcaptcha", json!({ "appId": "190012345", "region": "cn" })),
            base_cfg("tcaptcha", json!({ "appId": "190012345", "aidEncrypted": "abc_123", "region": "global", "skipModelRequest": true })),
            base_cfg("geetest4", json!({ "captchaId": "id_123", "riskType": "slide" })),
            base_cfg("alicom4", json!({ "captchaId": "bb7f810ecc9f6d21dcf72bcae120c8c5" })),
            base_cfg("geetest", json!({ "gt": "gt-1", "challenge": "ch-1", "success": true, "new_captcha": true })),
            base_cfg("yidun", json!({ "captchaId": "yd_1", "mode": "popup" })),
            base_cfg("dingxiang", json!({ "appId": "dx_1", "style": "embed" })),
            base_cfg("turnstile", json!({ "siteKey": "0x4AAA", "action": "checkin", "cData": "cdata-1" })),
            base_cfg("recaptcha", json!({ "siteKey": "6Lc_1", "mirror": "recaptcha.net", "size": "normal" })),
            base_cfg("hcaptcha", json!({ "siteKey": "hc_1", "size": "compact" })),
        ];
        for cfg in valid_cases {
            assert!(validate_claim_config(&entry, &cfg).is_ok(), "should accept {cfg}");
        }

        let invalid_cases = vec![
            base_cfg("unknown", json!({})),
            base_cfg("tcaptcha", json!({ "appId": "190012345", "region": "eu" })),
            base_cfg("tcaptcha", json!({ "appId": "190012345", "extra": "nope" })),
            base_cfg("tcaptcha", json!({ "appId": "190012345", "skipModelRequest": "false" })),
            base_cfg("tcaptcha", json!({ "accountId": "acc-2", "appId": "190012345" })),
            base_cfg("geetest4", json!({ "captchaId": "id_123", "riskType": "invalid" })),
            base_cfg("geetest", json!({ "gt": "gt-1", "challenge": "ch-1", "success": "yes", "new_captcha": true })),
            base_cfg("recaptcha", json!({ "siteKey": "6Lc_1", "mirror": "evil.com" })),
            base_cfg("hcaptcha", json!({ "siteKey": "hc_1", "size": "huge" })),
        ];
        for cfg in invalid_cases {
            assert!(validate_claim_config(&entry, &cfg).is_err(), "should reject {cfg}");
        }
    }

    #[test]
    fn validates_all_ten_claim_captcha_proofs() {
        let valid_cases = vec![
            (json!({ "engine": "aliyun" }), "opaque-aliyun-param-123"),
            (json!({ "engine": "tcaptcha" }), r#"{"ticket":"t01_ok","randstr":"@ab1"}"#),
            (json!({ "engine": "geetest4" }), r#"{"lot_number":"1","captcha_output":"2","pass_token":"3","gen_time":"4"}"#),
            (json!({ "engine": "alicom4" }), r#"{"lot_number":"1","captcha_output":"2","pass_token":"3","gen_time":"4"}"#),
            (json!({ "engine": "geetest", "challenge": "ch-1" }), r#"{"geetest_challenge":"ch-1abc","geetest_validate":"val","geetest_seccode":"val|jordan"}"#),
            (json!({ "engine": "yidun" }), r#"{"validate":"yd-val"}"#),
            (json!({ "engine": "yidun" }), r#"{"validate":"yd-val","token":"yd-tok"}"#),
            (json!({ "engine": "dingxiang" }), r#"{"token":"dx-tok"}"#),
            (json!({ "engine": "turnstile" }), r#"{"token":"ts-tok"}"#),
            (json!({ "engine": "recaptcha" }), r#"{"token":"rc-tok"}"#),
            (json!({ "engine": "hcaptcha" }), r#"{"token":"hc-tok"}"#),
        ];
        for (cfg, proof) in valid_cases {
            assert!(validate_claim_proof(&cfg, proof).is_ok(), "should accept {cfg} -> {proof}");
        }

        let invalid_cases = vec![
            (json!({ "engine": "tcaptcha" }), "not-json"),
            (json!({ "engine": "tcaptcha" }), r#"{"ticket":"t01_ok"}"#),
            (json!({ "engine": "tcaptcha" }), r#"{"ticket":"t01_ok","randstr":"@ab1","extra":"x"}"#),
            (json!({ "engine": "geetest4" }), r#"{"lot_number":"1","captcha_output":"2","pass_token":"3"}"#),
            (json!({ "engine": "geetest", "challenge": "ch-1" }), r#"{"geetest_challenge":"other","geetest_validate":"val","geetest_seccode":"sec"}"#),
            (json!({ "engine": "yidun" }), r#"{"token":"only-token"}"#),
            (json!({ "engine": "turnstile" }), r#"{"token":""}"#),
            (json!({ "engine": "hcaptcha" }), r#"{"token":"ok","extra":"bad"}"#),
        ];
        for (cfg, proof) in invalid_cases {
            assert!(validate_claim_proof(&cfg, proof).is_err(), "should reject {cfg} -> {proof}");
        }
    }
}
