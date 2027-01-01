# Local Usage Collector Plugin Reference (Offline Read-Only WASM)

## 1. Hard Security Model

Local usage collectors read logs and databases belonging to local AI clients, so Agent2API enforces the strictest sandbox boundaries:

- **Zero network**: Any `http.*` or `websocket.*` capability is rejected by the host. Local conversation data never leaves the user's machine.
- **Strictly read-only**: Only bounded read-only file calls and read-only SQLite snapshot queries are exposed.
- **Only 4 permitted capabilities** in `wasm.json` `requires`:
  1. `collector.fs.v1` — read-only file stat, directory listing, and bounded text reads inside allowlisted roots
  2. `collector.sqlite.v1` — read-only SQLite snapshot queries inside allowlisted roots
  3. `clock.v1` — current timestamp
  4. `runtime.platform.v1` — host OS / platform identifier
- **Mandatory path allowlist**: `wasm.json` must declare at least 1 `allowed_roots` entry. Runtime reads are confined strictly to declared roots plus user-configured custom directories.
- **Package limits**: ZIP ≤ **16 MiB**, max **128** entries, `memory_mib` **8–256** (default `128`), target `wasm32-unknown-unknown` with zero WASI imports.

## 2. Manifest Files

### `pack.json`

```json
{
  "id": "mytool-collector",
  "name": "MyTool",
  "description": "Offline read-only collector for local MyTool logs and token usage.",
  "version": "0.1.0",
  "protocol": 1,
  "category": "local_collector",
  "collector": {
    "id": "mytool",
    "name": "MyTool",
    "defaultEnabled": true,
    "pathHint": "e.g. ~/.mytool",
    "pathNote": "Supports MyTool root directory or sessions subdirectory"
  },
  "entry": {
    "wasm32-unknown-unknown": "mytool.wasm"
  },
  "icons": "assets",
  "homepage": "https://github.com/owner/mytool-collector",
  "min_app_version": "3.7.6"
}
```

- `category` **must** be `"local_collector"`, `protocol` **must** be `1`, and `collector.id` / `collector.name` are **required** (lowercase slug `a-z`, `0-9`, `-`). Third-party packages should not reuse official `agent2api-collector-*` IDs.
- `min_app_version` (optional, alias `minAppVersion`): minimum Agent2API semver required. Unknown `collector.*` capabilities guide users to upgrade the app; any non-`collector.*` network/provider capability remains strictly rejected.

### `wasm.json`

```json
{
  "abi": 1,
  "verified": false,
  "requires": [
    "collector.fs.v1",
    "clock.v1",
    "runtime.platform.v1"
  ],
  "allowed_roots": [
    {
      "base": "env_or_home",
      "env": "MYTOOL_CONFIG_DIR",
      "fallbackRel": ".mytool",
      "kind": "dir",
      "label": "MyTool default data directory",
      "wsl": true
    },
    {
      "base": "app_config",
      "rel": "mytool",
      "kind": "dir",
      "label": "MyTool config directory",
      "auxiliary": true
    }
  ],
  "memory_mib": 128,
  "concurrency": 2
}
```

#### Supported `allowed_roots[].base` Values
- `home` — user home directory (`~`)
- `app_config` — OS config directory (`%APPDATA%` / `~/Library/Application Support` / `~/.config`)
- `app_data` — OS app data directory
- `local_app_data` — local app data directory (`%LOCALAPPDATA%`, etc.)
- `env_or_home` — reads `env` first, falls back to `home + fallbackRel`

Optional flags: `rel` (subpath), `kind` (`"dir"` | `"file"`), `label` (user-visible explanation), `wsl: true` (also scan matching paths inside Windows WSL distributions), `auxiliary: true` (secondary config root).

## 3. SDK Contract (`agent2api-collector-sdk`)

### `Cargo.toml`

```toml
[package]
name = "agent2api-collector-mytool"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
agent2api-collector-sdk = { git = "https://github.com/ProvidersPlugin/Agent2LocalCollectors.git", package = "agent2api-collector-sdk" }
serde = { version = "1", features = ["derive"] }
serde_json = "1"

[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

### Standard Methods
- **`collector.info`** (required): Returns `{ id, name, supportsPreview, supportsBackfillReasoning }`.
- **`collector.scan`** (required): Receives `ScanInput { roots, auxiliary_roots, file_states, force_rescan, now_ms }` and returns `ScanOutput { items: Vec<ScanRecord>, file_updates: Vec<FileUpdate>, has_more }`.
- **`collector.preview`** (optional): Receives `PreviewInput { reference, roots }` and returns `PreviewOutput { request_body, response_body, truncated, source_file }` for on-demand transcript viewing without persisting raw prompts.
- **`collector.backfill_reasoning`** (optional): Receives `BackfillInput { candidates }` and returns `BackfillOutput { updates }`.

### Read-Only Host Helpers
- `fs::stat(path)` -> `Result<StatInfo>`
- `fs::list_dir(path, recursive, extension)` -> `Result<Vec<DirEntry>>`
- `fs::read_text(path, max_bytes)` -> `Result<String>`
- `fs::read_text_range(path, offset, max_bytes)` -> `Result<(String, i64, bool)>`
- `sqlite::query(path, sql, params)` -> `Result<QueryResult>` (requires `collector.sqlite.v1`)

### Minimal `src/lib.rs`

```rust
use agent2api_collector_sdk::{
    export_collector, fs, json,
    types::{FileUpdate, ScanInput, ScanOutput, ScanRecord},
    Error, Result, Value,
};

fn handle(method: &str, params: Value) -> Result<Value> {
    match method {
        "collector.info" => Ok(json!({
            "id": "mytool",
            "name": "MyTool",
            "supportsPreview": false,
            "supportsBackfillReasoning": false
        })),
        "collector.scan" => {
            let input: ScanInput = serde_json::from_value(params)
                .map_err(|e| Error::new(format!("invalid scan input: {e}")))?;
            let out = scan(input);
            serde_json::to_value(out).map_err(|e| Error::new(format!("encode failed: {e}")))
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
                    source_key: format!("mytool:{}:{idx}", entry.name),
                    request_id: String::new(),
                    provider: "mytool".into(),
                    client: "mytool".into(),
                    root_kind: root.kind.clone(),
                    account_id: String::new(),
                    account_name: String::new(),
                    account_email_hint: None,
                    model: row["model"].as_str().unwrap_or("unknown").into(),
                    client_model: row["model"].as_str().unwrap_or("unknown").into(),
                    reasoning: String::new(),
                    protocol: "chat_completions".into(), // optional native protocol: gemini / anthropic / responses / chat_completions / proprietary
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

export_collector!(handle);
```

## 4. Build, Local Test & Third-Party Distribution

Compile with `cargo build --release --target wasm32-unknown-unknown`, place `pack.json`, `wasm.json`, `mytool.wasm`, and `assets/` at ZIP root as `{id}-{version}-wasm32-unknown-unknown.zip`, and test via Agent2API **Plugins → More actions → Install from file** (or `node scripts/build.mjs <slug>` inside `Agent2LocalCollectors`).

For third-party distribution: keep `pack.json` (`"category": "local_collector"`, `protocol: 1`, required `collector: { id, name }`) and `wasm.json` (`abi: 1`, zero `origins`, only read-only caps, non-empty `allowed_roots`) at the repository root, release `{id}-{version}-wasm32-unknown-unknown.zip` (≤ 16 MiB, ≤ 128 entries), and either add GitHub topic **`agent2api-plugin`**, share `owner/repo` for GitHub direct install, or list the entry in a `schemaVersion: 2` custom plugin source catalog.

## 5. Protocol Changelog

### `3.8.0`: Optional Allowlisted Creator `funding` Links

- **What changed**: Collector plugins accept optional `funding` in `pack.json` (string, `{ "url", "label"? }`, or up to 3 allowlisted sponsorship links across GitHub Sponsors, Afdian, Ko-fi, Buy Me a Coffee, Open Collective, Patreon, Liberapay, Polar), with `.github/FUNDING.yml` fallback during community discovery. Rendered inside the collector details dialog only, respecting admin hide overrides (`fundingHidden`).
- **Effective from**: Agent2API `3.8.0` (built-in Skill `1.0.18`).
- **Compatibility & migration**: 100% backward-compatible; existing collectors require no changes and older hosts safely ignore `funding`.

### After `3.7.6`: Optional `min_app_version` & Local-Client Compatibility Precheck

- **What changed**: Added optional `"min_app_version"` (alias `"minAppVersion"`) in `pack.json` and per-release `abi` / `requires` / `minAppVersion` catalog prechecks. Unknown `collector.*` capabilities prompt upgrading the app (without setting `error: true` or hiding store items); non-`collector.*` capabilities (e.g. `http.v1`) remain strictly rejected. In remote desktop mode, the desktop client re-validates compatibility against its own local version and capability list before display and download.
- **Effective from**: First Agent2API release after `3.7.6` (built-in Skill `1.0.15`).
- **Compatibility & migration**: 100% backward-compatible; existing collector plugins require no changes.

### After `3.6.2-beta.2`: Unified Third-Party Distribution Support

- **What changed**: Local usage collector plugins (`local_collector`) now support `#agent2api-plugin` GitHub topic auto-discovery, direct GitHub `owner/repo` installation, and `schemaVersion: 2` custom plugin sources (all showing offline read-only + `allowed_roots` permission previews before installation, with strict zero-`origins` and 4-capability enforcement).
- **Effective from**: First Agent2API release after `3.6.2-beta.2` and unified community catalog (`community-plugins.json`, `schemaVersion: 2`).
- **Compatibility & migration**: Existing collector plugins (`protocol: 1`, `abi: 1`) continue working unchanged. Existing third-party collector repos keeping `pack.json` and `wasm.json` at repo root only need a formal GitHub Release + topic `agent2api-plugin` (or a `schemaVersion: 2` source entry) to distribute directly.

### 2026-11: Optional `ScanRecord.protocol` Field for Native Protocol Display

- **What changed**: Added optional `protocol` string field (`camelCase`: `protocol`) to `ScanRecord` (e.g. `"gemini"`, `"anthropic"`, `"responses"`, `"chat_completions"`, `"proprietary"`), recorded on local-direct requests so Request Logs show the client's native protocol instead of `—`.
- **Effective from**: First Agent2API release after `3.6.1` and updated `agent2api-collector-sdk`.
- **Compatibility**: Fully backward-compatible (`protocol: 1`, `abi: 1` unchanged). Existing collector plugins omitting `protocol` continue working unchanged (built-in Antigravity / Claude Code / Codex records automatically fall back to `gemini` / `anthropic` / `responses`; older hosts simply ignore the new field).
- **Migration**: Update `agent2api-collector-sdk` and set `protocol` on each emitted `ScanRecord` if your collector targets a custom client not covered by built-in defaults.
