use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::types::{AdCopy, Advertisement};

fn copy(title: &str, description: &str, link_label: &str, tags: &[&str]) -> AdCopy {
    AdCopy {
        title: title.to_string(),
        description: description.to_string(),
        link_label: link_label.to_string(),
        tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
        note: String::new(),
    }
}

fn translations(entries: [(&str, AdCopy); 6]) -> BTreeMap<String, AdCopy> {
    entries
        .into_iter()
        .map(|(locale, item)| (locale.to_string(), item))
        .collect()
}

fn default_items() -> Vec<Advertisement> {
    vec![
        Advertisement {
            id: "beichen".into(),
            category: "provider".into(),
            preset_key: "beichen".into(),
            order: 10,
            starts_at: None,
            ends_at: None,
            url: "https://beichenapi.com/register?aff=QWJJYF7PT8SY".into(),
            image_url: "assets/providers/beichen.png".into(),
            image_dark_url: String::new(),
            tone: "gold".into(),
            translations: translations([
                ("zh-Hans", copy("北辰 API 中转站", "聚合多家主流模型，兼容 OpenAI 协议，提供流式响应与长思考模型连接支持。", "注册 / 获取 API Key", &["OpenAI", "流式响应", "长连接支持"])),
                ("zh-Hant", copy("北辰 API 中轉站", "整合多家主流模型，相容 OpenAI 協定，提供串流回應與長思考模型連線支援。", "註冊 / 取得 API Key", &["OpenAI", "串流回應", "長連線支援"])),
                ("en", copy("Beichen API", "Access multiple leading model providers through an OpenAI-compatible API, with streaming responses and connection support for long-reasoning models.", "Register / Get API Key", &["OpenAI", "Streaming responses", "Long-lived connections"])),
                ("ja", copy("北辰 API", "複数の主要モデルを OpenAI 互換 API で利用でき、ストリーミング応答と長時間推論モデルの接続に対応しています。", "登録 / API Key を取得", &["OpenAI", "ストリーミング応答", "長時間接続に対応"])),
                ("ko", copy("Beichen API", "여러 주요 모델을 OpenAI 호환 API로 제공하며, 스트리밍 응답과 장시간 추론 모델의 연결을 지원합니다.", "가입 / API Key 받기", &["OpenAI", "스트리밍 응답", "장시간 연결 지원"])),
                ("pt-BR", copy("Beichen API", "Acesse vários modelos de referência por uma API compatível com OpenAI, com respostas em streaming e suporte à conexão de modelos de raciocínio prolongado.", "Cadastrar / Obter API Key", &["OpenAI", "Respostas em streaming", "Conexões prolongadas"])),
            ]),
        },
        Advertisement {
            id: "ipwo".into(),
            category: "proxy".into(),
            preset_key: String::new(),
            order: 10,
            starts_at: None,
            ends_at: None,
            url: "https://www.ipwo.net/?code=LQW28BAYK".into(),
            image_url: "assets/sponsors/ipwo.png".into(),
            image_dark_url: String::new(),
            tone: "blue".into(),
            translations: translations([
                ("zh-Hans", copy("IPWO 家庭住宅 IP", "动态、静态与不限量住宅代理，支持国家及城市级定位，为账号与服务线路提供更多出口选择。", "获取住宅 IP", &["HTTP(S) / SOCKS5", "动态 / 静态住宅"])),
                ("zh-Hant", copy("IPWO 家庭住宅 IP", "動態、靜態與不限量住宅代理，支援國家及城市級定位，為帳號與服務線路提供更多出口選擇。", "取得住宅 IP", &["HTTP(S) / SOCKS5", "動態 / 靜態住宅"])),
                ("en", copy("IPWO Residential IPs", "Rotating, static and unlimited residential proxy plans with country- and city-level targeting, offering more exit options for accounts and service routes.", "Get residential IPs", &["HTTP(S) / SOCKS5", "Rotating / Static residential"])),
                ("ja", copy("IPWO 住宅用 IP", "動的・静的・無制限の住宅用プロキシで、国・都市単位の指定に対応。アカウントやサービスの通信経路を用途に合わせて選べます。", "住宅用 IP を取得", &["HTTP(S) / SOCKS5", "動的 / 静的住宅用"])),
                ("ko", copy("IPWO 주거용 IP", "국가·도시 단위 지정이 가능한 동적·고정·무제한 주거용 프록시로 계정과 서비스의 연결 경로를 다양하게 선택할 수 있습니다.", "주거용 IP 받기", &["HTTP(S) / SOCKS5", "동적 / 고정 주거용"])),
                ("pt-BR", copy("IPs residenciais IPWO", "Planos de proxies residenciais dinâmicos, estáticos e ilimitados, com seleção por país e cidade e mais opções de saída para contas e rotas de serviço.", "Obter IPs residenciais", &["HTTP(S) / SOCKS5", "IPs dinâmicos / estáticos"])),
            ]),
        },
        Advertisement {
            id: "proxylane".into(),
            category: "proxy".into(),
            preset_key: String::new(),
            order: 20,
            starts_at: None,
            ends_at: None,
            url: "https://proxylane.dev/zh-cn/isp-proxies?utm_source=agent2api&utm_medium=partnership&utm_campaign=agent2api_202610&utm_content=client".into(),
            image_url: "assets/proxylane-logo-for-light-bg.png".into(),
            image_dark_url: "assets/proxylane-logo-for-dark-bg.png".into(),
            tone: "neutral".into(),
            translations: translations([
                ("zh-Hans", copy("ProxyLane 静态住宅 IP", "AI 账号专用静态住宅 IP：Scamalytics 低欺诈评分，不限流量，首单 75 折（AGENT2API25）。", "去获取", &[])),
                ("zh-Hant", copy("ProxyLane 靜態住宅 IP", "AI 帳號專用靜態住宅 IP：Scamalytics 低詐欺評分，不限流量，首單 75 折（AGENT2API25）。", "前往取得", &[])),
                ("en", copy("ProxyLane Static Residential IPs", "Static residential IPs for AI accounts: low Scamalytics fraud scores, unlimited traffic, and 25% off your first purchase (AGENT2API25).", "Get one", &[])),
                ("ja", copy("ProxyLane 静的住宅用 IP", "AI アカウント専用の静的住宅用 IP：Scamalytics の不正スコアが低く、通信量無制限、初回購入 25% オフ（AGENT2API25）。", "取得する", &[])),
                ("ko", copy("ProxyLane 고정 주거용 IP", "AI 계정 전용 고정 주거용 IP: 낮은 Scamalytics 사기 점수, 트래픽 무제한, 첫 구매 25% 할인(AGENT2API25).", "받으러 가기", &[])),
                ("pt-BR", copy("IPs residenciais estáticos ProxyLane", "IPs residenciais estáticos para contas de IA: baixa pontuação de fraude no Scamalytics, tráfego ilimitado e 25% de desconto na primeira compra (AGENT2API25).", "Obter agora", &[])),
            ]),
        },
    ]
}

/// 尚未连上官网或分发源时的内置默认快照：默认展示，待远端明确返回新状态后再切换。
pub(super) fn snapshot(server_time: i64, expires_in_seconds: u64) -> Value {
    let items: Vec<Value> = default_items()
        .into_iter()
        .map(|ad| serde_json::to_value(ad).unwrap_or(Value::Null))
        .collect();
    json!({
        "schemaVersion": 1,
        "revision": 0,
        "enabled": true,
        "isDefault": true,
        "serverTime": server_time,
        "expiresInSeconds": expires_in_seconds,
        "items": items
    })
}
