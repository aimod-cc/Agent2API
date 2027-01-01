# 用量采集插件开发指南（本机直连采集 WASM）

> 返回 [插件开发总览](./plugin-development.md)

Agent2API 的 **用量采集插件（Local Collector Plugin）** 用于离线、只读地扫描本机 AI 客户端（如桌面 IDE、命令行工具或 WSL 环境）留在本地的会话日志与数据库，自动汇总请求次数、Token 消耗与缓存命中率到请求报表，并可选支持按需预览对话原文。

---

## 一、核心安全设计（零联网 + 严格只读）

用量采集插件直接接触用户本机对话历史，因此宿主施加了比提供商插件更严格的隔离边界：

1. **彻底断网**：禁止申请任何 HTTP、WebSocket、账号凭据或写盘能力，对话内容绝不会离开本机。
2. **仅允许 4 项受控只读能力**：
   - `collector.fs.v1`：受目录白名单保护的只读文件系统接口（`stat`、`list_dir`、`read_file`）；
   - `collector.sqlite.v1`：以只读快照方式执行只读 SQLite 查询（`sqlite.query`）；
   - `clock.v1`：读取当前时间戳；
   - `runtime.platform.v1`：读取宿主操作系统类型（`windows` / `macos` / `linux`）。
3. **声明式目录白名单**：插件只能在 `wasm.json` 中声明的 `allowed_roots` 目录以及用户在界面中手动追加的自定义目录内读取文件，任何越界路径或符号链接逃逸都会被宿主 `PathGuard` 拦截。
4. **独立存放、无可执行网页**：包体积上限 **16 MiB**，安装后独立存放在 `{config_dir}/local-collectors/`，不进入模型转发链路，且严禁包含 `ui/` 目录。

---

## 二、目录结构与两个必需清单

```text
my-collector/
├── Cargo.toml            # crate-type = ["cdylib"]，依赖 agent2api-collector-sdk
├── pack.json             # 采集器包清单（category 必须为 "local_collector"）
├── wasm.json             # 沙箱只读权限与 allowed_roots 目录声明
├── assets/
│   └── icon.svg          # 图标（png / webp / jpg / svg，≤ 2 MiB）
└── src/
    └── lib.rs            # 通过 export_collector! 导出入口
```

### 2.1 `pack.json`

```json
{
  "id": "agent2api-collector-my-tool",
  "name": "My Tool",
  "description": "离线只读采集本机与 WSL 中 My Tool 的对话 Token 用量，支持按需预览对话原文。",
  "version": "0.1.0",
  "category": "local_collector",
  "protocol": 1,
  "collector": {
    "id": "my-tool",
    "name": "My Tool",
    "defaultEnabled": true,
    "pathHint": "例如：C:\\Users\\你的名字\\.my-tool",
    "pathNote": "支持填写配置根目录或其 sessions 子目录"
  },
  "entry": {
    "wasm32-unknown-unknown": "my_tool.wasm"
  },
  "icons": "assets",
  "homepage": "https://github.com/owner/agent2api-collector-my-tool",
  "min_app_version": "3.7.6"
}
```

字段约束：
- `min_app_version`（可选，兼容 `minAppVersion`）：声明安装与运行此采集插件所需的最低主程序语义化版本；未知 `collector.*` 能力引导用户升级主程序，联网/提供商能力（如 `http.v1`）仍严词拒绝。
- `category`：必须固定为 `"local_collector"`。
- `protocol`：必须为 `1`。
- `id`：官方仓库内推荐使用 `agent2api-collector-<collector.id>`；第三方独立发布请使用自有小写字母、数字和连字符组合（如 `mytool-collector`），不要冒用官方包 ID。
- `collector.id`：采集器唯一标识（小写字母开头，由 `a-z`、`0-9`、`-` 组成）。
- `entry`：仅包含 `"wasm32-unknown-unknown"` 一项。

### 2.2 `wasm.json` 与 `allowed_roots` 规则

```json
{
  "abi": 1,
  "verified": false,
  "requires": [
    "collector.fs.v1",
    "collector.sqlite.v1",
    "clock.v1",
    "runtime.platform.v1"
  ],
  "allowed_roots": [
    {
      "base": "env_or_home",
      "env": "MY_TOOL_HOME",
      "fallbackRel": ".my-tool",
      "rel": "",
      "kind": "cli",
      "label": "My Tool CLI",
      "wsl": true
    },
    {
      "base": "app_config",
      "rel": "MyTool/User/globalStorage",
      "kind": "account_state",
      "label": "My Tool 登录状态",
      "wsl": true,
      "auxiliary": true
    }
  ],
  "memory_mib": 128
}
```

`allowed_roots` 至少需声明 1 条规则，字段含义如下：

| 字段 | 说明 |
| --- | --- |
| `base` | 基准目录类型：`home`（用户主目录）、`app_config`（系统配置目录）、`app_data`（漫游数据目录）、`local_app_data`（本地数据目录）、`env_or_home`（优先环境变量，未设置时回落到主目录） |
| `env` / `fallbackRel` | 仅 `base: "env_or_home"` 时使用；`env` 指定客户端目录环境变量名，`fallbackRel` 指定回落相对路径 |
| `rel` | 相对基准目录的 POSIX 路径（可为空，支持单段 `*` 通配符，严禁 `..`） |
| `kind` / `label` | 来源类型标识（如 `desktop`、`cli`、`insiders`）与界面展示名称 |
| `wsl` | 布尔值；设为 `true` 时，Windows 宿主机也会自动探测各 WSL 发行版主目录下的对应路径 |
| `auxiliary` | 布尔值；设为 `true` 表示辅助状态目录（如只读读取账号信息库），不作为主会话目录展示，但纳入只读白名单 |

---

## 三、编写采集器代码（Rust + `agent2api-collector-sdk`）

### 3.1 `Cargo.toml`

```toml
[package]
name = "agent2api-collector-my-tool"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
agent2api-collector-sdk = { git = "https://github.com/ProvidersPlugin/Agent2LocalCollectors" }
serde = { version = "1", features = ["derive"] }
serde_json = "1"

[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

### 3.2 入口契约与最小骨架（`src/lib.rs`）

通过 `export_collector!(handle)` 导出统一 WASM ABI，实现以下方法：

- **`collector.info`**（必填）：返回采集器标识、名称以及是否支持原文预览与推理字段回填。
- **`collector.scan`**（必填）：接收 `ScanInput`（包含已探测的 `roots`、`auxiliaryRoots`、上次增量游标 `fileStates`、`forceRescan` 与 `nowMs`），返回 `ScanOutput`（新增/更新的 `items` 用量记录、推进后的 `fileUpdates` 游标，以及是否还有下一批的 `hasMore`）。
- **`collector.preview`**（可选，当 `supportsPreview: true` 时实现）：根据单条记录引用 `PreviewInput` 实时只读原文，返回 `PreviewOutput { requestBody, responseBody, truncated, sourceFile }`。
- **`collector.backfill_reasoning`**（可选，当 `supportsBackfillReasoning: true` 时实现）：为历史记录补充推理档位等元信息。

```rust
use agent2api_collector_sdk::{
    export_collector, fs, json,
    types::{FileUpdate, PreviewInput, PreviewOutput, ScanInput, ScanOutput, ScanRecord},
    Error, Result, Value,
};

fn handle(method: &str, params: Value) -> Result<Value> {
    match method {
        "collector.info" => Ok(json!({
            "id": "my-tool",
            "name": "My Tool",
            "supportsPreview": true,
            "supportsBackfillReasoning": false
        })),
        "collector.scan" => {
            let input: ScanInput = serde_json::from_value(params)
                .map_err(|e| Error::new(format!("扫描参数无效：{e}")))?;
            let out = scan(input);
            serde_json::to_value(out).map_err(|e| Error::new(format!("编码结果失败：{e}")))
        }
        "collector.preview" => {
            let input: PreviewInput = serde_json::from_value(params)
                .map_err(|e| Error::new(format!("预览参数无效：{e}")))?;
            let out = preview(input)?;
            serde_json::to_value(out).map_err(|e| Error::new(format!("编码预览失败：{e}")))
        }
        _ => Err(Error::unsupported()),
    }
}

fn scan(input: ScanInput) -> ScanOutput {
    let mut out = ScanOutput::default();
    for root in &input.roots {
        if !root.exists {
            continue;
        }
        let Ok(entries) = fs::list_dir(&root.path, true, Some("jsonl")) else {
            continue;
        };
        for entry in entries {
            if !entry.is_file {
                continue;
            }
            // 增量跳过未变化文件
            if !input.force_rescan {
                if let Some(prev) = input.file_states.get(&entry.path) {
                    if prev.mtime_ms == entry.mtime_ms && prev.size_bytes == entry.size_bytes {
                        continue;
                    }
                }
            }
            let Ok(text) = fs::read_text(&entry.path, 8 * 1024 * 1024) else {
                continue;
            };
            for (idx, line) in text.lines().enumerate() {
                let Ok(row) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                out.items.push(ScanRecord {
                    source_key: format!("my-tool:{}:{idx}", entry.name),
                    request_id: String::new(),
                    provider: "my-tool".to_string(),
                    client: "my-tool".to_string(),
                    root_kind: root.kind.clone(),
                    account_id: String::new(),
                    account_name: String::new(),
                    account_email_hint: None,
                    model: row["model"].as_str().unwrap_or("unknown").to_string(),
                    client_model: row["model"].as_str().unwrap_or("unknown").to_string(),
                    reasoning: String::new(),
                    protocol: "chat_completions".to_string(),
                    ts: row["ts"].as_i64().unwrap_or(input.now_ms),
                    duration_ms: row["durationMs"].as_i64().unwrap_or(0),
                    first_response_ms: None,
                    prompt_tokens: row["inputTokens"].as_i64().unwrap_or(0),
                    completion_tokens: row["outputTokens"].as_i64().unwrap_or(0),
                    cache_read_tokens: row["cacheReadTokens"].as_i64().unwrap_or(0),
                    cache_creation_tokens: row["cacheCreateTokens"].as_i64().unwrap_or(0),
                    conversation_id: entry.name.clone(),
                    conversation_title: String::new(),
                    workspace_uri: String::new(),
                    db_path: String::new(),
                    transcript_path: entry.path.clone(),
                    step_index: idx as i64,
                    response_id: String::new(),
                });
            }
            out.file_updates.push(FileUpdate {
                file_path: entry.path,
                mtime_ms: entry.mtime_ms,
                size_bytes: entry.size_bytes,
                last_step_idx: 0,
            });
        }
    }
    out
}

fn preview(input: PreviewInput) -> Result<PreviewOutput> {
    let text = fs::read_text(&input.reference.transcript_path, 512 * 1024)?;
    Ok(PreviewOutput {
        request_body: text,
        response_body: String::new(),
        truncated: false,
        source_file: input.reference.transcript_path,
    })
}

export_collector!(handle);
```

### 3.3 SDK 提供的只读宿主接口

- **文件系统（`agent2api_collector_sdk::fs`）**：
  - `fs::stat(path)`：获取文件存在性、大小、修改时间及指纹；
  - `fs::list_dir(path, recursive, extension)`：列举白名单目录及子目录内的文件；
  - `fs::read_text(path, max_bytes)` / `fs::read_text_range(path, offset, max_bytes)`：按字节上限或偏移分段只读 UTF-8 文本。
- **只读 SQLite（`agent2api_collector_sdk::sqlite`）**：
  - `sqlite::query(path, sql, params)`：对只读快照执行 `SELECT` 参数化查询（需在 `wasm.json` 声明 `collector.sqlite.v1`）；
  - `sqlite::cell_str` / `cell_i64` / `cell_bytes`：安全读取文本、整数与二进制字段。
- **路径与时间辅助**：`join_path`、`join_segments`、`parent_path`、`file_name`、`parse_rfc3339_ms`、`now_ms`、`platform`。

> 完整参考实现见 [Agent2LocalCollectors/collectors](https://github.com/ProvidersPlugin/Agent2LocalCollectors)（包含基于 JSONL 的 Claude Code / Codex 采集器，以及基于 SQLite + Protobuf 的 Antigravity 采集器）。

---

## 四、构建打包与导入测试

### 4.1 编译与打 ZIP 包

```bash
cargo build --target wasm32-unknown-unknown --release
```

将下列文件打进 `{pack.id}-{pack.version}-wasm32-unknown-unknown.zip` 根目录（上限 16 MiB）：

```text
agent2api-collector-my-tool-0.1.0-wasm32-unknown-unknown.zip
├── pack.json
├── wasm.json
├── my_tool.wasm
└── assets/
    └── icon.svg
```

如果直接在 `Agent2LocalCollectors` 仓库内新增采集器，也可运行仓库内置脚本一键构建与校验：

```bash
node scripts/build.mjs my-tool
node scripts/build.mjs --check-only
```

### 4.2 本地导入与验收

1. 打开 Agent2API → 侧边栏 **「插件 → 更多操作 → 从文件安装…」**（或在 **「请求报表 → 本机直连采集」** 中导入），选择生成的 `.zip` 文件。
2. 预览确认白名单目录与只读权限后完成安装。
3. 开启采集并触发一次扫描，在请求报表中核对模型名、Token 数、缓存读写数、时间戳及按需预览效果。

### 4.3 第三方发布与社区收录（`#agent2api-plugin` / 仓库直装 / 自定义源）

1. **GitHub Topic 自动收录（推荐）**：将 `pack.json`（`protocol: 1`、`"category": "local_collector"`、必填 `"collector": { "id", "name" }`）与 `wasm.json`（`abi: 1`、不得声明 `origins`、仅允许 4 项只读能力且 `allowed_roots` 非空）放在公开仓库根目录，发布正式 GitHub Release 并上传 `*-wasm32-unknown-unknown.zip`（≤ 16 MiB、≤ 128 个文件），为仓库添加 Topic：**`agent2api-plugin`**。
2. **GitHub 仓库直装**：用户可直接粘贴 `owner/repo` 或仓库链接，在权限预览确认后安装与同源升级。
3. **自建自定义插件源（`schemaVersion: 2`）**：可在公网 HTTPS JSON 清单中发布 `"category": "local_collector"` 条目，格式详见 [插件开发总览](./plugin-development.md)。

---

## 五、协议变更记录

### 2027-01（3.8.0）：支持可选白名单创作者赞助入口（`funding`）

- **变更内容**：`pack.json` 新增可选 `funding` 字段（支持单个 URL、`{ "url", "label"? }` 或最多 3 条数组，仅放行 GitHub Sponsors、爱发电、Ko-fi、Buy Me a Coffee、Open Collective、Patreon、Liberapay、Polar 白名单）；社区自动收录在未声明时自动回退读取仓库 `.github/FUNDING.yml`。客户端仅在采集插件详情页底部展示「支持作者」入口，管理后台可随时按插件或仓库隐藏。
- **生效版本**：主程序 `3.8.0` 及内置「Agent2API 插件制作」Skill（`1.0.18`）。
- **兼容性与迁移**：**100% 向后兼容旧插件**，旧主程序自动忽略 `funding` 字段，无需修改或重编。

### 2026-12（3.7.6 之后）：支持可选 `min_app_version` 与本机客户端兼容复检

- **变更内容**：`pack.json` 新增可选 `"min_app_version"`（兼容 `"minAppVersion"`）；目录支持版本级 `abi`、`requires`、`minAppVersion` 预检。未知 `collector.*` 能力引导升级主程序（保留商店条目、不置 `error: true`、`updatable = false` 且不计入可更新数），任何非 `collector.*` 联网/提供商能力仍严词拒绝。远端桌面模式下，本机采集插件商店列表与下载前拦截会按**当前电脑客户端**的版本和只读能力集合重新复检。
- **生效版本**：主程序 `3.7.6` 之后的发布版本及内置「Agent2API 插件制作」Skill（`1.0.15`）。
- **兼容性与迁移**：**100% 向后兼容旧插件**，无需强制修改或重编。

### 2026-12（3.6.2-beta.2 之后）：开放本机采集插件第三方收录、直装与自定义源

- **变更内容**：统一通过 `#agent2api-plugin`、`schemaVersion: 2` 自定义插件源以及 GitHub `owner/repo` 直装支持本机采集插件（`local_collector`）；巡检器与客户端双重校验零 `origins`、4 项只读能力及非空 `allowed_roots`，并在安装与扩权前弹出确认窗口。
- **生效版本**：主程序 `3.6.2-beta.2` 之后的发布版本及同步更新后的社区目录（`community-plugins.json`）。
- **兼容性与迁移**：完全向后兼容既有采集插件与 `protocol: 1` / `abi: 1` 规范；第三方采集器仓库只需保留根目录规范清单、发布 `.zip` 正式 Release 并加上 `agent2api-plugin` Topic 即可自动收录。

### 2026-11：`ScanRecord` 新增可选 `protocol` 字段（展示本机直连原生协议）

- **变更内容**：`collector.scan` 返回的每条 `ScanRecord` 新增可选字符串字段 `protocol`（如 `gemini`、`anthropic`、`responses`、`chat_completions`、`proprietary`），主程序入库后会在「请求日志」的协议列与详情页直接展示该客户端的原生协议（不再留空显示 `—`）。
- **生效版本**：主程序 `3.6.1` 之后的第一个发布版本，以及使用新版 `agent2api-collector-sdk` 构建的采集插件。
- **兼容性**：完全向后兼容（`pack.json` 的 `protocol: 1` 与 `wasm.json` 的 `abi: 1` 均不变）。
  - 旧插件 + 新主程序：无需修改即可正常运行；未上报 `protocol` 时，已知官方客户端（Antigravity / Claude Code / Codex）由主程序自动按 `gemini` / `anthropic` / `responses` 兜底展示（含已入库的历史记录）。
  - 新插件 + 旧主程序：旧主程序反序列化时自动忽略新增的 `protocol` 字段，不影响采集。
- **第三方插件迁移**：更新 `agent2api-collector-sdk` 后，在构造 `ScanRecord` 时按目标客户端实际协议填入 `protocol` 即可（留空亦可正常编译与运行）。
