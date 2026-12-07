# Provider Plugin Reference (Standalone WASM — Agent & Web)

## 1. Architecture & Constraints

- **Target**: `wasm32-unknown-unknown` only; zero WASI imports (`wasi_snapshot_preview1` / `wasi:*` are rejected by the host).
- **Single provider per package**: `pack.json` `providers` array must contain **exactly 1** provider. Separate regions or incompatible quota pools must be separate provider packages.
- **No custom UI**: Never include a `ui/` directory or `pack.json.ui`. Declare login forms via `login.forms.v1` / `login.interaction.v1` so Agent2API renders them natively across desktop, web, and mobile.
- **Size & memory limits**:
  - ZIP archive ≤ **24 MiB**
  - `.wasm` binary ≤ **16 MiB**
  - `wasm.json` `memory_mib`: **8–256** (default `128`; host may boost chat calls to `256`)
  - **Single message** between host and plugin, in all four directions (inbound request, plugin output, plugin→host call, host reply): **128 MiB**. The SDK reports this limit through the `a2a_message_limit` export, emitted automatically by `sdk::export_provider!`. Plugins built with an older SDK that lacks this export are still limited to **16 MiB** by the host.
  - **Per-call resource pool** for chunked bodies sent via `resources.v1`: **128 MiB**
  - **Runtime memory**: host floors are 128 MiB for ordinary calls and 256 MiB for chat calls, raised in proportion to the inbound message (8 MiB of memory per 1 MiB of message, capped at 1 GiB). The cap does not pre-allocate; send large bodies through `resources.v1` chunking instead of copying whole payloads in linear memory.
- **ZIP root layout**: `pack.json`, `wasm.json`, `<entry>.wasm`, and optional `assets/` must sit directly at the ZIP root (do not nest inside an extra top-level folder).

## 2. Manifest Files

### `pack.json`

```json
{
  "id": "agent2api-wasm-myprovider",
  "name": "MyProvider",
  "description": "Brief summary of chat, sign-in, models, refresh, usage, or check-in capabilities.",
  "version": "0.1.0",
  "protocol": 1,
  "license": "MIT",
  "provider_category": "agent",
  "providers": [
    {
      "id": "myprovider",
      "label": "MyProvider",
      "order": 100,
      "default_enabled": true
    }
  ],
  "entry": {
    "wasm32-unknown-unknown": "myprovider.wasm"
  },
  "icons": "assets",
  "homepage": "https://github.com/owner/repo"
}
```

- Set `"provider_category": "web"` for web-session / cookie-based providers (omit or `"agent"` for Agent CLI / IDE providers).
- `id` must be lowercase alphanumeric + hyphens (`^[a-z0-9][a-z0-9-]*$`, ≤ 64 chars).

### `wasm.json`

```json
{
  "abi": 1,
  "verified": false,
  "requires": [
    "http.v1",
    "http.timeout.v1",
    "accounts.cas.v1",
    "accounts.identity.v1",
    "clock.v1",
    "catalog.v1",
    "chat.stream.v1",
    "login.forms.v1",
    "errors.v1"
  ],
  "origins": [
    "https://api.example.com"
  ],
  "memory_mib": 128,
  "concurrency": 4
}
```

- `origins`: exact `https://host[:port]` origins only (no `*`, no path, no query, no credentials, no localhost/private hosts).
- Keep `"verified": false` until live-account verification passes.

## 3. Common Host Capabilities (`requires`)

| Capability | Purpose |
| --- | --- |
| `http.v1` / `http.timeout.v1` | Perform HTTP requests to allowlisted `origins` with timeout control |
| `accounts.cas.v1` / `accounts.identity.v1` | Atomic compare-and-swap (CAS) credential updates and account identity |
| `chat.stream.v1` | Stream text, reasoning, tool calls, images, and usage to the gateway |
| `catalog.v1` / `catalog.accounts.v1` | Static/online model catalogs and per-account model buckets |
| `login.forms.v1` / `login.interaction.v1` | Cross-platform login forms, OAuth callbacks, QR/CAPTCHA interactions |
| `resources.v1` / `resources.inbound-images.v1` / `resources.fetch-public.v1` | Handle large payloads & images outside WASM linear memory (single message ≤ 128 MiB, per-call resource pool ≤ 128 MiB); fetch public image URLs without leaking account cookies or hitting private IPs |
| `locks.v1` / `state.v1` / `clock.v1` / `random.v1` / `errors.v1` | Per-account locks, lightweight persisted state, clock, RNG, structured errors |

## 4. Web Provider Specific Rules (`provider_category: "web"`)

- **Web credentials only**: Do not silently accept paid API keys if incompatible with the web protocol; validate and return a clear error.
- **Gateway text-tool emulation**: If the web endpoint has no native tool-calling API, declare per-model text-tool emulation metadata and prompt character budget. When emulation is disabled or unsupported, explicitly reject tool definitions/histories instead of silently dropping them.
- **Honest refresh**: If the web JWT/cookie has no real refresh endpoint, set `supports_refresh: false` and instruct the user to re-sign-in/re-import upon expiry.
- **Image safety**: Read inbound images via `resources.inbound-images.v1` and fetch remote URLs via `resources.fetch-public.v1` (never attach account cookies to external image requests).

## 5. Minimal Rust Skeleton

### `Cargo.toml`

```toml
[package]
name = "agent2api-wasm-myprovider"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
agent2api-wasm-sdk = { git = "https://github.com/ProvidersPlugin/Agent2Providers.git", package = "agent2api-wasm-sdk" }
serde = { version = "1", features = ["derive"] }
serde_json = "1"

[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

### `src/lib.rs`

```rust
use agent2api_wasm_sdk as sdk;
use serde_json::{json, Value};

fn handle(method: &str, params: Value) -> Result<Value, sdk::Error> {
    match method {
        "provider.manifest" => Ok(json!({
            "id": "myprovider",
            "label": "MyProvider",
            "supports_chat": true,
            "supports_models": true,
            "supports_refresh": false,
            "supports_usage": false,
            "supports_checkin": false,
            "supports_claims": false
        })),
        "models.list" => Ok(json!({
            "models": [
                { "id": "my-model-1", "label": "My Model 1" }
            ]
        })),
        "chat.stream" => {
            let _ = params;
            // Call upstream via sdk::http, emit deltas via sdk::chat
            Ok(json!({ "finish_reason": "stop" }))
        }
        _ => Err(sdk::Error::unsupported(method)),
    }
}

sdk::export_provider!(handle);
```

## 6. Build & Verification

```bash
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
```

Rename `target/wasm32-unknown-unknown/release/<crate>.wasm` to match `pack.json.entry["wasm32-unknown-unknown"]`, zip it together with `pack.json`, `wasm.json`, and `assets/` at ZIP root as `{id}-{version}-wasm32-unknown-unknown.zip`, and test via Agent2API **Plugins → More actions → Install from file**.

## 7. Protocol Change Log

### After `3.6.2-beta.3` — `desktop.launch.v1` Linux `switch_only` Client & Remote Server Switching

- **What changed**:
  - Extended `wasm.json` `desktop_launch.clients[]` validation to accept `"platform": "linux"` (currently restricted to `"switch_only": true`, `"root": "home"` / `"installation"` locations, `json_file` / `sqlite` credential resources, and `"identity": { "kind": "elf_executable" }` or `"json_product"`).
  - Updated `desktop.launch.check` / `desktop.launch.prepare` host context `platform` field to reflect the selected client's declared platform (`"windows"` or `"linux"`) instead of always `"windows"`.
  - Desktop clients connected to a remote server can now choose whether to switch accounts on the local machine or on the remote server itself (Linux systemd/foreground or Windows interactive desktop/foreground).
- **Effective from**: First Agent2API host release after `3.6.2-beta.3` (paired with updated `agent2api-wasm-antigravity` declaring `cli-linux`).
- **Compatibility & migration**:
  - **Existing plugins declaring only Windows clients (or no `desktop_launch`)**: 100% backward-compatible; no manifest or code changes required.
  - **Plugins declaring `"platform": "linux"` on an older host**: Rejected by `desktop_launch` manifest validation at load time — upgrade the Agent2API host before installing a plugin that adds Linux `desktop_launch` clients.

### After `3.6.2-beta.2` — Official Antigravity ACP Host Capability (`antigravity.acp.v1`)

- **What changed**:
  - Added provider-restricted host capability `antigravity.acp.v1` (exclusive to the official `antigravity` provider; requires `accounts.cas.v1`, `chat.stream.v1`, `catalog.v1`, `login.forms.v1`) and matching `agent2api_wasm_sdk::antigravity_acp` helpers.
  - The official Antigravity WASM plugin now delegates chat streaming, client tool calls (via the host's built-in loopback MCP bridge), model listing, usage/quota queries, token refresh, and official login (`agy acp --login`) to the verified, unmodified official `agy` CLI with per-account isolated `--gemini_dir` directories, dropping direct CloudCode reverse-proxy origins (`origins: []`) and direct image generation/editing while seamlessly reusing stored OAuth credentials.
  - Unchanged: `pack.json` / `wasm.json` formats, `protocol: 1`, `abi: 1`, package size caps, and all generic host capabilities.
- **Effective from**: First Agent2API host release after `3.6.2-beta.2` (paired with the updated Antigravity WASM plugin built against the new SDK; pin exact versions on release).
- **Compatibility & migration**:
  - **Existing third-party and other official plugins**: 100% backward-compatible; no manifest, code, or build changes needed. Third-party plugins must not declare `antigravity.acp.v1` (rejected by host allowlist).
  - **New Antigravity plugin on an older host**: Rejected at load time because `antigravity.acp.v1` is unknown — update the Agent2API host before updating the Antigravity plugin. Stored Antigravity accounts are reused automatically; if Google enforces the `aicode` OAuth scope on a legacy 6-scope token (`antigravity_scope_relogin`), re-signing in once upgrades the credential.

### After `3.6.2-beta.2` — Unified `community-plugins.json` & `schemaVersion: 2` Custom Sources

- **What changed**: Community auto-discovery (`#agent2api-plugin`) and Custom Plugin Sources now support all three plugin categories (`agent`/`web`, `scheduled_task`, `local_collector`) via `community-plugins.json` (`schemaVersion: 2`). Legacy `community-wasm.json` (`schemaVersion: 1`) continues serving provider-only plugins for older clients.
- **Effective from**: First Agent2API release after `3.6.2-beta.2`.
- **Compatibility & migration**: 100% backward-compatible for all provider plugins (`protocol: 1`, `abi: 1`) and existing `schemaVersion: 1` custom sources; no changes required for provider repositories or builds.

### 2026-11 — Single message limit raised from 16 MiB to 128 MiB

- **What changed**
  - Host ↔ plugin single message cap: 16 MiB → **128 MiB** (inbound request, plugin output, plugin→host calls, host replies).
  - `agent2api-wasm-sdk`: own cap raised to 128 MiB, auto-resource body cap 64 → 128 MiB, and a new `a2a_message_limit` export (generated by `sdk::export_provider!`).
  - Host: per-call resource pool 96 → 128 MiB; instance memory and compute budget now scale with the inbound message (memory up to 1 GiB, fuel up to 64e9) so large messages are processed instead of failing with a resource error.
  - Official plugins: transport guards that were derived from the old 16 MiB cap now reference `agent2api_wasm_sdk::MAX_MESSAGE`.
  - Unchanged: `pack.json` / `wasm.json` formats, ABI (`1`), the `requires` capability list, package size caps (ZIP 24 MiB / `.wasm` 16 MiB), image generation/edit entry limits, the CatPaw fixed-turn protocol budgets, and the DeepSeek web inbound image channel (32 MiB per image / 64 MiB total).
- **Effective from**: the first Agent2API host release after 3.6.1, together with plugins rebuilt against the updated SDK. (Pin the exact version numbers when the release is cut.)
- **Compatibility**
  - Old plugin + new host: unchanged behavior at 16 MiB. Larger requests are rejected before entering the instance with HTTP 413 / `plugin_request_too_large` and a message telling the user to update the plugin.
  - New plugin + old host: unchanged behavior. The old host ignores the extra export and keeps enforcing its own 16 MiB cap.
- **Migration**: rebuild against the updated `agent2api-wasm-sdk`; no code changes are required and `a2a_message_limit` must not be hand-written. Derive your own transport guards from `agent2api_wasm_sdk::MAX_MESSAGE` instead of hard-coding 14/16 MiB, and keep sending large bodies through `resources.v1` chunking (the SDK switches automatically above 1 MiB).
