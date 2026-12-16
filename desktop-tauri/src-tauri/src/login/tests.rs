//! 登录模块单元测试。

use serde_json::{json, Value};

use super::*;

#[cfg(test)]
mod trae_repro_tests {
    use serde_json::{json, Value};

use super::*;

    struct TempDirGuard(std::path::PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let ty = entry.file_type().unwrap();
            let to = dst.join(entry.file_name());
            if ty.is_dir() {
                copy_dir_all(&entry.path(), &to);
            } else {
                std::fs::copy(entry.path(), to).unwrap();
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn trae_managed_login_repro() {
        let home_dir = std::env::var_os("USERPROFILE")
            .map(std::path::PathBuf::from)
            .expect("USERPROFILE missing");
        let src_plugins = home_dir.join(".agent2api").join("plugins");
        let src_trae = src_plugins.join("agent2api-wasm-trae").join("0.1.4-beta.1");
        assert!(src_trae.is_dir(), "missing installed trae plugin at {}", src_trae.display());

        let tmp_home = std::env::temp_dir().join(format!("a2a-trae-repro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_home);
        let _guard = TempDirGuard(tmp_home.clone());

        copy_dir_all(
            &src_trae,
            &tmp_home.join("plugins").join("agent2api-wasm-trae").join("0.1.4-beta.1"),
        );
        let raw_plugins: Value = serde_json::from_str(
            &std::fs::read_to_string(src_plugins.join("plugins.json")).unwrap(),
        )
        .unwrap();
        let packs: Vec<Value> = raw_plugins["packs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|pack| pack["id"].as_str() == Some("agent2api-wasm-trae"))
            .cloned()
            .collect();
        assert_eq!(packs.len(), 1, "expected 1 trae pack in plugins.json");
        std::fs::write(
            tmp_home.join("plugins").join("plugins.json"),
            serde_json::to_string_pretty(&json!({ "packs": packs })).unwrap(),
        )
        .unwrap();

        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        assert_ne!(port, 3065);

        std::env::set_var("AGENT2API_PROXY_HOME", &tmp_home);
        std::env::set_var("AGENT2API_PROXY_PORT", port.to_string());
        std::env::set_var("AGENT2API_HOST", "127.0.0.1");

        let mut state = crate::server::ServerState::bootstrap(
            port,
            std::net::IpAddr::from([127, 0, 0, 1]),
        )
        .expect("bootstrap");
        crate::server::access::attach_db(state.db().cloned());
        state.local_panel = true;
        let server_handle = crate::server::start_managed(&state).expect("start_managed");
        let session = crate::server::access::local_session::issue().expect("issue local session");
        let token = session.access_token;

        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        let base = format!("http://127.0.0.1:{port}");

        let mut methods_ready = false;
        for i in 0..60 {
            let res = client
                .get(format!("{base}/api/session/login/methods?provider=trae&locale=zh-CN"))
                .header("x-panel-token", &token)
                .send()
                .await;
            if let Ok(resp) = res {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                if i == 0 || status.is_success() {
                    println!("METHODS[{i}] status={status} body={text}");
                }
                if status.is_success() {
                    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    if v["methods"].as_array().is_some_and(|a| !a.is_empty()) {
                        methods_ready = true;
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert!(methods_ready, "trae login methods did not become ready in time");

        let start_resp = client
            .post(format!("{base}/api/session/login/start"))
            .header("x-panel-token", &token)
            .json(&json!({
                "provider": "trae",
                "methodIndex": 0,
                "inputs": { "variant": "solo" },
                "mode": "embedded",
                "locale": "zh-CN",
                "proxy": null
            }))
            .send()
            .await
            .expect("start request");
        let start_status = start_resp.status();
        let start_text = start_resp.text().await.unwrap_or_default();
        println!("START status={start_status} body={start_text}");

        if let Ok(start_json) = serde_json::from_str::<Value>(&start_text) {
            if let Some(flow) = start_json["state"].as_str().or_else(|| start_json["flow"].as_str()) {
                let mut auth_url: Option<String> = None;
                let mut last_inter = String::new();
                let mut last_wait = String::new();
                for i in 0..40 {
                    let ir = client
                        .get(format!("{base}/api/session/login/interaction?state={flow}"))
                        .header("x-panel-token", &token)
                        .send()
                        .await
                        .unwrap();
                    let is = ir.status();
                    let it = ir.text().await.unwrap_or_default();
                    if it != last_inter {
                        println!("INTER[{i}] status={is} body={it}");
                        last_inter = it.clone();
                    }
                    let wr = client
                        .get(format!("{base}/api/session/login/wait?state={flow}"))
                        .header("x-panel-token", &token)
                        .send()
                        .await
                        .unwrap();
                    let ws = wr.status();
                    let wt = wr.text().await.unwrap_or_default();
                    if wt != last_wait {
                        println!("WAIT[{i}] status={ws} body={wt}");
                        last_wait = wt.clone();
                    }
                    if let Ok(iv) = serde_json::from_str::<Value>(&it) {
                        if let Some(u) = iv["interaction"]["url"].as_str().filter(|s| !s.is_empty()) {
                            auth_url = Some(u.to_string());
                            break;
                        }
                        if iv["interaction"].is_null() && i > 5 {
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }

                if let Some(u) = auth_url {
                    println!("AUTH_URL={u}");
                    if let Ok(parsed) = url::Url::parse(&u) {
                        let cb = parsed.query_pairs().find(|(k, _)| k == "auth_callback_url").map(|(_, v)| v.into_owned());
                        println!("CALLBACK_URL={cb:?}");
                        if let Some(cb_url) = cb {
                            let mut cb_parsed = url::Url::parse(&cb_url).unwrap();
                            cb_parsed.query_pairs_mut().append_pair("authCode", "smoke_test_code_123");
                            let cb_res = client.get(cb_parsed).send().await;
                            match cb_res {
                                Ok(r) => println!("CB_RESP status={} body={}", r.status(), r.text().await.unwrap_or_default()),
                                Err(e) => println!("CB_RESP err={e}"),
                            }
                            for j in 0..20 {
                                let ir = client
                                    .get(format!("{base}/api/session/login/interaction?state={flow}"))
                                    .header("x-panel-token", &token)
                                    .send()
                                    .await
                                    .unwrap();
                                println!("POST_CB INTER[{j}] status={} body={}", ir.status(), ir.text().await.unwrap_or_default());
                                let wr = client
                                    .get(format!("{base}/api/session/login/wait?state={flow}"))
                                    .header("x-panel-token", &token)
                                    .send()
                                    .await
                                    .unwrap();
                                let ws = wr.status();
                                let wt = wr.text().await.unwrap_or_default();
                                println!("POST_CB WAIT[{j}] status={ws} body={wt}");
                                let wv: Value = serde_json::from_str(&wt).unwrap_or(Value::Null);
                                if wv["done"].as_bool() == Some(true) || !ws.is_success() {
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(250)).await;
                            }
                        }
                    }
                }
            }
        }

        if let Ok(logs_resp) = client
            .get(format!("{base}/api/logs?limit=100"))
            .header("x-panel-token", &token)
            .send()
            .await
        {
            println!("SERVER_LOGS: {}", logs_resp.text().await.unwrap_or_default());
        }

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        server_handle.request_shutdown_until(deadline);
        let _ = server_handle.wait_shutdown().await;
    }

    #[test]
    fn task_gone_ignores_remote_session_expiry() {
        assert!(task_gone("登录任务不存在或已过期"));
        assert!(task_gone("登录已过期，请重新发起"));
        assert!(!task_gone("远端登录已过期，请重新登录"));
        assert!(!task_gone("需要登录远端服务器"));
        assert!(!task_gone("服务器已切换，请重新操作"));
    }

    #[test]
    fn dynamic_navigation_detects_local_callbacks_and_loopback_pages() {
        let auth = url::Url::parse(
            "https://www.trae.cn/login?auth_callback_url=http%3A%2F%2F127.0.0.1%3A54321%2Fauthorize",
        )
        .unwrap();
        let policy = DynamicNavigation::new("trae", &auth, &json!({ "allowedHosts": ["trae.cn"] })).unwrap();
        assert!(policy.has_local_callback());
        assert!(!policy.matches_loopback_page(&auth));
        let callback = url::Url::parse("http://127.0.0.1:54321/authorize?code=abc").unwrap();
        assert!(policy.is_callback(&callback));

        let device_auth = url::Url::parse("https://github.com/login/device").unwrap();
        let device_policy =
            DynamicNavigation::new("copilot", &device_auth, &json!({ "allowedHosts": ["github.com"] })).unwrap();
        assert!(!device_policy.has_local_callback());

        let loopback_auth = url::Url::parse("http://127.0.0.1:45678/login").unwrap();
        let loopback_policy = DynamicNavigation::new(
            "astudio",
            &loopback_auth,
            &json!({ "allowedHosts": ["127.0.0.1:45678"] }),
        )
        .unwrap();
        assert!(loopback_policy.matches_loopback_page(&loopback_auth));
    }

    #[test]
    fn kuku_cookie_snapshot_resolves_multi_subdomain_cookies() {
        let mk = |name: &'static str, value: &'static str, domain: &'static str| {
            tauri::webview::Cookie::build((name, value)).domain(domain).path("/").build()
        };
        let cookies = vec![
            mk("PANPSC", "passport_panpsc", "passport.baidu.com"),
            mk("PANPSC", "kuku_panpsc", "kuku.baidu.com"),
            mk("STOKEN", "passport_stoken", "passport.baidu.com"),
            mk("STOKEN", "root_stoken", ".baidu.com"),
            mk("STOKEN", "genflow_stoken", "kuku.baidu.com"),
            mk("PTOKEN", "root_ptoken", ".baidu.com"),
            mk("PTOKEN", "passport_ptoken", "passport.baidu.com"),
            mk("BAIDUID", "passport_baiduid", "passport.baidu.com"),
            mk("BAIDUID", "root_baiduid", ".baidu.com"),
            mk("BDUSS", "bduss_1234567890", ".baidu.com"),
            mk("BDUSS_BFESS", "bfess_1234567890", ".baidu.com"),
            mk("PSTM", "invalid space", "kuku.baidu.com"),
            tauri::webview::Cookie::build(("STOKEN", "subpath_stoken"))
                .domain("kuku.baidu.com")
                .path("/v2")
                .build(),
        ];

        let (header, bduss_key) = kuku_cookie_snapshot(&cookies);
        assert_eq!(
            bduss_key,
            Some(("bduss_1234567890".to_string(), "bfess_1234567890".to_string()))
        );
        assert_eq!(
            header,
            "BAIDUID=root_baiduid; BDUSS=bduss_1234567890; BDUSS_BFESS=bfess_1234567890; PANPSC=kuku_panpsc; PTOKEN=passport_ptoken; STOKEN=genflow_stoken"
        );
        assert!(kuku_login_url(&url::Url::parse("https://kuku.baidu.com/auth/callback").unwrap()));
        assert!(kuku_login_url(&url::Url::parse("https://wk.baidu.com/").unwrap()));
        assert!(!kuku_login_url(&url::Url::parse("https://evilbaidu.com/").unwrap()));
    }
}
