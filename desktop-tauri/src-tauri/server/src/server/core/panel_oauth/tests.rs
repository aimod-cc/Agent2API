use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use hmac::{Hmac, Mac};
use ring::rand::SystemRandom;
use ring::signature::{
    EcdsaKeyPair, Ed25519KeyPair, KeyPair as _, ECDSA_P256_SHA256_FIXED_SIGNING,
};
use serde_json::{json, Value};
use sha2::Sha256;
use tokio::sync::Mutex;

use super::flow::{self, OauthMode, OauthProvider};
use super::{oidc, PanelOauthSettings};
use crate::server::{access, config};

fn init_isolated_env() -> crate::server::db::test_temp::TempDb {
    let (db, guard) = crate::server::db::test_temp::TempDb::open("panel-oauth");
    config::init(Some(db.clone()));
    access::attach_db(Some(db));
    let hash = access::hash_password("admin-pass-123").expect("hash password");
    let _ = access::setup_admin("admin", &hash);
    guard
}

fn sign_hs256_jwt(claims: &Value, secret: &str) -> String {
    let header = URL_SAFE_NO_PAD.encode(json!({ "alg": "HS256", "typ": "JWT" }).to_string());
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signing_input = format!("{header}.{payload}");
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(signing_input.as_bytes());
    let sig = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    format!("{signing_input}.{sig}")
}

fn generate_es256_key_and_jwk(kid: &str) -> (EcdsaKeyPair, Value) {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
        .unwrap();
    let pub_bytes = pair.public_key().as_ref();
    assert_eq!(pub_bytes.len(), 65);
    assert_eq!(pub_bytes[0], 0x04);
    let x = URL_SAFE_NO_PAD.encode(&pub_bytes[1..33]);
    let y = URL_SAFE_NO_PAD.encode(&pub_bytes[33..65]);
    let jwk = json!({
        "kty": "EC",
        "crv": "P-256",
        "alg": "ES256",
        "use": "sig",
        "kid": kid,
        "x": x,
        "y": y,
    });
    (pair, jwk)
}

fn sign_es256_jwt(pair: &EcdsaKeyPair, kid: &str, claims: &Value) -> String {
    let rng = SystemRandom::new();
    let header = URL_SAFE_NO_PAD.encode(
        json!({ "alg": "ES256", "typ": "JWT", "kid": kid }).to_string(),
    );
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signing_input = format!("{header}.{payload}");
    let sig = pair.sign(&rng, signing_input.as_bytes()).unwrap();
    format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()))
}

fn generate_ed25519_key_and_jwk(kid: &str) -> (Ed25519KeyPair, Value) {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let pub_bytes = pair.public_key().as_ref();
    assert_eq!(pub_bytes.len(), 32);
    let jwk = json!({
        "kty": "OKP",
        "crv": "Ed25519",
        "alg": "EdDSA",
        "use": "sig",
        "kid": kid,
        "x": URL_SAFE_NO_PAD.encode(pub_bytes),
    });
    (pair, jwk)
}

fn sign_eddsa_jwt(pair: &Ed25519KeyPair, kid: &str, claims: &Value) -> String {
    let header = URL_SAFE_NO_PAD.encode(
        json!({ "alg": "EdDSA", "typ": "JWT", "kid": kid }).to_string(),
    );
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signing_input = format!("{header}.{payload}");
    let sig = pair.sign(signing_input.as_bytes());
    format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()))
}

#[test]
fn issuer_normalization_and_discovery_validation() {
    assert_eq!(
        oidc::normalize_issuer_url("https://auth.example.com/application/o/app/.well-known/openid-configuration/").unwrap(),
        "https://auth.example.com/application/o/app"
    );
    assert_eq!(
        oidc::normalize_issuer_url("http://127.0.0.1:9000/realms/main/").unwrap(),
        "http://127.0.0.1:9000/realms/main"
    );
    assert!(oidc::normalize_issuer_url("ftp://auth.example.com").is_err());
    assert!(oidc::normalize_issuer_url("https://user:pass@auth.example.com").is_err());

    let doc = json!({
        "issuer": "https://Auth.Example.com/application/o/app/",
        "authorization_endpoint": "https://auth.example.com/authorize",
        "token_endpoint": "https://auth.example.com/token",
        "jwks_uri": "https://auth.example.com/jwks",
        "userinfo_endpoint": "https://auth.example.com/userinfo",
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"]
    });
    let parsed = oidc::parse_discovery_document("https://auth.example.com/application/o/app", &doc).unwrap();
    assert_eq!(parsed.issuer, "https://Auth.Example.com/application/o/app/");

    let mismatched = json!({
        "issuer": "https://evil.example.com/app",
        "authorization_endpoint": "https://evil.example.com/authorize",
        "token_endpoint": "https://evil.example.com/token",
        "jwks_uri": "https://evil.example.com/jwks"
    });
    assert!(oidc::parse_discovery_document("https://auth.example.com/app", &mismatched).is_err());
}

#[test]
fn verify_id_token_supports_es256_eddsa_hs256_and_enforces_claims() {
    let now = 1_700_000_000i64;
    let issuer = "https://auth.example.com/realms/main";
    let client_id = "agent2api-client";
    let nonce = "nonce-123";

    let (es_pair, es_jwk) = generate_es256_key_and_jwk("es-key-1");
    let (ed_pair, ed_jwk) = generate_ed25519_key_and_jwk("ed-key-1");
    let keys = vec![es_jwk, ed_jwk];

    let valid_claims = json!({
        "iss": issuer,
        "sub": "User_Sub_01",
        "aud": client_id,
        "exp": now + 300,
        "iat": now - 10,
        "nonce": nonce,
        "email": "Alice@Example.com",
        "email_verified": true,
        "preferred_username": "Alice"
    });

    let es_token = sign_es256_jwt(&es_pair, "es-key-1", &valid_claims);
    let verified = oidc::verify_id_token_with_keys(
        &es_token,
        issuer,
        client_id,
        None,
        nonce,
        &keys,
        now,
    )
    .expect("ES256 token should verify");
    assert_eq!(verified["sub"], "User_Sub_01");

    let ed_token = sign_eddsa_jwt(&ed_pair, "ed-key-1", &valid_claims);
    assert!(oidc::verify_id_token_with_keys(
        &ed_token,
        issuer,
        client_id,
        None,
        nonce,
        &keys,
        now,
    )
    .is_ok());

    let hs_token = sign_hs256_jwt(&valid_claims, "super-secret-value-123");
    assert!(oidc::verify_id_token_with_keys(
        &hs_token,
        issuer,
        client_id,
        Some("super-secret-value-123"),
        nonce,
        &keys,
        now,
    )
    .is_ok());
    assert!(oidc::verify_id_token_with_keys(
        &hs_token,
        issuer,
        client_id,
        Some("wrong-secret"),
        nonce,
        &keys,
        now,
    )
    .is_err());

    // 错误 nonce 必须拒绝
    assert!(oidc::verify_id_token_with_keys(
        &es_token,
        issuer,
        client_id,
        None,
        "wrong-nonce",
        &keys,
        now,
    )
    .is_err());

    // 过期令牌必须拒绝
    let expired_claims = json!({
        "iss": issuer,
        "sub": "User_Sub_01",
        "aud": client_id,
        "exp": now - 120,
        "iat": now - 420,
        "nonce": nonce
    });
    let expired_token = sign_es256_jwt(&es_pair, "es-key-1", &expired_claims);
    assert!(oidc::verify_id_token_with_keys(
        &expired_token,
        issuer,
        client_id,
        None,
        nonce,
        &keys,
        now,
    )
    .is_err());

    // 多 aud 缺少 azp 必须拒绝
    let multi_aud_claims = json!({
        "iss": issuer,
        "sub": "User_Sub_01",
        "aud": [client_id, "other-client"],
        "exp": now + 300,
        "iat": now,
        "nonce": nonce
    });
    let multi_aud_token = sign_es256_jwt(&es_pair, "es-key-1", &multi_aud_claims);
    assert!(oidc::verify_id_token_with_keys(
        &multi_aud_token,
        issuer,
        client_id,
        None,
        nonce,
        &keys,
        now,
    )
    .is_err());

    // alg=none 必须拒绝
    let none_header = URL_SAFE_NO_PAD.encode(json!({ "alg": "none" }).to_string());
    let none_payload = URL_SAFE_NO_PAD.encode(valid_claims.to_string());
    assert!(oidc::verify_id_token_with_keys(
        &format!("{none_header}.{none_payload}."),
        issuer,
        client_id,
        None,
        nonce,
        &keys,
        now,
    )
    .is_err());
}

#[test]
fn settings_persistence_and_allowlist_rules() {
    crate::test_support::isolated(
        concat!(module_path!(), "::settings_persistence_and_allowlist_rules"),
        || {
            let _db = init_isolated_env();
            let err = super::save(
                json!({
                    "oidc": {
                        "enabled": true,
                        "clientId": "cid"
                    }
                })
                .as_object()
                .unwrap(),
            )
            .unwrap_err();
            assert_eq!(err.0, 400);

            let err_scope = super::save(
                json!({
                    "oidc": {
                        "enabled": true,
                        "issuerUrl": "https://auth.example.com",
                        "clientId": "cid",
                        "scopes": "email profile"
                    }
                })
                .as_object()
                .unwrap(),
            )
            .unwrap_err();
            assert!(err_scope.1.contains("openid"));

            let saved = super::save(
                json!({
                    "publicBaseUrl": "https://panel.example.com/",
                    "oidc": {
                        "enabled": true,
                        "displayName": "Authentik",
                        "issuerUrl": "https://auth.example.com/application/o/agent2api/",
                        "clientId": "my-client-id",
                        "clientSecret": "my-top-secret",
                        "scopes": "openid email profile groups",
                        "allowedUsers": "CaseSensitiveSub\nalice@example.com\nbob_user"
                    }
                })
                .as_object()
                .unwrap(),
            )
            .expect("save oidc settings");

            assert!(saved.oidc.enabled);
            assert_eq!(saved.oidc.display_name, "Authentik");
            assert_eq!(
                saved.oidc.issuer_url,
                "https://auth.example.com/application/o/agent2api"
            );
            assert_eq!(
                saved.oidc_secret().unwrap().as_deref().map(String::as_str),
                Some("my-top-secret")
            );
            let mgmt = saved.management_json();
            assert_eq!(mgmt["oidc"]["clientSecretSet"], true);
            assert!(!mgmt.to_string().contains("my-top-secret"));
            assert_eq!(saved.public_status_json()["oidc"], true);
            assert_eq!(saved.public_status_json()["oidcName"], "Authentik");

            // 大小写敏感的 sub 匹配 & 大小写不敏感的 username/verified-email 匹配
            assert!(saved.is_oidc_allowed("CaseSensitiveSub", "", "", false));
            assert!(!saved.is_oidc_allowed("casesensitivesub", "", "", false));
            assert!(saved.is_oidc_allowed("other-sub", "BOB_USER", "", false));
            assert!(saved.is_oidc_allowed("other-sub", "", "ALICE@EXAMPLE.COM", true));
            // 未验证邮箱不应通过 email 白名单
            assert!(!saved.is_oidc_allowed("other-sub", "", "alice@example.com", false));
            assert!(saved.oidc_unverified_email_hint("alice@example.com", false));

            // 绑定账号后即使 email_verified=false 也可按 sub 放行
            let after_bind = super::record_bound_oidc(
                "BoundSub_42",
                "carol",
                "carol@example.com",
                "Carol",
                false,
            )
            .unwrap();
            assert!(after_bind.is_oidc_allowed("BoundSub_42", "", "", false));

            // 允许清除 clientSecret（PKCE 公开客户端场景）
            let cleared = super::save(
                json!({ "oidc": { "clearClientSecret": true } })
                    .as_object()
                    .unwrap(),
            )
            .unwrap();
            assert!(cleared.oidc_secret().unwrap().is_none());
            assert_eq!(cleared.management_json()["oidc"]["clientSecretSet"], false);
        },
    );
}

#[derive(Clone)]
struct MockIdpState {
    issuer: String,
    expected_client_id: String,
    expected_secret: String,
    es_pair: Arc<EcdsaKeyPair>,
    jwk: Value,
    nonces: Arc<Mutex<HashMap<String, String>>>,
    userinfo_sub_override: Arc<Mutex<Option<String>>>,
    email_verified: Arc<Mutex<bool>>,
}

async fn mock_discovery(State(state): State<MockIdpState>) -> Json<Value> {
    Json(json!({
        "issuer": state.issuer,
        "authorization_endpoint": format!("{}/authorize", state.issuer),
        "token_endpoint": format!("{}/token", state.issuer),
        "jwks_uri": format!("{}/jwks", state.issuer),
        "userinfo_endpoint": format!("{}/userinfo", state.issuer),
        "token_endpoint_auth_methods_supported": ["client_secret_basic"]
    }))
}

async fn mock_jwks(State(state): State<MockIdpState>) -> Json<Value> {
    Json(json!({ "keys": [state.jwk] }))
}

async fn mock_token(
    State(state): State<MockIdpState>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let enc = |s: &str| {
        url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>()
    };
    let expected_basic = format!(
        "Basic {}",
        STANDARD.encode(format!(
            "{}:{}",
            enc(&state.expected_client_id),
            enc(&state.expected_secret)
        ))
    );
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != expected_basic {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_client" })),
        );
    }
    let code = form.get("code").cloned().unwrap_or_default();
    let nonce = state
        .nonces
        .lock()
        .await
        .remove(&code)
        .unwrap_or_else(|| "missing".to_string());
    let now = crate::server::logging::now_ms() / 1000;
    let email_verified = *state.email_verified.lock().await;
    let claims = json!({
        "iss": state.issuer,
        "sub": "oidc-user-99",
        "aud": state.expected_client_id,
        "exp": now + 300,
        "iat": now,
        "nonce": nonce,
        "email": "sso-admin@example.com",
        "email_verified": email_verified,
        "preferred_username": "sso_admin",
        "name": "SSO Admin"
    });
    let id_token = sign_es256_jwt(&state.es_pair, "mock-kid", &claims);
    (
        StatusCode::OK,
        Json(json!({
            "access_token": "mock-access-token",
            "token_type": "Bearer",
            "id_token": id_token
        })),
    )
}

async fn mock_userinfo(State(state): State<MockIdpState>) -> Json<Value> {
    let sub = state
        .userinfo_sub_override
        .lock()
        .await
        .clone()
        .unwrap_or_else(|| "oidc-user-99".to_string());
    Json(json!({
        "sub": sub,
        "email": "sso-admin@example.com",
        "preferred_username": "sso_admin",
        "name": "SSO Admin"
    }))
}

#[test]
fn end_to_end_oidc_bind_login_and_userinfo_sub_check() {
    crate::test_support::isolated(
        concat!(module_path!(), "::end_to_end_oidc_bind_login_and_userinfo_sub_check"),
        || {
            let _db = init_isolated_env();
            oidc::set_test_direct_http(true);

            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async {
                let (es_pair, jwk) = generate_es256_key_and_jwk("mock-kid");
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr: SocketAddr = listener.local_addr().unwrap();
                let issuer = format!("http://{addr}/oidc");
                let state = MockIdpState {
                    issuer: issuer.clone(),
                    expected_client_id: "client+1".to_string(),
                    expected_secret: "secret/1".to_string(),
                    es_pair: Arc::new(es_pair),
                    jwk,
                    nonces: Arc::new(Mutex::new(HashMap::new())),
                    userinfo_sub_override: Arc::new(Mutex::new(None)),
                    email_verified: Arc::new(Mutex::new(false)),
                };
                let app = Router::new()
                    .route("/oidc/.well-known/openid-configuration", get(mock_discovery))
                    .route("/oidc/jwks", get(mock_jwks))
                    .route("/oidc/token", post(mock_token))
                    .route("/oidc/userinfo", get(mock_userinfo))
                    .with_state(state.clone());
                let server = tokio::spawn(async move {
                    let _ = axum::serve(listener, app).await;
                });

                super::save(
                    json!({
                        "publicBaseUrl": "https://panel.example.com",
                        "oidc": {
                            "enabled": true,
                            "displayName": "Corp SSO",
                            "issuerUrl": issuer,
                            "clientId": "client+1",
                            "clientSecret": "secret/1"
                        }
                    })
                    .as_object()
                    .unwrap(),
                )
                .unwrap();

                // 1. 绑定当前 OIDC 账号（即使 email_verified=false 也能按 sub 绑定并登录）
                let (flow_state, auth_url) = flow::start_flow(
                    OauthProvider::Oidc,
                    OauthMode::Bind,
                    true,
                    "",
                    "https://panel.example.com",
                )
                .await
                .expect("start bind flow");
                let parsed = url::Url::parse(&auth_url).unwrap();
                let query: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
                assert_eq!(query.get("state").map(String::as_str), Some(flow_state.as_str()));
                let nonce = query.get("nonce").cloned().unwrap();
                state.nonces.lock().await.insert("code-bind".to_string(), nonce);

                let bind_res = flow::complete_callback(&flow_state, Some("code-bind"), None, "127.0.0.1").await;
                assert!(bind_res.error.is_none(), "bind failed: {:?}", bind_res.error);
                assert_eq!(bind_res.provider_label, "Corp SSO");
                let current = PanelOauthSettings::current();
                assert_eq!(current.oidc.bound_accounts.len(), 1);
                assert_eq!(current.oidc.bound_accounts[0].id, "oidc-user-99");

                // 2. 使用绑定好的 OIDC 账号发起登录并换取面板会话票据
                let (login_state, login_url) = flow::start_flow(
                    OauthProvider::Oidc,
                    OauthMode::Login,
                    false,
                    "/m",
                    "https://panel.example.com",
                )
                .await
                .expect("start login flow");
                let login_parsed = url::Url::parse(&login_url).unwrap();
                let login_query: HashMap<String, String> = login_parsed.query_pairs().into_owned().collect();
                state.nonces.lock().await.insert(
                    "code-login".to_string(),
                    login_query.get("nonce").cloned().unwrap(),
                );
                let login_res = flow::complete_callback(&login_state, Some("code-login"), None, "127.0.0.1").await;
                assert!(login_res.error.is_none(), "login failed: {:?}", login_res.error);
                assert_eq!(login_res.next, "/m");
                let ticket = login_res.ticket.expect("ticket issued");
                assert!(flow::take_ticket(&ticket).is_some());
                // 一次性票据不可重复消费
                assert!(flow::take_ticket(&ticket).is_none());

                // 3. userinfo 返回不一致 sub 必须拒绝
                *state.userinfo_sub_override.lock().await = Some("evil-sub".to_string());
                let (bad_state, bad_url) = flow::start_flow(
                    OauthProvider::Oidc,
                    OauthMode::Login,
                    false,
                    "",
                    "https://panel.example.com",
                )
                .await
                .unwrap();
                let bad_parsed = url::Url::parse(&bad_url).unwrap();
                let bad_query: HashMap<String, String> = bad_parsed.query_pairs().into_owned().collect();
                state.nonces.lock().await.insert(
                    "code-bad".to_string(),
                    bad_query.get("nonce").cloned().unwrap(),
                );
                let bad_res = flow::complete_callback(&bad_state, Some("code-bad"), None, "127.0.0.1").await;
                assert!(bad_res.error.is_some());

                server.abort();
            });
        },
    );
}
