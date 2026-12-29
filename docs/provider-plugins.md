# 提供商插件开发指南（WASM）

> 返回 [插件开发总览](./plugin-development.md)

Agent2API 的 **提供商插件（Provider Plugin）** 用于将新的 AI 服务、Agent 账号体系或网页 AI 客户端接入网关的统一接口（OpenAI Chat / Responses / Images 与 Anthropic Messages）。

所有提供商插件均采用 **独立 WebAssembly 沙箱包**（目标三元组固定为 `wasm32-unknown-unknown`）：一份包跨 Windows / macOS / Linux / Docker 通用，不依赖 WASI，不允许携带可执行网页，只能通过受控宿主接口发起白名单内的网络请求与操作自身账号数据。

---

## 一、环境准备与推荐目录结构

- **Rust 1.88+** 并安装 WASM 编译目标：
  ```bash
  rustup target add wasm32-unknown-unknown
  ```
- **Node.js 20+**（用于执行打包脚本，可选，也可使用任意标准 ZIP 工具）。

如果是独立开源的第三方插件仓库（推荐直接兼容 `#agent2api-plugin` 自动收录），仓库根目录建议按如下结构组织：

```text
my-provider-plugin/
├── Cargo.toml            # crate-type = ["cdylib"]，依赖 agent2api-wasm-sdk
├── pack.json             # 包清单（包 ID、版本、单提供商声明、WASM 入口、图标目录）
├── wasm.json             # 沙箱权限与联网域名白名单声明
├── assets/
│   └── logo.png          # 图标（支持 png / webp / jpg / svg，单图 ≤ 2 MiB）
└── src/
    └── lib.rs            # 通过 sdk::export_provider! 导出入口
```

---

## 二、两个必需清单文件

### 2.1 `pack.json`（包清单）

每个 WASM 包必须只声明 **一个提供商** 与 **一个 `wasm32-unknown-unknown` 入口**，且不得包含 `ui` 字段或 `ui/` 目录：

```json
{
  "id": "my-demo-provider",
  "name": "My Demo AI",
  "description": "接入 My Demo AI 对话与模型目录，支持 API Key 登录与余额查询。",
  "version": "0.1.0",
  "protocol": 1,
  "provider_category": "agent",
  "providers": [
    {
      "id": "my-demo",
      "label": "My Demo AI",
      "order": 1,
      "default_enabled": true
    }
  ],
  "entry": {
    "wasm32-unknown-unknown": "my_demo_provider.wasm"
  },
  "icons": "assets",
  "homepage": "https://github.com/owner/my-demo-provider",
  "min_app_version": "3.7.6"
}
```

字段约束：
- `min_app_version`（可选，兼容 `minAppVersion`）：声明安装与运行此插件所需的最低主程序语义化版本；旧主程序会忽略该字段，新版主程序在版本过低时会明确引导升级主程序。**严禁在 `wasm.json` 中添加未支持的顶层字段**（`wasm.json` 保持严格 `deny_unknown_fields`）。
- `id`：包唯一标识，仅允许小写字母、数字和连字符（`a-z`、`0-9`、`-`，≤ 64 字符），**不可与官方插件重名**。
- `version`：合法的语义化版本（如 `0.1.0`、`0.1.0-beta.1`），须与 `Cargo.toml` 一致。
- `protocol`：当前固定为 `1`。
- `provider_category`：`"agent"`（默认，Agent / 客户端类）或 `"web"`（网页端登录类）。
- `providers`：必须是单元素数组；不同地区或独立额度池应拆分为独立插件包与不同提供商 ID。
- `entry`：仅包含 `"wasm32-unknown-unknown"` 一项，指向包内相对路径的 `.wasm` 文件。
- `icons`：相对目录名，网关会按 `logo.*` → `icon.*` → 目录下首张图片的顺序读取封面图。

### 2.2 `wasm.json`（沙箱权限与联网白名单）

```json
{
  "abi": 1,
  "verified": false,
  "requires": [
    "http.v1",
    "http.timeout.v1",
    "resources.v1",
    "accounts.cas.v1",
    "accounts.identity.v1",
    "catalog.v1",
    "chat.stream.v1",
    "login.forms.v1",
    "settings.v1",
    "clock.v1",
    "locks.v1",
    "errors.v1"
  ],
  "origins": [
    "https://api.example.com"
  ],
  "memory_mib": 128,
  "concurrency": 8
}
```

关键约束：
- `abi`：当前固定为 `1`。
- `origins`：支持**精确的 `https://` 源地址**（如 `https://api.example.com`）以及**受控单级子域通配来源**（如 `https://*.example.com`，仅限默认 443 端口、仅匹配单级子域如 `api1.example.com`，不匹配裸域或多级子域；严禁保留/内网后缀、公共二级后缀及公共多租户托管/云服务共享域），均禁止包含路径、账号密码、查询参数或 `#` 片段。普通 HTTP 请求发生重定向时不允许跳出白名单；纯直连命中通配子域时额外拦截本机/私网/保留 IP。
- `memory_mib`：合法范围 `8`–`256`，推荐统一填写 `128`。主程序运行期会兜底抬高（普通调用保底 `128` MiB、对话调用保底 `256` MiB），并按入站消息体积放大（每 1 MiB 消息按 8 MiB 计，封顶 1 GiB）；上限只是封顶，实例仍按实际需要增长，包自身声明得更高时以声明为准。
- **单条消息上限**：主程序与插件之间一次调用的单条消息（入站请求、插件输出、插件发起的宿主调用、宿主回应）最大 **128 MiB**。SDK 通过 `a2a_message_limit` 导出向主程序上报该上限（由 `sdk::export_provider!` 自动生成）；用旧版 SDK 构建、没有这个导出的插件仍按 **16 MiB** 运行。详见[第六节](#六协议变更记录)。
- **单次调用资源池**：经 `resources.v1` 分片写入、由主程序持有原字节的大正文，每次调用合计最大 **128 MiB**；SDK 在正文超过 1 MiB 时自动切换到该通道。
- `sanitize_rules`（可选，3.6.11 之后支持）：静态声明该提供商专属的出站关键词替换规则（无需额外声明 `requires` 能力）。规则**仅对该插件自身生效**，不影响全局词表或其他提供商；单插件最多 **32 条**，每条 `id` 为 1–64 位字母/数字/`-`/`_` 且插件内唯一，`name` 最多 128 字符，`pattern` 非空且最多 1024 字符，`replacement` 最多 1024 字符（留空表示删除），`matchType` 支持 `"literal"`（默认）或 `"regex"`，`repeat` 仅正则删除可设为 `true`，`roles` 可选限定消息角色（`system` / `developer` / `user` / `assistant` / `tool` / `function`）。用户可在「设置 → 安全 → 关键词替换」查看、启停、编辑、删除或一键恢复插件默认规则，且用户删改不会被插件升级或重启覆盖。
- `verified`：包级验收标记；未通过真实账号全链路验证前应设为 `false`。
- `requires`：按需声明宿主能力，常用通用能力如下（有前置依赖的能力须一并声明）：

| 能力名 | 用途 | 常见前置依赖 |
| --- | --- | --- |
| `http.v1` / `http.timeout.v1` / `http.account-origin.v1` | 经宿主向 `origins` 白名单（或按账号动态声明的 `account_origin`）发起 HTTP 请求与超时控制 | `http.timeout.v1`、`http.account-origin.v1` 依赖 `http.v1` |
| `websocket.v1` | 建立白名单内的 WebSocket 长连接 | — |
| `chat.stream.v1` | 向网关回传 SSE 流式响应头与内容块 | — |
| `resources.v1` / `resources.inbound-images.v1` / `resources.fetch-public.v1` | 大正文分片资源通道、入站对话图片资源化读取（全提供商开放）及安全拉取公网图片（不带账号 Cookie、拦截内网 IP） | 后两项依赖 `resources.v1` |
| `accounts.cas.v1` / `accounts.identity.v1` | 安全读写本插件账号凭据（带原值比较写回）与账号身份 | `accounts.identity.v1` 依赖 `accounts.cas.v1` |
| `catalog.v1` / `catalog.accounts.v1` | 写入全局或按账号隔离的模型目录 | `catalog.accounts.v1` 依赖 `catalog.v1`、`accounts.cas.v1` |
| `login.forms.v1` / `login.interaction.v1` / `login.callback.v1` / `login.device.v1` / `login.sms.v1` | 声明式登录表单、交互式登录（支持离线文本 / 内联图片 / 白名单 URL 通用二维码）、网关回调（含 `callback_url`、`callback_origin` 与 3.6.8 之后新增的路径绑定 `callback_url_with_flow` → `/api/session/login/wasm-callback/{flow}`）、设备码与短信登录 | `login.interaction.v1`、`login.sms.v1` 依赖 `login.forms.v1`、`state.v1` |
| `login.captcha.{aliyun,geetest,alicom4,tcaptcha,geetest4,yidun,dingxiang,turnstile,recaptcha,hcaptcha}.v1` / `login.sms.alicom4.v1` | 登录与短信流程中的跨端人机验证（10 款引擎：阿里云 V2/V3、极验三代/四代、阿里号码认证、腾讯验证码国内/国际版、网易易盾、顶象、Cloudflare Turnstile、Google reCAPTCHA v2、hCaptcha；除极验三代外均支持作为短信初始验证） | `login.captcha.aliyun.v1` 依赖 `login.managed.v1` / `login.interaction.v1` / `login.sms.v1` 任一；其余 `login.captcha.*.v1` 依赖 `login.interaction.v1` / `login.sms.v1` 任一；`login.sms.alicom4.v1` 依赖 `login.sms.v1` |
| `login.managed.v1` / `login.loopback.v1` | 受控自定义本机 OAuth 回调端口（`wasm.json` `managed_login.custom_loopback_profiles`，最多 8 组，仅 `127.0.0.1`/`localhost`、端口 `0` 或 `1024–65535`、公网 HTTPS 授权源；3.6.8 之后支持 `callback_method: "get" \| "post_form"`、无 `state` 模式 `require_state: false`〔限 `ports: [0]`〕、自定义参数名 `state_param`/`code_param`/`redirect_param`/`redirect_in_query`、多阶段链式回调与双通道 `allow_poll_completion: true`；3.7.5 之后放宽至 16 个端口 / 48 个授权源，并改为仅精确拦截 6 个内置旧 ID 冲突） | `login.managed.v1` 依赖 `login.forms.v1`、`state.v1` |
| `crypto.pow.v1` | 通用受控 PoW 计算服务（`crypto.pow.solve`，3.7.5 之后新增）：支持 `cap_sha256`、`sha256_prefix`、`keccak256_match`/`deepseek_hash_v1`（最大并发 4、60 秒、8,000,000 次哈希、难度上限 2,000,000） | — |
| `login.webview-capture.v1` | 声明式桌面端内置浏览器抓登录（`wasm.json` `webview_capture`，3.7.5 之后新增）：禁止自定义脚本，仅声明 `target_origins`（须属 `origins`）、PSL 同站 `cookie_domains`、Cookie/localStorage 白名单与必填完成条件、`stable_ms`（≤ 10 秒） | `login.forms.v1` |
| `desktop.credentials.declarative.v1` | 声明式本机客户端只读凭据源（`wasm.json` `desktop_credentials`，3.7.5 之后新增）：支持 `json_file`（可选前后缀筛选与点路径投影）、只读 `sqlite` 与 `keyring`，强制拦截敏感目录/符号链接，支持 `remote_snapshot: true` | `accounts.cas.v1`、`login.forms.v1` |
| `verification.claim.v1` / `verification.account.v1` | 签到/领取流程交互式人机验证（3.7.8 之后已扩展至全部 10 款内置引擎：阿里云 V2/V3、腾讯验证码、极验三/四代、Alicom4、易盾、顶象、Turnstile、reCAPTCHA v2、hCaptcha，复用 `/api/plugin-captcha/frame/{engine}`）；账号/模型请求人机验证令牌池（自动接入三端插件设置与账号设置） | `verification.account.v1` 建议配合 `accounts.cas.v1` |
| `tasks.v1` / `desktop.launch.v1` | 注册插件私有周期后台任务；本地桌面/CLI 客户端凭据切换与启动（`desktop_launch`） | `desktop.launch.v1` 依赖 `accounts.cas.v1` |
| `settings.v1` / `settings.schema.v1` | 插件设置读写与可视化设置表单 | `settings.schema.v1` 依赖 `settings.v1` |
| `clock.v1` / `random.v1` / `locks.v1` / `state.v1` / `sessions.v1` | 时钟、安全随机数、互斥锁、插件持久化状态与短期会话 | — |
| `runtime.platform.v1` / `runtime.install_root.v1` / `runtime.version.v1` / `request.context.v1` / `client_headers.v1` | 获取宿主运行平台/版本、单次请求上下文与受控客户端请求头信息 | — |
| `images.v1` / `videos.v1` / `errors.v1` / `protocol.convert.v1` | 图片生成/编辑、标准异步视频生成/查询（`/v1/videos`，`3.7.8` 之后）、结构化错误分类与协议转换辅助 | — |

> **安全红线（仅官方保留）**：涉及读取本机既有凭据或 Cookie 文件（`desktop.credentials.v1`、`resources.cookie-file.v1`）、受控官方 CLI 桥接（`antigravity.acp.v1`）、特定厂商私有协议及硬件设备指纹的专属能力仍受宿主白名单保护，仅对对应官方提供商开放，第三方插件声明会被拒绝。

---

## 三、编写核心代码（Rust + `agent2api-wasm-sdk`）

### 3.1 `Cargo.toml`

```toml
[package]
name = "my-demo-provider"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
agent2api-wasm-sdk = { git = "https://github.com/ProvidersPlugin/Agent2Providers", branch = "beta" }
serde = { version = "1", features = ["derive"] }
serde_json = "1"

[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

### 3.2 最小可运行入口骨架（`src/lib.rs`）

通过 `sdk::export_provider!(handle)` 自动导出宿主所需的 4 个底层符号（`memory`、`a2a_abi_version`、`a2a_alloc`、`a2a_call`），并按方法名分派：

```rust
use agent2api_wasm_sdk::{self as sdk, json, Error, Result, Value};

sdk::export_provider!(handle);

fn metadata() -> Value {
    json!({
        "id": "my-demo",
        "label": "My Demo AI",
        "order": 1,
        "capabilities": {
            "chat": true,
            "stateful": false,
            "refresh": false,
            "model_refresh": true,
            "usage": false,
            "checkin": false,
            "claims": false,
            "web_login": false
        },
        "login_methods": [
            {
                "kind": "token",
                "label": "API Key",
                "placeholder": "粘贴你的 API Key",
                "extra_fields": []
            }
        ],
        "account_features": { "identifier": ["id"], "long_lived": true },
        "default_models": [
            { "id": "demo-chat", "name": "Demo Chat", "context_length": 128000 }
        ]
    })
}

fn handle(method: &str, mut params: Value) -> Result<Value> {
    match method {
        "init" => Ok(json!([metadata()])),
        "ping" => Ok(json!(true)),
        "provider.info" => Ok(metadata()),
        "account.normalize" => {
            let token = params["secret"]["token"].as_str().unwrap_or("").trim();
            if token.is_empty() {
                return Err(Error::new("缺少 API Key"));
            }
            Ok(json!({
                "public": { "name": "Demo 账号", "enabled": true },
                "secret": { "token": token }
            }))
        }
        "account.view" => Ok(json!({ "hasToken": params["secret"]["token"].is_string() })),
        "account.identity" => Ok(json!({ "id": "demo-user" })),
        "token.ensure" | "token.refresh" => Ok(json!(sdk::account()?["secret"])),
        "token.expiring" => Ok(json!(false)),
        "models.list" => Ok(metadata()["default_models"].clone()),
        "models.refresh" => Ok(metadata()["default_models"].clone()),
        "conversation" => {
            let _body = sdk::take_body(&mut params);
            // 通过 sdk::http 向上游发起请求，并用 sdk::stream_head / sdk::stream_event 写出 SSE
            sdk::stream_head(200)?;
            sdk::stream_event(&json!({
                "id": "chatcmpl-demo",
                "object": "chat.completion.chunk",
                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Hello from WASM!" }, "finish_reason": "stop" }]
            }))?;
            sdk::stream_bytes(b"data: [DONE]\n\n")?;
            Ok(Value::Null)
        }
        "classify" => Ok(json!({ "kind": "upstream", "retryable": false })),
        "is_error_response" => Ok(json!(params["status"].as_u64().unwrap_or(502) >= 400)),
        "error.policy" => Ok(json!({ "stop": false })),
        "retry.decision" => Ok(json!({ "action": "default" })),
        "retry_advice" => Ok(Value::Null),
        "cooldown_models" => Ok(json!({ "models": [] })),
        "images.capabilities" => Ok(json!({ "generation": false, "editing": false })),
        "videos.capabilities" => Ok(json!({ "generation": false, "image_to_video": false })),
        _ => Err(Error::unsupported()),
    }
}
```

### 3.3 常用业务操作一览

| 能力 | 需实现的入口方法 | 说明 |
| --- | --- | --- |
| 基础握手与信息 | `init`、`ping`、`provider.info` | `init` 返回单元素提供商数组，ID 必须与 `pack.json` 一致 |
| 账号管理 | `account.normalize`、`account.view`、`account.identity` | 敏感令牌与 Cookie 必须存入 `secret`，不得放入公开配置 |
| 对话转发 | `conversation` | 配合 `sdk::take_body` 与 `resources.v1` 处理大正文，输出 OpenAI 兼容 SSE |
| 凭证续期 | `token.ensure`、`token.refresh`、`token.expiring` | 仅当上游确有续期接口时将 `capabilities.refresh` 设为 `true` |
| 模型目录 | `models.list`、`models.refresh` | 可同时保留静态兜底与在线拉取 |
| 余额 / 额度 | `usage.query` | 如实区分货币余额、积分与百分比用量 |
| 签到与领取 | `checkin.claim`、`claim.status`、`claim` | 查询状态严禁附带偷偷领取副作用 |
| 动态登录 | `admin.action`（`auth.methods`）及对应登录交互方法 | 桌面端、网页端、手机端按声明自动渲染界面 |
| 账号搜索与网页抓取 | `admin.action`（`web-search.capabilities`、`web-search.search`、`web-fetch.fetch`） | 可选能力，无需新增 `requires`；`3.7.5` 之后支持单独或同时声明网页搜索与批量网页抓取（`fetch: true` + `max_fetch_urls`） |
| 视频生成与查询 | `videos.capabilities`、`videos.generate`、`videos.retrieve` | 需在 `wasm.json` 声明 `videos.v1`；`3.7.8` 之后主程序经 `/v1/videos`、`/v1/videos/{id}` 路由到插件并登记本地任务表，插件返回任务状态、视频地址与可选 `usage` |

> 更多完整实战示例（含流式 SSE 解析、大正文资源通道、错误规则、网页工具模拟等）可直接参考 [Agent2Providers/wasm](https://github.com/ProvidersPlugin/Agent2Providers/tree/beta/wasm) 与 [Agent2WebProviders/wasm](https://github.com/ProvidersPlugin/Agent2WebProviders/tree/beta/wasm)。

---

## 四、编译、打包与本地验证

### 4.1 编译 WASM

```bash
cargo build --target wasm32-unknown-unknown --release
```

产物位于 `target/wasm32-unknown-unknown/release/<crate_name>.wasm`。

### 4.2 打成标准 `.zip` 插件包

将下列文件放入 ZIP 根目录（总包体积上限 **24 MiB**，单个 `.wasm` 模块上限 **16 MiB**）：

```text
my-demo-provider-0.1.0-wasm32-unknown-unknown.zip
├── pack.json
├── wasm.json
├── my_demo_provider.wasm    # 与 pack.json 中 entry.wasm32-unknown-unknown 完全一致
├── assets/
│   └── logo.png             # 与 pack.json 中 icons 目录对应
└── licenses/                # 可选：第三方开源许可文本
```

命名规范必须严格为：`{pack.id}-{pack.version}-wasm32-unknown-unknown.zip`。

### 4.3 本地导入验证

1. 打开 Agent2API → 侧边栏 **「插件」** → 右上角 **「更多操作 → 从文件安装…」**。
2. 拖入刚打好的 `.zip` 包，网关会先在临时区校验协议、ABI、入口、权限清单与沙箱规则并展示预览。
3. 确认安装后，前往 **「添加账号」** 和 **「模型测试」** 验证登录、模型目录与真实对话转发；若启动失败，可在卡片底部点击 **「加载诊断」** 查看具体报错。

---

## 五、发布给其他用户（社区自动收录 / 自定义源）

1. **推荐：参与「Agent2API 社区」自动收录**
   - 将仓库公开托管在 GitHub，并确保发布的 Git Tag 根目录存在有效的 `pack.json` 与 `wasm.json`；
   - 创建正式 Release 并上传 `{id}-{version}-wasm32-unknown-unknown.zip`（建议同步上传 `.sha256` 文件）；
   - 在 GitHub 仓库 Topics 添加 **`agent2api-plugin`**，官网后台定时扫描通过校验后即自动上架。
2. **自定义插件源或仓库直装**
   - 用户也可直接在客户端 **「插件 → 更多操作 → 从 GitHub 仓库安装沙箱插件…」** 输入 `owner/repo` 直装；
   - 或按 [插件开发总览](./plugin-development.md) 中的 `schemaVersion: 2`（向下兼容 `schemaVersion: 1`）格式托管 JSON 目录供团队订阅。

---

## 六、协议变更记录

### 2026-12（3.7.8 之后）：新增 `videos.v1` 标准异步视频生成与查询宿主能力

- **变更内容**：
  - `wasm.json` 的 `requires` 新增通用能力 `videos.v1`；声明该能力并实现 `videos.capabilities`（至少返回 `{ "generation": true }`）、`videos.generate` 与 `videos.retrieve` 的提供商插件可承接标准视频任务。
  - 主程序新增 OpenAI 兼容路由 `POST /v1/videos`、`GET /v1/videos/{id}`、`GET /v1/videos/{id}/content` 与 `POST /v1/videos/{id}/cancel`（未声明取消能力时返回 501），并在本地 SQLite `video_tasks` 表登记公开任务 id → 提供商 / 账号 / 上游 task_id 映射。
  - 模型目录以 `kind: "video"`、`output_modalities: ["video"]`、`supports_video_generation` 或 `supports_image_to_video` 标记视频模型；`POST /v1/videos` 接收 `model`、`prompt` 及提供商自定义参数，`videos.generate` 返回 `{ id, object: "video", status, ... }`，`videos.retrieve` 以 `{ video_id }` 查询并返回 `{ status, url?, videos?, credit?, error? }`；主程序合并任务行字段、按任务所属 API Key 与模型权限校验，并可经 `/content` 下载公网 HTTPS 视频。
  - `videos.generate` 上游结果不确定时返回 `video_output_uncertain`，查询失败返回 `video_retrieve_failed`；主程序不自动重发提交，避免重复扣费。
- **生效版本**：主程序 `3.7.8` 之后的发布版本与内置「Agent2API 插件制作」Skill（`1.0.18`）。
- **兼容性与迁移**：未声明 `videos.v1` 的既有插件 **100% 向后兼容**，不需要修改；声明 `videos.v1` 的新版插件在 `<= 3.7.8` 的旧主程序上会被清单校验拒绝，安装前需先升级主程序。非视频模型仍走原有对话 / 图片链路，互不影响。

### 2026-12（3.7.8 之后）：`verification.claim.v1` 签到/领取人机验证扩展至全部 10 款跨端内置引擎

- **变更内容**：
  - 宿主租约事务校验与桌面端、网页端、移动端签到验证界面由原先仅支持 `aliyun`（V2/V3），扩展至全部 **10 款跨端内置人机验证引擎**：`aliyun`、`tcaptcha`、`geetest4`、`alicom4`、`geetest`、`yidun`、`dingxiang`、`turnstile`、`recaptcha`、`hcaptcha`（无需新增 `requires`）。
  - `request.config` 公共绑定字段为 `enabled: true`、`engine`、`provider`、`accountId`、`configId`，`skipModelRequest` 放宽为可选布尔值（兼容既有 `zcode`/`raccoon` 插件）；各引擎专属字段严格对齐 `login.captcha.*.v1` / `sms::Challenge` 并拒绝未知字段。
  - `claim.verification.complete` 的 `param` 回传格式：`aliyun` 保持不透明票据字符串；其余 9 款引擎为紧凑 JSON 字符串：
    - `tcaptcha`：`{"ticket":"...","randstr":"..."}`
    - `geetest4` / `alicom4`：`{"lot_number":"...","captcha_output":"...","pass_token":"...","gen_time":"..."}`
    - `yidun`：`{"validate":"...","token"?: "..."}`
    - `dingxiang` / `turnstile` / `recaptcha` / `hcaptcha`：`{"token":"..."}`
    - `geetest`：`{"geetest_challenge":"...","geetest_validate":"...","geetest_seccode":"..."}`（其中 `geetest_challenge` 须以 `config.challenge` 开头）
  - 三端弹窗复用既有 `/api/plugin-captcha/frame/{engine}` 独立承载页与沙箱 `srcDoc` 会话（屏蔽 `focus-out` 误关窗，并与定时任务验证码共享互斥锁）；非阿里云引擎在回执被接收后自动延展短唤醒窗口，支持签到上游动态触发验证码或验证失败后换发新租约重发挑战。
- **生效版本**：主程序 `3.7.8` 之后的发布版本及内置「Agent2API 插件制作」Skill（`1.0.17`）。
- **兼容性与迁移**：既有官方与第三方插件 **100% 向后兼容**（`protocol: 1`、`abi: 1` 与阿里云 V2/V3 流程不变）；在 `verification.claim.v1` 中使用非阿里云引擎的新插件在 `<= 3.7.8` 旧主程序上会被拒收，请在 `pack.json` 标注 `min_app_version` 并先升级主程序。

### 2026-12（3.7.7 之后）：新增 7 款高频跨端人机验证引擎与受控宿主承载页

- **变更内容**
  - **新增 7 项通用登录/短信人机验证能力**：
    - `login.captcha.tcaptcha.v1`（腾讯验证码 2.0：`appId`、可选 `aidEncrypted` 与 `region: "cn" | "global"` → 回传 `{ ticket, randstr }`）
    - `login.captcha.geetest4.v1`（极验行为验证四代 `gt4.js`：`captchaId`、可选 `riskType` → 回传 `{ lot_number, captcha_output, pass_token, gen_time }`）
    - `login.captcha.yidun.v1`（网易易盾 NECaptcha：`captchaId`、可选 `mode: "popup" | "embed" | "float" | "bind"` → 回传 `{ validate, token? }`）
    - `login.captcha.dingxiang.v1`（顶象：`appId`、可选 `style: "popup" | "embed" | "inline" | "oneclick"` → 回传 `{ token }`）
    - `login.captcha.turnstile.v1`（Cloudflare Turnstile：`siteKey`、可选 `action` / `cData` → 回传 `{ token }`）
    - `login.captcha.recaptcha.v1`（Google reCAPTCHA v2：`siteKey`、可选 `mirror: "recaptcha.net" | "google"` 与 `size: "normal" | "compact"` → 回传 `{ token }`）
    - `login.captcha.hcaptcha.v1`（hCaptcha：`siteKey`、可选 `size: "normal" | "compact"` → 回传 `{ token }`）
  - **统一放宽前置依赖与短信初始验证**：全部非阿里云 `login.captcha.*.v1`（含原有 `geetest`、`alicom4` 与新增 7 款）均放宽为搭配 `login.interaction.v1` 或 `login.sms.v1` 任一即可，且除极验三代外均支持在 `sms.challenge` 中声明为短信初始人机验证，同时全面支持交互式登录步骤与短信动态挑战。
  - **受控承载页隔离架构**：`tcaptcha`、`yidun`、`dingxiang`、`turnstile`、`recaptcha`、`hcaptcha` 经由主程序专用静态端点 `/api/plugin-captcha/frame/{engine}` 承载（按引擎严格 CSP、禁用 `connect-src 'self'`、`MessageChannel` 独占握手），避免空来源 `srcdoc` 触发风控或域名拒绝；对强绑官网域名的站点（如 Turnstile `110200`），可搭配桌面端 `login.webview-capture.v1` 兜底。
  - **`agent2api-wasm-sdk` 同步更新**：补齐 `login::{Tcaptcha, Geetest4, Yidun, Dingxiang, Turnstile, Recaptcha, Hcaptcha}`、`Captcha::*` 构造器与 `login::sms::Challenge::*` 变体。
- **生效版本**：主程序 `3.7.7` 之后的发布版本、更新后的 `agent2api-wasm-sdk` 及内置「Agent2API 插件制作」Skill（`1.0.16`）。
- **兼容性与迁移**
  - **既有官方与第三方插件 100% 向后兼容**：`protocol: 1`、`abi: 1` 及原有 `aliyun` / `geetest`（含无 `engine` 旧形态）/ `alicom4` / `login.sms.alicom4.v1` 保持不变，无需重编或修改。
  - **使用新验证能力的插件 + 旧版主程序（`<= 3.7.7`）**：旧版主程序在能力预检阶段会拒绝未识别的 `login.captcha.*.v1` 并提示升级主程序，请在 `pack.json` 标注相应 `min_app_version` 并先升级主程序。

### 2026-12（3.7.6 之后）：`pack.json` 支持 `min_app_version`、两阶段 `wasm.json` 校验与目录版本级兼容预检

- **变更内容**
  - `pack.json` 新增可选 `"min_app_version"`（兼容别名 `"minAppVersion"`）；`wasm.json` 保持 `deny_unknown_fields`、32 KiB、UTF-8、嵌套深度与全层级禁重复键等全部安全边界，**严禁在 `wasm.json` 添加未支持顶层字段**。
  - `wasm.json` 校验重排为两阶段：先核对 `pack.json` 的 `min_app_version`、顶层 `abi`（高版本提示升级主程序、低版本提示更新插件）与 `requires`（防 DoS 上限 256；已下线能力提示更新插件，未知能力汇总并提示升级主程序），再执行严格反序列化；若反序列化失败，精准区分未知顶层字段或子声明未知字段/变体并提示升级主程序，仅语法/类型/缺字段/重复键报「Wasm 权限清单格式无效」。
  - 官方与第三方目录读取每个 `releases[]` 版本可选 `abi`、`requires`、`minAppVersion`（缺省回退顶层），补齐提供商插件 `requires` 校验；在当前更新通道内优先选中最高兼容版（记录 `latestIncompatibleVersion`），全部不兼容时仅写入独立兼容字段（`hostCompatible: false`、`upgradeAppRequired: true`、`missingCapabilities`、`compatibilityReason`），绝不置 `error: true`；快照读取实时重算、下载前拦截、后台自动更新跳过并记为 `skipped`（`"需升级主程序"`）。
- **生效版本**：主程序 `3.7.6` 之后的发布版本及内置「Agent2API 插件制作」Skill（`1.0.15`）。
- **兼容性与迁移**：**100% 向后兼容旧插件**，`protocol: 1` 与 `abi: 1` 不变，无需强制修改或重编。

### 2026-12（3.7.5 之后）：提供商插件支持可选账号型批量网页抓取（`web-search.capabilities` / `web-fetch.fetch`）

- **变更内容**
  - **能力声明解耦扩展（`admin.action`: `web-search.capabilities`）**：在既有 `{ "version": 1, "search": true, "max_query_chars": ... }` 协议上新增可选布尔字段 `"fetch": true` 与可选上限 `"max_fetch_urls"`（范围 `1..=10`，省略时默认为 `10`）。搜索与抓取完全解耦：插件可只声明 `"search": true`（仅搜索）、只声明 `"fetch": true`（仅抓取，无需提供 `max_query_chars`），或同时声明两者；无需新增任何 `wasm.json` `requires` 能力或升级基础握手版本。
  - **账号型抓取动作（`admin.action`: `web-fetch.fetch`）**：入参为 `{ "urls": string[], "timeout_seconds": number }`；返回 `{ "pages": [{ "requestedUrl" | "requested_url"?, "url", "title"?, "content" | "markdown" | "text", "publishedDate" | "published_date"? }], "errors"?: [{ "url", "code"?, "message"? }] }`。宿主按 `max_fetch_urls` 对同一绑定账号自动分批串行调用、保持输入 URL 顺序、统一裁剪正文长度并将缺失条目补为 `no_results`，同时在 Skill / REST（`/api/web-search/fetch`）/ MCP 三通道统一校验网关 Key 的 `KeyScope` 提供商白名单，并支持「测试抓取」（`operation: "fetch"`）。
- **生效版本**：主程序 `3.7.5` 之后的发布版本及内置「Agent2API 插件制作」Skill（`1.0.14`）。
- **兼容性与迁移**
  - **既有官方与第三方插件 100% 向后兼容**：`pack.json`（`protocol: 1`）、`wasm.json`（`abi: 1`）与 `requires` 均无变化；仅返回 `"search": true` 的既有搜索插件自动按 `fetch: false` 兼容，未实现该动作的插件行为不变。
  - **声明 `"fetch": true` 的新版插件 + 旧版主程序（`<= 3.7.5`）**：旧版主程序会忽略 `fetch` 字段（且要求 `search: true` 与 `max_query_chars` 才识别为搜索来源），无法在网页抓取中选择该插件；使用前请先升级主程序。

### 2026-12（3.7.5 之后）：新增四项通用去耦合宿主能力（`crypto.pow.v1`、`login.webview-capture.v1`、`desktop.credentials.declarative.v1` 及放宽 `custom_loopback_profiles`）

- **变更内容**
  - **通用受控 PoW 计算服务（`crypto.pow.v1` / `crypto.pow.solve`）**：新增不绑定特定提供商的受控求解服务，支持 `cap_sha256`、`sha256_prefix` 与 `keccak256_match`（别名 `deepseek_hash_v1`），统一限制并发 ≤ 4、时长 ≤ 60 秒、总哈希 ≤ 8,000,000、难度 ≤ 2,000,000。原有 `crypto.deepseek-pow.v1` 与 `crypto.monkeycode-cap.v1` 完整保留并底层复用该通用求解器。
  - **放宽 `managed_login.custom_loopback_profiles`**：移除按提供商前缀硬编码禁止迁移的旧限制，改为仅精确拦截 6 个内置旧版 profile ID 冲突；单配置 `ports` 上限由原有值放宽至 `16`、`authorization_origins` 上限放宽至 `48`，并取消仅限 `kiro` 的特例上限。
  - **声明式桌面端内置浏览器抓登录（`login.webview-capture.v1`）**：`wasm.json` 新增 `webview_capture`（依赖 `login.forms.v1`），网关在 `login.start` 中校验起始地址并注入 `webviewCapture`；桌面端仅按声明做只读读取，强制校验精确公网 HTTPS `target_origins`（须属于 `origins`）、基于公共后缀库的同站 `cookie_domains`（严禁跨站读取第三方 SSO Cookie）、所有声明的 `required_cookies` 与 `required_storage_keys` 均出现且非空、`stable_ms`（≤ 10 秒）防抖，以及可选 `include_user_agent` / `allow_https_popups`，严禁插件下发自定义脚本。
  - **声明式本机客户端只读凭据源（`desktop.credentials.declarative.v1`）**：`wasm.json` 新增 `desktop_credentials`（依赖 `accounts.cas.v1`、`login.forms.v1`），通过 `desktop.credentials.read`（接受 `{}` 或 `{ "sourceId": "..." }`）读取受限系统根目录下的 `json_file`（支持可选前后缀筛选与点路径字段投影）、只读 `sqlite`（安全标识符与精确键白名单）或 `keyring`，强制拦截敏感目录/凭据前缀、路径穿越与符号链接，沿用既有导入/已保存本机账号归属与前后快照一致性校验，并支持 `remote_snapshot: true` 供桌面端远端模式读取快照上传。
- **生效版本**：主程序 `3.7.5` 之后的发布版本及内置「Agent2API 插件制作」Skill（`1.0.13`）。
- **兼容性与迁移**
  - **既有官方与第三方插件 100% 向后兼容**：`pack.json`（`protocol: 1`）、`wasm.json`（`abi: 1`）以及全部旧能力（`crypto.deepseek-pow.v1`、`crypto.monkeycode-cap.v1`、`desktop.credentials.v1`、`managed_login.loopback_profiles` 等）与旧抓窗分支均保留不变，无需修改或重编。
  - **使用新能力或放宽后回环上限的插件 + 旧版主程序（`<= 3.7.5`）**：旧版主程序会拒绝未知能力/清单字段或拦截超出旧上限的配置，安装前请先升级主程序。

### 2026-12（3.7.5 之后）：统一账户错误语义声明（`error_semantics`）、动态登录窗口声明与运行时图标动态加载

- **变更内容**
  - **统一账户错误语义声明（`provider.info` `error_semantics`）**：主程序建立统一的账户/凭证/用量错误语义层，凭证维护、余额查询、账号预热与对话转发均按标准语义自动处置，不再依赖主程序硬编码各家私有错误码。插件可在 `provider.info` 中新增可选顶层数组 `error_semantics`（元素为 `{ "semantic": "<标准语义>", "codes": ["..."] }`，最多 32 组、每组最多 64 个码、单码不超过 128 字符），支持以下 7 个封闭标准语义：
    - `relogin_required`：登录态或刷新凭据失效，自动标记「需要重新登录」并停止无效刷新；
    - `refresh_unconfirmed`：一次性刷新凭据续期结果未确认，禁止重放并立即标记需重登、停止余额重试；
    - `verification_required`：账号待官方验证（HTTP 403 时保留登录态存活，停止余额重试并跳过预热）；
    - `service_restricted`：账号被官方限制服务（停止余额重试并跳过预热）；
    - `account_ineligible`：账号不符合官方使用资格（HTTP 403 时保留登录态存活、记入提示态、停止余额重试并跳过预热）；
    - `quota_exhausted`：账号或共享池额度耗尽；
    - `no_usage_retry`：余额查询失败无需重试。
    - `agent2api-wasm-sdk::error_rules` 同步新增 `SEMANTIC_*` 常量、`semantic(...)` 与 `attach_semantics(...)`；新版主程序亦支持运行期错误对象的可选 `account_semantic` 字段（单次覆盖）。
  - **动态登录回调与窗口策略声明（`login.start`）**：桌面端移除旧版 20+ 家提供商硬编码域名白名单，并在 `login.start` 响应中开放可选 `callbackUrls` / `callbacks`（最多 16 条合法回调 URL，拒绝 `file:`/`javascript:`/`data:`/`about:`/`blob:`，HTTP 仅限本机回环）以及 `login_ui`（或顶层）可选布尔项 `allowHttpsPopups`、`directLoopbackCallback`、`socialRestore`（专用 Cookie 捕获安全边界保持锁定）。
  - **运行时插件图标与名称动态加载**：`/plugins/runtime/providers/<id>.(png|svg|webp|jpg)` 改为优先从已安装插件包自带图标动态读取（自动适配官方与第三方插件），手机端与桌面端统一动态同步插件声明的提供商名称。
- **生效版本**：主程序 `3.7.5` 之后的发布版本及更新后的 `agent2api-wasm-sdk`。
- **兼容性与迁移**
  - **既有官方与第三方插件 100% 向后兼容**：`pack.json`（`protocol: 1`）、`wasm.json`（`abi: 1`）与 `requires` 均无破坏性变化；未声明新字段的老插件沿用既有行为，无需修改。
  - **跨版本兼容建议**：在 `provider.info` 中使用 `error_semantics` 在新旧主程序上均安全可用（`<= 3.7.5` 旧主程序会自动忽略未知顶层键）；`sdk::Error.account_semantic` 仅在主程序 `> 3.7.5` 上有效（旧主程序对运行期错误对象启用严格字段校验，未升级前勿在运行期错误 JSON 中序列化该字段）。

### 2026-12（3.7.4 之后）：`protocol.request` 协议转换上限对齐插件消息通道（128 MiB / 旧插件 16 MiB）并优化 413 与资源超限报错

- **变更内容**
  - **放宽请求协议转换上限**：`protocol.convert.v1` 中 `protocol.request` 的入参与转换结果 JSON 大小上限由原先硬编码的 **4 MiB** 调整为自动对齐当前插件调用的单条消息通道上限（新版 SDK 插件 **128 MiB**、未导出 `a2a_message_limit` 的旧版 SDK 插件 **16 MiB**，并预留 11 字节宿主回包信封）；`init` 握手契约新增 `limits.protocolRequestBytes`（128 MiB），原有 `limits.protocolOutputBytes`（4 MiB）继续保留用于流式响应分片输出（`protocol.push`）。
  - **超限返回 413 而非 503**：`protocol.request` 超过通道上限时改用 `plugin_request_too_large` 错误码，网关映射为 HTTP **413**（不可重试的 `BadRequest` 硬停止），并明确给出体积、上限与操作建议（对话场景提示新建会话或减少图片，旧插件同步提示更新插件），避免客户端将尺寸超限误当 503 临时故障反复重试。
  - **补齐资源超限诊断透传**：完善 `plugin_resource_limit` 的宿主内置错误文案白名单（覆盖流式协议转换、运行内存预算、资源池、图片入场、调用次数与临时状态等所有宿主限制），且未知兜底分支会在服务端日志与非严格提供商错误中保留清洗后的底层原因，不再默默吞掉真实报错。
- **生效版本**：主程序 `3.7.4` 之后的发布版本及内置「Agent2API 插件制作」Skill（`1.0.12`）。
- **兼容性与迁移**
  - **既有插件 100% 向后兼容，无需修改或重新打包**：`pack.json`（`protocol: 1`）、`wasm.json`（`abi: 1`）与 `requires` 能力清单均无变化；升级主程序后，基于新版 128 MiB SDK 构建的插件立即获得 128 MiB 请求协议转换空间，旧版 SDK 插件自动从 4 MiB 放宽至 16 MiB（若需 128 MiB，使用新版 `agent2api-wasm-sdk` 重新构建即可）。
  - **旧版主程序（`<= 3.7.4`）**：仍执行 4 MiB `protocol.request` 限制并折算为 503，升级主程序即可解决。

### 2026-12（3.6.11-beta.1 之后）：脚本插件提供商支持图片生成与图片编辑通道，模型能力覆盖开放生图/修图开关

**变更内容**

1. **脚本插件宿主新增图片通道**：
   - 脚本插件宿主现已实现 `images.capabilities`、`images.generate` 与 `images.edit` 操作；
   - 网关 `/v1/images/generations` 与 `/v1/images/edits` 会将请求路由到脚本插件宿主的 `(options.fetch || fetch)`，按标准 OpenAI 图片生成（JSON）与图片编辑（`multipart/form-data` 或 JSON 回退）发送至 `{baseURL}/images/generations` / `{baseURL}/images/edits`，支持插件在 `auth.loader` 的自定义 `fetch` 中拦截处理，并经分片流式回传响应（上限 96 MiB）；
   - 脚本模型目录缓存恢复时不再强制覆盖 `output_modalities` 为纯文本，完整保留模型的 `kind`、`input_modalities` 与 `output_modalities`。
2. **模型能力覆盖接口开放图片生成/编辑开关**：
   - `POST /api/models/capabilities` 新增支持 `supportsImageGeneration` 与 `supportsImageEditing`（同时兼容 `supports_image_generation`、`supports_image_editing` 别名），允许为任意非自定义提供商模型显式开启或关闭生图/修图能力。

**生效版本**：主程序 `3.6.11-beta.1` 之后的下一个发布版本。

**兼容性**

- 现有脚本插件无需修改协议或重新打包：只要模型在目录中声明了 `output_modalities: ["image"]` 或 `kind: "image"`（或用户在模型能力覆盖中显式开启 `supportsImageGeneration` / `supportsImageEditing`），即可直接通过 `/v1/images/generations` 与 `/v1/images/edits` 调用。
- 不涉及 WASM `pack.json` / `wasm.json` 格式变化，旧插件与旧配置完全兼容。

每次调整插件协议、宿主能力或体积 / 资源上限，都在这里记录「变了什么、从哪个版本起生效、旧插件怎么办」。

### 2026-12（3.7.3 之后）：`desktop.launch.v1` 新增 `presence_file` 标记文件存储与 `keyring` 清空支持

- **变更内容**
  - `wasm.json` 的 `desktop_launch.clients[].resources[].storage` 新增 `"kind": "presence_file"`（字段 `location: { root, path }`，遵循既有安全路径校验与 Linux `home`/`installation` 限制，文件上限 4 KiB）：`desktop.launch.read` 暴露布尔存在态；`desktop.launch.prepare` 仅接受布尔值（`true` 原子创建空文件，`false` 删除文件），并与 `json_file`/`sqlite`/`keyring` 一致纳入文件锁、CAS 冲突检测、加密备份和一键原样回滚。
  - `"kind": "keyring"` 在 `desktop.launch.prepare` 中新增接受 `null` 作为删除该 Windows 凭据库条目的指令（同时保留加密备份，支持「恢复原凭证」还原）。
  - 宿主切号契约 `storage` 列表更新为 `["json_file", "sqlite", "keyring", "presence_file"]`，官方 `agent2api-wasm-antigravity` 同步适配 Antigravity 2.41+ 统一登录双槽位切号。
- **生效版本**：主程序 `3.7.3` 之后的发布版本、更新后的 `agent2api-wasm-antigravity` 与内置「Agent2API 插件制作」Skill（`1.0.11`）。
- **兼容性与迁移**
  - **既有插件 100% 向后兼容**：`pack.json`（`protocol: 1`）与 `wasm.json`（`abi: 1`）无破坏性变更，未声明 `presence_file` 且仅向 `keyring` 传入对象的既有插件无需任何改动。
  - **使用 `presence_file` 或 `keyring: null` 的新版插件 + 旧版主程序（`<= 3.7.3`）**：旧版主程序加载时会因不识别 `presence_file` 而拦截清单，或写入阶段拒绝 `keyring` 的 `null` 值；请先升级主程序再升级插件。

### 2026-12（3.6.11 之后）：提供商插件 `wasm.json` 新增静态关键词替换声明（`sanitize_rules`）

- **变更内容**
  - `wasm.json` 新增可选字段 `sanitize_rules`（无需新增 `requires` 能力），允许提供商插件静态声明专属出站关键词替换规则（单插件最多 32 条，匹配与替换内容各最多 1024 字符，支持 `literal` / `regex`、正则删除重复清理与 `roles` 角色限定）。
  - 严格隔离生效范围：插件声明的规则**仅对该插件自身生效**，不受全局「应用提供商范围」限制、也不污染全局词表或其他提供商；若全局词表同时作用于该提供商，按「全局词表 → 插件规则」顺序执行；全局关键词替换总开关关闭时一并停用。
  - 透明可控与持久化：用户可在「设置 → 安全 → 关键词替换 → 插件自带规则」按来源查看、启停、编辑、删除或一键恢复插件默认规则；用户的修改与删除按规则 ID 持久化，插件升级或重启不会覆盖，卸载插件时自动清理。
- **生效版本**：主程序 `3.6.11` 之后的发布版本及内置「Agent2API 插件制作」Skill（`1.0.10`）。
- **兼容性与迁移**
  - **既有插件 100% 向后兼容**：`pack.json`（`protocol: 1`）与 `wasm.json`（`abi: 1`）无破坏性变更，未声明 `sanitize_rules` 的插件行为完全不变。
  - **声明 `sanitize_rules` 的插件 + 旧版主程序（`<= 3.6.11`）**：旧版主程序加载清单时会因严格字段校验拒绝未知字段 `sanitize_rules`，请先升级主程序再安装此类插件。

### 2026-12（3.6.8 之后）：放宽通用网页授权登录回调（多阶段回调、自定义参数/无 `state`、`POST` 表单回调、双通道轮询完成与路径绑定网关回调）

- **变更内容**
  - **扩展 `wasm.json` `managed_login.custom_loopback_profiles`**（最多 8 组；仅使用自定义配置时可省略顶层 `authorization_origins`）：
    - `callback_method`：支持 `"get"`（默认）与 `"post_form"`（仅接收来自已声明 `authorization_origins` 的 `POST application/x-www-form-urlencoded` 表单及受控 `OPTIONS` 预检，要求 `manualCallback: false`）；
    - `require_state`（默认 `true`；设为 `false` 时强制 `ports: [0]` 使用系统随机高位端口防 CSRF）与自定义参数名 `state_param`（默认 `"state"`）、`code_param`（默认 `"code"`）、`redirect_in_query`（默认 `true`）、`redirect_param`（默认 `"redirect_uri"`）；
    - `allow_poll_completion`（默认 `false`）：设为 `true` 时，发布浏览器步骤后允许 `login.poll` 原子完成登录并关闭未触发的本地监听（支持本地回调 + 上游轮询双通道）。
  - **多阶段链式浏览器/验证回调**：插件在 `login.callback` 通过 `login.input.take` 消费完当前步回调输入后，允许继续调用 `login.loopback.open` 并 `login.step.publish` 发布下一阶段浏览器或人机验证步骤（单次登录最多切换 6 步）；调用结束时未发布的残留监听租约自动回收。
  - **网关内置回调路径绑定（`login.callback.v1`）**：新增 `GET /api/session/login/wasm-callback/{flow}` 路由（与原 `?state={flow}` 共存），`login.start` 同步注入 `callback_url_with_flow` 与 `callback_origin`，满足上游不回传 `state` 或自带自有 `state` 时的复用需求。
  - **SDK 同步（`agent2api-wasm-sdk`）**：`login::managed` 新增 `publish_browser_with_options`、`CallbackInput` 与 `take_callback_input`。
- **生效版本**：主程序 `3.6.8` 之后的发布版本及同步更新后的 `agent2api-wasm-sdk`（内置 Skill `1.0.9`）。
- **兼容性与迁移**
  - **既有插件 100% 向后兼容**：`pack.json`（`protocol: 1`）与 `wasm.json`（`abi: 1`）无破坏性变更，新增配置项均带原有严格默认值，旧版 `/api/session/login/wasm-callback?state=<flow>` 保持不变。
  - **使用新配置项或路径绑定回调的插件 + 旧版主程序（`<= 3.6.8`）**：旧版主程序加载时会因不识别新增清单字段而拒绝或缺少 `/api/session/login/wasm-callback/{flow}` 路由，请先升级主程序再安装此类插件。

### 2026-12（3.6.6 之后）：向第三方插件全面开放多组宿主能力（人机验证、通用二维码、入站图片、验证令牌池与受控本机 OAuth 回调）

- **变更内容**
  - **入站对话图片资源通道（`resources.inbound-images.v1`）**：解除仅限 `deepseek-web` 的限制，所有声明 `resources.v1` + `resources.inbound-images.v1` 的 Agent 与网页提供商均可经宿主资源句柄接收客户端上传的图片（免进 WASM 线性内存）。
  - **通用二维码登录（`login.interaction.v1` `qr` 步骤）**：解除仅限 `codar` 与固定三域名的限制；支持离线本地渲染的纯文本 `text`（≤ 450 字节）、经格式与魔数校验的内联 `imageDataUrl`（PNG/JPEG/WebP，≤ 128 KiB）以及位于插件 `origins` 白名单内的 HTTPS `url`（兼容原有 `mp.weixin.qq.com`）。
  - **登录与短信人机验证（`login.captcha.aliyun.v1`、`login.captcha.alicom4.v1`、`login.sms.alicom4.v1`）**：解除 `login.captcha.aliyun.v1` 对 `login.managed.v1` 的强绑定，声明 `login.managed.v1`、`login.interaction.v1` 或 `login.sms.v1` 任一即可在桌面端、网页端、手机端唤起阿里云人机验证（支持 V2/V3）；解除 Alicom4 仅限 `codar` 与固定 `captchaId` 的限制，支持任意第三方插件自定义 `captchaId`。`agent2api-wasm-sdk` 同步补齐 `login::AliyunCaptcha`、`login::Alicom4`、`login::Captcha`、`login::Qr` 与 `login::sms::Challenge::Aliyun` 辅助类型。
  - **账号 / 模型请求人机验证令牌池（`verification.account.v1`）**：解除仅限 ZCode 的限制，所有声明该能力的插件自动接入 `/api/session`（`accountVerificationProviders`）、通用接口 `/api/verification/captcha` 与 `/api/accounts/{id}/verification/captcha-config`（保留旧 `/api/zcode/captcha` 兼容）以及三端插件设置和账号验证管理界面（支持 V2/V3）。
  - **受控自定义本机 OAuth 回调端口（`login.managed.v1` + `login.loopback.v1`）**：`wasm.json` 新增 `managed_login.custom_loopback_profiles`（最多 4 组，仅允许 `127.0.0.1`/`localhost`、端口 `0` 或 `1024–65535`、公网 HTTPS `authorization_origins`，走标准 OAuth2 `code`+`state` 校验），手机端同步补齐托管登录交互界面。
  - **补全已有通用能力文档**：将已对第三方开放的 `verification.claim.v1`（签到/领取阿里云 V2/V3 验证）、`login.sms.v1`、`login.device.v1`、`login.captcha.geetest.v1`、`login.callback.v1`、`tasks.v1`、`http.account-origin.v1`、`desktop.launch.v1`、`runtime.*` 与 `request.context.v1` 正式纳入开放能力清单。
- **生效版本**：主程序 `3.6.6` 之后的发布版本及同步更新后的 `agent2api-wasm-sdk`。
- **兼容性与迁移**
  - **既有插件 100% 向后兼容**：`pack.json`（`protocol: 1`）与 `wasm.json`（`abi: 1`）无破坏性变更，存量插件与旧接口路由无需修改。
  - **使用新开放能力的插件 + 旧版主程序（`<= 3.6.6`）**：旧版主程序在加载清单时会拦截原先限定官方的能力（如第三方声明 `resources.inbound-images.v1`、`login.captcha.alicom4.v1`、`verification.account.v1`、单独声明 `login.captcha.aliyun.v1` 或 `managed_login.custom_loopback_profiles`），请先升级主程序再安装此类插件。

### 2026-12（3.6.6 之后）：`wasm.json` `origins` 新增受控单级子域通配白名单

- **变更内容**
  - `wasm.json` 的 `origins` 除精确 `https://host[:port]` 来源外，支持声明受控单级子域通配来源 `https://*.<注册域名>`（例如 `https://*.qwenwork.ai`），以支持由主网关动态分配同域会话节点的上游平台。
  - 加载期与运行期强制安全约束：仅匹配默认 443 端口的单级子域（不匹配裸域、多级子域或非标准端口）；拒绝本机/内网/保留顶级域、常见公共二级后缀（如 `com.cn`、`co.uk`）及常见公共多租户托管/云平台后缀（如 `github.io`、`workers.dev`、`vercel.app`、`amazonaws.com`、`aliyuncs.com` 等）；禁止与 `account_origin` 范围重叠；禁止自动重定向；纯直连请求命中通配子域时先解析并阻断本机、私网和保留段 IP（显式/系统代理走远端解析，兼容 TUN FakeIP）。
  - 第三方目录归整与 `#agent2api-plugin` 社区巡检同步支持该语法。
- **生效版本**：主程序 `3.6.6` 之后的发布版本及声明单级子域白名单的插件包（如 `agent2api-wasm-qwenwork-intl`）。
- **兼容性与迁移**
  - **既有仅声明精确 `origins` 的插件 100% 向后兼容**，无需任何改动。
  - **声明了 `https://*.<域名>` 的新版插件 + 旧版主程序（`<= 3.6.6`）**：旧版主程序加载时会因禁止通配符而拒绝该清单；请先升级主程序再安装或更新插件。

### 2026-12（3.6.2-beta.3 之后）：`desktop.launch.v1` 新增 Linux 仅切凭证支持与远程服务器切号

- **变更内容**
  - `wasm.json` 的 `desktop_launch.clients[]` 扩展支持 `"platform": "linux"`：要求 `"switch_only": true`，允许 `"identity": { "kind": "elf_executable" }`（校验可执行权限与 ELF 头）或 `"json_product"`，位置基准限 `home`（资源位置允许 `home` / `installation`），存储支持 `json_file` / `sqlite`（不支持 Windows 专属 `keyring`）。
  - `desktop.launch.check` 与 `desktop.launch.prepare` 的上下文 `platform` 字段由固定 `"windows"` 改为动态传入当前客户端声明的平台（`"windows"` 或 `"linux"`）。
  - 桌面端连接远程服务器时，支持直接选择切「本机」或切「远程服务器」（远端 Linux 非容器与 Windows 交互式桌面/前台形态均适用），并自动避开反代隔离进程（`--gemini_dir`）。
- **生效版本**：主程序 `3.6.2-beta.3` 之后的发布版本，以及新增 Linux 客户端声明的插件包（如 `agent2api-wasm-antigravity` 的 `cli-linux`）。
- **兼容性与迁移**
  - **既有仅声明 Windows 客户端或未声明 `desktop.launch.v1` 的插件 100% 向后兼容**，无需任何改动。
  - **新增 `"platform": "linux"` 的新版插件 + 旧版主程序**：旧版主程序的清单校验只允许 `"platform": "windows"`，安装或加载时会被拦截；请先升级主程序再更新插件。

### 2026-12（3.6.2-beta.2 之后）：新增官方 Antigravity 受控 ACP 宿主能力（`antigravity.acp.v1`）

- **变更内容**
  - 新增受提供商白名单保护的宿主能力 `antigravity.acp.v1`（仅限官方 `antigravity` 提供商，前置依赖 `accounts.cas.v1`、`chat.stream.v1`、`catalog.v1`、`login.forms.v1`），并在 `agent2api-wasm-sdk` 中同步新增 `antigravity_acp` 辅助模块。
  - 官方 Antigravity WASM 插件由直连 CloudCode 反代切换为经受控宿主调用未修改的官方 `agy` CLI（ACP 对话流式转发、内置零依赖本地 MCP 工具桥、`agy models`、`agy usage --json`、官方续期与 `agy acp --login` 登录，按账号目录隔离 `--gemini_dir`）；`origins` 清空为空数组，移除直连生图与改图，保留存量账号凭据无缝复用（老 6-scope 令牌如遇上游强制 `aicode` 权限则返回 `antigravity_scope_relogin` 提示重登）。
  - 未调整：`pack.json` / `wasm.json` 格式、`protocol: 1`、`abi: 1`、包体与单条消息上限以及所有通用宿主能力。
- **生效版本**：主程序 `3.6.2-beta.2` 之后的发布版本，以及基于新版 `agent2api-wasm-sdk` 构建的 Antigravity WASM 插件（正式发版时补上确切版本号）。
- **兼容性与迁移**
  - **既有第三方插件与其他官方插件 100% 向后兼容**，无需任何改动；第三方插件声明 `antigravity.acp.v1` 会被宿主按白名单拒绝。
  - **新版 Antigravity 插件 + 旧版主程序**：旧主程序不识别 `antigravity.acp.v1`，安装/加载时会被拦下，需先升级主程序再更新插件。存量 Antigravity 账号无需删除重建。

### 2026-12（3.6.2-beta.2 之后）：社区目录与自定义插件源全面支持三类插件

- **变更内容**
  - `#agent2api-plugin` 社区自动收录与自定义插件源目录升级为 `schemaVersion: 2`（主清单 `community-plugins.json`），同时覆盖提供商（`agent` / `web`）、定时任务（`scheduled_task`）与本机直连采集（`local_collector`）。
  - 为保障旧版本客户端兼容性，原 `community-wasm.json`（`schemaVersion: 1`）继续保留并仅提供提供商插件。
- **生效版本**：主程序 `3.6.2-beta.2` 之后的发布版本及同步更新的社区巡检服务。
- **兼容性与迁移**
  - **既有第三方提供商插件与 `schemaVersion: 1` 自定义插件源 100% 向后兼容**，仓库结构、构建命令与清单字段无需任何修改。

### 2026-11：单条消息上限由 16 MiB 提到 128 MiB

**变更内容**

| 项目 | 调整前 | 调整后 |
| --- | --- | --- |
| 主程序 ↔ 插件单条消息（入站请求、插件输出、宿主调用、宿主回应） | 16 MiB | 128 MiB |
| SDK 自身消息上限 / 自动资源通道正文上限 | 16 MiB / 64 MiB | 128 MiB / 128 MiB |
| 单次调用资源池 | 96 MiB | 128 MiB |
| 实例运行内存 | 普通调用保底 128 MiB、对话调用保底 256 MiB | 保底不变，另按入站体积放大（每 1 MiB 消息 8 MiB 内存），封顶 1 GiB |
| 入站计算额度 | 封顶 8e9 | 随体积线性增长，封顶 64e9（16 MiB 的请求拿到的额度与过去相当） |
| WorkBuddy 国内版固定对话入口正文 | 14 MiB | 128 MiB |
| 官方插件自有的传输护栏 | 按旧上限写死的 14 / 16 / 48 / 96 MiB | 统一引用 `agent2api_wasm_sdk::MAX_MESSAGE` |

**生效版本**：主程序 3.6.1 之后的第一个发布版本，以及使用新版 `agent2api-wasm-sdk` 重新构建的插件（发版时在此处补上确切版本号）。

**兼容性**

- 旧插件 + 新主程序：行为不变，仍按 16 MiB 运行；超限请求在进入实例前被拦下，返回 413 / `plugin_request_too_large`，并提示「超过当前插件版本的单次调用上限 16 MiB；请更新插件后重试」。
- 新插件 + 旧主程序：行为不变；旧主程序忽略新增的导出，仍按它自己的 16 MiB 上限约束。
- 不涉及 `pack.json` / `wasm.json` 格式变化，ABI 仍为 `1`，无需新增 `requires` 能力声明。

**第三方插件迁移**

1. 用新版 `agent2api-wasm-sdk` 重新构建即可，无需修改业务代码；`a2a_message_limit` 由 `sdk::export_provider!` 自动导出，不要手写。
2. 插件自己的传输护栏请引用 `agent2api_wasm_sdk::MAX_MESSAGE`，不要再写死 14 / 16 MiB。
3. 大正文继续经 `resources.v1` 分片发送（需在 `requires` 中声明）；不要把整份正文复制成 base64 字符串塞进单条消息。

**未调整**：包体限制（ZIP 24 MiB、`.wasm` 16 MiB）；图片生成 / 编辑入口的 16 / 10 / 14 MiB 限制；CatPaw 受控轮次协议的内部预算（主程序与插件两侧互相校验）；DeepSeek 网页入站图片资源通道（单图 32 MiB、合计 64 MiB）；用量采集插件 SDK（32 MiB）。
