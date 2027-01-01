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
  - **Protocol conversion (`protocol.convert.v1`)**: `protocol.request` aligns with the plugin's active single-message limit (**128 MiB**, or **16 MiB** for older SDK builds, reserving 11 bytes for the reply envelope; `contract.limits.protocolRequestBytes`) and returns HTTP **413** / `plugin_request_too_large` when exceeded. Streaming `protocol.push` keeps its **4 MiB** per-chunk output cap (`protocolOutputBytes`).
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
  "homepage": "https://github.com/owner/repo",
  "min_app_version": "3.7.6"
}
```

- Set `"provider_category": "web"` for web-session / cookie-based providers (omit or `"agent"` for Agent CLI / IDE providers).
- `id` must be lowercase alphanumeric + hyphens (`^[a-z0-9][a-z0-9-]*$`, ≤ 64 chars).
- `min_app_version` (optional, alias `minAppVersion`): minimum Agent2API semver required to install/run this pack. Older hosts ignore unknown fields in `pack.json`, while hosts after `3.7.6` clearly prompt the user to upgrade the app. **Never put unsupported top-level fields in `wasm.json`** (`wasm.json` keeps strict `deny_unknown_fields`).
- `funding` (optional, since `3.8.0`): string, `{ "url", "label"? }`, or array of up to 3 allowlisted sponsorship URLs (`github.com/sponsors/*`, `afdian.com` / `afdian.net`, `ko-fi.com`, `buymeacoffee.com`, `opencollective.com`, `patreon.com`, `liberapay.com`, `polar.sh`). Community discovery also falls back to `.github/FUNDING.yml` when `funding` is omitted. Shown inside the plugin details dialog only.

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

- `origins`: exact `https://host[:port]` origins or constrained single-label subdomain wildcards (`https://*.<registrable-domain>`, default port 443 only; no multi-level wildcards, no paths/queries/credentials, no reserved/local/public-suffix/shared multi-tenant hosting domains; direct connections block private/loopback IPs and redirects remain disabled).
- `sanitize_rules` (optional, after `3.6.11`): static outbound keyword-replacement rules that apply **only** to this plugin's own provider (never affecting global rules or other providers). Up to **32** rules per plugin; `id` (1–64 ASCII `[A-Za-z0-9_-]`, unique within the plugin), `name` (1–128 chars), `enabled` (default `true`), `matchType` (`"literal"` or `"regex"`), `pattern` (1–1024 chars), `replacement` (0–1024 chars; empty string deletes matches), `repeat` (boolean; `true` only allowed for regex deletions), `roles` (optional subset of `system`/`developer`/`user`/`assistant`/`tool`/`function`). Users can toggle, edit, delete, or restore defaults in **Settings → Security → Keyword Replacement**, and user edits/deletions persist across plugin upgrades.
- Keep `"verified": false` until live-account verification passes.

## 3. Common Host Capabilities (`requires`)

| Capability | Purpose |
| --- | --- |
| `http.v1` / `http.timeout.v1` / `http.account-origin.v1` | Perform HTTP requests to allowlisted `origins` (or per-account `account_origin` declared in `wasm.json`) with timeout control |
| `websocket.v1` | Open allowlisted WebSocket connections |
| `accounts.cas.v1` / `accounts.identity.v1` | Atomic compare-and-swap (CAS) credential updates and account identity |
| `chat.stream.v1` | Stream text, reasoning, tool calls, images, and usage to the gateway |
| `protocol.convert.v1` | Convert OpenAI chat requests (`protocol.request`, aligned after `3.7.4` to the plugin's active single-message limit: 128 MiB / 16 MiB legacy, returning 413 `plugin_request_too_large` when exceeded) and stream responses (`protocol.open`/`push`/`close`, 4 MiB per-chunk output cap) |
| `catalog.v1` / `catalog.accounts.v1` | Static/online model catalogs and per-account model buckets |
| `login.forms.v1` / `login.interaction.v1` / `login.callback.v1` / `login.device.v1` / `login.sms.v1` | Cross-platform login forms, interactive steps (including universal QR via `text` / `imageDataUrl` / allowlisted `url`), gateway callbacks (`callback_url`, `callback_origin`, and path-bound `callback_url_with_flow` → `/api/session/login/wasm-callback/{flow}` after `3.6.8`), device code, and SMS login |
| `login.captcha.{aliyun,geetest,alicom4,tcaptcha,geetest4,yidun,dingxiang,turnstile,recaptcha,hcaptcha}.v1` / `login.sms.alicom4.v1` | Cross-platform interactive CAPTCHA during login & SMS flows (10 engines: Aliyun V2/V3, Geetest v3, Alicom4, Tencent TCaptcha CN/Global, Geetest v4, NetEase YiDun, DingXiang, Cloudflare Turnstile, Google reCAPTCHA v2, hCaptcha; all except Geetest v3 also work as initial SMS challenges). After `3.7.7`, `tcaptcha`/`yidun`/`dingxiang`/`turnstile`/`recaptcha`/`hcaptcha` render inside dedicated host-served isolated pages (`/api/plugin-captcha/frame/{engine}`, zero `'self'` connect-src, `MessageChannel` handshake) |
| `login.managed.v1` / `login.loopback.v1` | Sandboxed OAuth loopback callbacks via `wasm.json` `managed_login.custom_loopback_profiles` (up to 8 profiles; `127.0.0.1`/`localhost`; ports `0` or `1024–65535`; public HTTPS `authorization_origins`; after `3.6.8` supports `callback_method`, `require_state: false`, custom param names, chained callbacks up to 6 steps, and `allow_poll_completion: true`; after `3.7.5` raises limits to 16 ports / 48 authorization origins and replaces prefix bans with exact-match blocking of 6 legacy built-in profile IDs) |
| `crypto.pow.v1` | After `3.7.5`: generic bounded PoW compute service (`crypto.pow.solve`) supporting `cap_sha256`, `sha256_prefix`, and `keccak256_match`/`deepseek_hash_v1` (max 4 concurrent, 60 s, 8,000,000 hashes, 2,000,000 difficulty) |
| `login.webview-capture.v1` | After `3.7.5`: declarative desktop embedded WebView login capture via `wasm.json` `webview_capture` (no custom script; exact public HTTPS `target_origins` within `origins`, PSL-checked same-site `cookie_domains`, required cookies/localStorage keys all non-empty, `stable_ms` ≤ 10 s, optional `include_user_agent` and `allow_https_popups`; requires `login.forms.v1`) |
| `desktop.credentials.declarative.v1` | After `3.7.5`: declarative read-only local desktop credential reader via `wasm.json` `desktop_credentials` (`json_file` with optional glob & dotted field projection, read-only `sqlite`, and `keyring`; symlink/sensitive-path blocked, optional `remote_snapshot: true`; requires `accounts.cas.v1` and `login.forms.v1`) |
| `verification.claim.v1` / `verification.account.v1` | After `3.7.8`: interactive check-in/claim CAPTCHA supporting all 10 built-in cross-platform engines (`aliyun` V2/V3, `tcaptcha`, `geetest4`, `alicom4`, `geetest`, `yidun`, `dingxiang`, `turnstile`, `recaptcha`, `hcaptcha`) with optional `skipModelRequest`, reusing `/api/plugin-captcha/frame/{engine}` and desktop/web/mobile dialogs; plus per-account/model-request CAPTCHA token pool (`verification.account.v1`) |
| `resources.v1` / `resources.inbound-images.v1` / `resources.fetch-public.v1` | Handle large payloads & inbound chat images outside WASM linear memory (single message ≤ 128 MiB, per-call resource pool ≤ 128 MiB; open to all providers); fetch public image URLs without leaking account cookies or hitting private IPs |
| `tasks.v1` / `desktop.launch.v1` | Register plugin-scoped scheduled background tasks; switch or launch local desktop/CLI credentials (`desktop_launch`) |
| `runtime.platform.v1` / `runtime.install_root.v1` / `runtime.version.v1` / `request.context.v1` / `client_headers.v1` | Query host runtime metadata, per-request context, and safe client header metadata |
| `locks.v1` / `state.v1` / `sessions.v1` / `settings.v1` / `settings.schema.v1` / `clock.v1` / `random.v1` / `errors.v1` | Per-account locks, persisted state/sessions, plugin settings UI, clock, RNG, structured errors |
| Optional `admin.action`: `web-search.capabilities` / `web-search.search` / `web-fetch.fetch` | Expose account-based web search and/or batched web page fetching (fetch added after `3.7.5`, decoupled from `search`) without new `requires` flags; obeys `KeyScope` provider allowlists across Skill, REST, and MCP |

> **Security redline (official-only)**: Capabilities such as `desktop.credentials.v1`, `resources.cookie-file.v1`, `antigravity.acp.v1`, vendor-private protocols, and hardware device IDs remain restricted to official providers and are rejected for third-party plugins.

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

### `3.8.0` — Creator Funding Links, Login Prompt `description` & Clearable Optional Inputs, and Static SMS Login Prompts

- **What changed**:
  - **Allowlisted creator funding (`pack.json.funding` & `.github/FUNDING.yml`)**: `pack.json` accepts optional `funding` (string, `{ "url", "label"? }`, or up to 3 entries) restricted to mainstream sponsorship platforms (`GitHub Sponsors`, `Afdian`, `Ko-fi`, `Buy Me a Coffee`, `Open Collective`, `Patreon`, `Liberapay`, `Polar`); community discovery falls back to `.github/FUNDING.yml`. Displayed inside the plugin details dialog only, and subject to admin-side per-plugin/repo hide overrides (`fundingHidden`).
  - **Login form prompt enhancements (`login.forms.v1`)**: `LoginPrompt` accepts optional `description` (alias `hint`, ≤ 500 chars) rendered beneath the input across desktop, web, and mobile. Non-secret optional text prompts (`optional: true`, `secret: false`) automatically expose one-click **Clear** (and **Restore Default** when `default` is set and modified/cleared).
  - **Static optional prompts on SMS login (`login.sms.v1`)**: SMS login methods now allow up to **8** static non-secret `prompts` (no `dynamic_prompts`, no `file`, no `secret: true`, and no reserved SMS keys `phone`/`countryCode`/`code`/`name`/`ticket`/`captcha`/`methodIndex`). Validated values are passed via `params.inputs` to `login.sms.send` and `login.sms.verify` (omitted when empty). Clearing a pre-filled optional field sends `""` instead of re-injecting `default`.
  - **Community conduct for referral codes**: Never silently force-bind referral codes in the background; expose them transparently via an optional login prompt with `default` + `description`, allowing users to edit or clear freely without affecting sign-in.
- **Effective from**: Agent2API `3.8.0` (built-in Skill `1.0.18`).
- **Compatibility & migration**:
  - **Existing plugins**: 100% backward-compatible with no rebuild or manifest changes required (`protocol: 1`, `abi: 1`, and existing SMS `params` without prompts stay byte-identical).
  - **Plugins using `pack.json.funding` or prompt `description` on older hosts (`< 3.8.0`)**: Safely ignored by older hosts without error.
  - **Plugins declaring `prompts` on an SMS login method on older hosts (`< 3.8.0`)**: Rejected by older hosts (`< 3.8.0`) with HTTP 502; declare `"min_app_version": "3.8.0"` in `pack.json` and upgrade the host first.

### After `3.7.8` — Multi-Engine Check-In / Claim CAPTCHA (`verification.claim.v1`)

- **What changed**:
  - Expanded `verification.claim.v1` lease validation (`request.config`) and completion proofs (`claim.verification.complete` `param`) from Aliyun V2/V3 only to all **10 built-in cross-platform CAPTCHA engines**: `aliyun`, `tcaptcha`, `geetest4`, `alicom4`, `geetest`, `yidun`, `dingxiang`, `turnstile`, `recaptcha`, and `hcaptcha`. No new `requires` flags were added.
  - Common required binding fields stay `enabled: true`, `engine`, `provider`, `accountId`, and `configId`; `skipModelRequest` is now **optional** (still validated as boolean when present for existing `zcode`/`raccoon` plugins). Engine-specific fields match `login.captcha.*.v1` / `sms::Challenge` exactly (strict allowlist; unknown fields rejected).
  - `claim.verification.complete` `param` format: `aliyun` keeps its opaque token string; the other 9 engines send a compact JSON string matching the login reply schema (e.g. `tcaptcha`: `{"ticket":"...","randstr":"..."}`; `geetest4`/`alicom4`: `{"lot_number":"...","captcha_output":"...","pass_token":"...","gen_time":"..."}`; `yidun`: `{"validate":"...","token"?: "..."}`; `dingxiang`/`turnstile`/`recaptcha`/`hcaptcha`: `{"token":"..."}`; `geetest`: 3-field object with `geetest_challenge` prefixed by `config.challenge`).
  - Desktop, web, and mobile claim verification UIs now reuse the existing hosted isolated frames (`/api/plugin-captcha/frame/{engine}`) and `srcDoc` dialogs with shared busy-locking against scheduled-task CAPTCHAs, and automatically extend a short wake window after accepted non-Aliyun submissions to pick up dynamic re-challenges on fresh leases.
- **Effective from**: First Agent2API host release after `3.7.8` (built-in Skill `1.0.17`).
- **Compatibility & migration**:
  - **Existing plugins**: 100% backward-compatible with no rebuild or manifest changes required (existing Aliyun V2/V3 `zcode`/`raccoon` flows and legacy native tasks continue working unchanged).
  - **Plugins using non-Aliyun engines in `verification.claim.v1` on older hosts (`<= 3.7.8`)**: Rejected by lease validation and client UI checks; declare `min_app_version` in `pack.json` and upgrade the Agent2API host first.

### After `3.7.7` — 7 New Built-In Cross-Platform CAPTCHA Engines (`tcaptcha`, `geetest4`, `yidun`, `dingxiang`, `turnstile`, `recaptcha`, `hcaptcha`)

- **What changed**:
  - Added 7 new WASM login CAPTCHA capabilities: `login.captcha.tcaptcha.v1` (Tencent TCaptcha 2.0 CN/Global, optional `aidEncrypted`), `login.captcha.geetest4.v1` (GeeTest v4 `gt4.js`, optional `riskType`), `login.captcha.yidun.v1` (NetEase YiDun NECaptcha, optional `mode`), `login.captcha.dingxiang.v1` (DingXiang, optional `style`), `login.captcha.turnstile.v1` (Cloudflare Turnstile, optional `action`/`cData`), `login.captcha.recaptcha.v1` (Google reCAPTCHA v2, optional `mirror: "recaptcha.net" | "google"` & `size`), and `login.captcha.hcaptcha.v1` (hCaptcha, optional `size`).
  - All 9 non-Aliyun login CAPTCHA capabilities (`geetest`, `alicom4`, and the 7 new engines) now accept either `login.interaction.v1` or `login.sms.v1` as their prerequisite (no longer forcing SMS-only plugins to declare `login.interaction.v1`). All 7 new engines work in interactive login (`login.interaction.v1`), initial SMS challenge (`sms.challenge`), and dynamic SMS `status: "captcha"` across desktop, web, and mobile.
  - Added host-served isolated frame endpoints (`/api/plugin-captcha/frame/{engine}` for `tcaptcha`, `yidun`, `dingxiang`, `turnstile`, `recaptcha`, `hcaptcha`) with per-engine strict CSP (zero `'self'` `connect-src`) and `MessageChannel` handshake so origin-checking widgets run with a real HTTP(S) origin instead of `null`-origin `srcdoc`. Note: upstream sites that strictly bind Turnstile/hCaptcha/YiDun keys to their own production hostname may still reject local/panel origins (e.g. Turnstile `110200`); use desktop `login.webview-capture.v1` as fallback for those sites.
  - Updated `agent2api-wasm-sdk` `login` helpers (`Tcaptcha`, `Geetest4`, `Yidun`, `Dingxiang`, `Turnstile`, `Recaptcha`, `Hcaptcha`, `Captcha::*`, and `sms::Challenge::*`).
- **Effective from**: First Agent2API host release after `3.7.7` (built-in Skill `1.0.16`).
- **Compatibility & migration**:
  - **Existing plugins**: 100% backward-compatible with no rebuild or manifest changes required (`protocol: 1`, `abi: 1`, legacy `geetest` without `engine`, `alicom4`, `login.sms.alicom4.v1`, and `aliyun` remain unchanged).
  - **Plugins adopting the new capabilities on an older host (`<= 3.7.7`)**: Rejected during manifest capability precheck with an app-upgrade prompt — declare `min_app_version` and upgrade the Agent2API host first.

### After `3.7.6` — Optional `min_app_version`, Two-Phase Manifest Validation & Release-Level Compatibility Precheck

- **What changed**:
  - `pack.json` now accepts optional `"min_app_version"` (alias `"minAppVersion"`), checked before strict `wasm.json` deserialization.
  - `wasm.json` validation now runs in two phases while keeping 32 KiB / UTF-8 / depth / duplicate-key / `deny_unknown_fields` security rules intact: (1) check `pack.json` `min_app_version`, top-level `abi`, and `requires` (DoS cap 256; retired caps prompt plugin update, unknown caps prompt app upgrade) **before** strict struct deserialization; (2) if strict deserialization fails, distinguish unknown top-level keys and nested unknown fields/variants as app-upgrade hints rather than "invalid format". **Do not add unsupported top-level fields to `wasm.json`**.
  - Official and third-party catalogs now read optional per-release `abi`, `requires`, and `minAppVersion` (falling back to top-level fields), precheck provider `requires`, pick the highest compatible release within the selected channel (recording `latestIncompatibleVersion`), recompute compatibility on cache read, skip incompatible entries during background auto-update (logged as `skipped` / `"需升级主程序"`), block download before starting, and expose dedicated fields (`hostCompatible`, `upgradeAppRequired`, `missingCapabilities`, `compatibilityReason`) without setting `error: true`.
- **Effective from**: First Agent2API host release after `3.7.6` (built-in Skill `1.0.15`).
- **Compatibility & migration**:
  - **Existing plugins**: 100% backward-compatible with no rebuild or manifest changes required (`protocol: 1` and `abi: 1` unchanged).
  - **Older hosts (`<= 3.7.6`)**: Silently ignore unknown `min_app_version` in `pack.json`, and still enforce strict `wasm.json` fields and capability checks.

### After `3.7.5` — Optional Account-Based Web Fetch on Provider Plugins (`web-search.capabilities` / `web-fetch.fetch`)

- **What changed**:
  - Extended the optional `admin.action` `"web-search.capabilities"` response (`{ "version": 1, ... }`) with `"fetch": true` and optional `"max_fetch_urls": 1..=10` (defaults to `10` when omitted or clamped to `1..=10`). Search and fetch are decoupled: plugins may declare `"search": true` only (legacy behavior, `max_query_chars` required `1..=16000`), `"fetch": true` only (`max_query_chars` omitted), or both.
  - Added optional `admin.action` `"web-fetch.fetch"` invoked per bound account with `{ "urls": string[], "timeout_seconds": number }`. Host splits batches serially by `max_fetch_urls` per bound account (avoiding concurrent hits on one account), enforces `KeyScope` provider allowlists across Skill / REST (`/api/web-search/fetch`) / MCP, and supports dedicated fetch connection testing (`operation: "fetch"`).
  - `"web-fetch.fetch"` returns `{ "pages": [{ "requestedUrl" | "requested_url"?, "url", "title"?, "content" | "markdown" | "text", "publishedDate" | "published_date"? }], "errors"?: [{ "url", "code"?, "message"? }] }`; host normalizes & clips page content (`MAX_FETCHED_CONTENT_LENGTH`), preserves input URL order, fills missing URLs as `no_results`, and maps upstream errors (`401` / `402` / `429` / `403` / `501` / `504` / `invalid_input` / `configuration`) cleanly.
- **Effective from**: First Agent2API host release after `3.7.5` (built-in Skill `1.0.14`).
- **Compatibility & migration**:
  - **Existing plugins**: 100% backward-compatible with no rebuild or manifest changes required (`pack.json` `protocol: 1`, `wasm.json` `abi: 1`, and `requires` unchanged; plugins returning only `"search": true` automatically default `fetch` to `false`).
  - **Plugins declaring `"fetch": true` on an older host (`<= 3.7.5`)**: Older hosts ignore `fetch` (requiring `"search": true` + `max_query_chars` to appear as a search source) and cannot select account plugins for Web Fetch — upgrade the Agent2API host first.

### After `3.7.5` — Generic Host Foundations (`crypto.pow.v1`, `login.webview-capture.v1`, `desktop.credentials.declarative.v1`, Expanded `custom_loopback_profiles`)

- **What changed**:
  - **Generic PoW solver (`crypto.pow.v1` / `crypto.pow.solve`)**: Added a provider-agnostic bounded PoW service supporting `cap_sha256`, `sha256_prefix`, and `keccak256_match` (`deepseek_hash_v1` alias), capped at 4 concurrent solvers, 60 s, 8,000,000 hashes, and 2,000,000 difficulty. Legacy `crypto.deepseek-pow.v1` and `crypto.monkeycode-cap.v1` stay intact and now delegate to the shared solver.
  - **Expanded `managed_login.custom_loopback_profiles`**: Replaced hardcoded vendor prefix bans with exact-match collision checks against the 6 legacy built-in profile IDs, raised `MAX_CUSTOM_PORTS` to 16 and `MAX_AUTHORIZATION_ORIGINS` to 48, and removed the `kiro`-only authorization origin cap.
  - **Declarative desktop WebView login capture (`login.webview-capture.v1`)**: Added `wasm.json` `webview_capture` (requires `login.forms.v1`; exposed to desktop as `webviewCapture` in `login.start`). Validates exact public HTTPS `target_origins` inside manifest `origins`, PSL-checked same-site `cookie_domains` (no third-party SSO cookies), explicit `cookie_names` / `local_storage_keys`, all declared `required_cookies` / `required_storage_keys` present and non-empty, `stable_ms` debounce (≤ 10 s), optional `include_user_agent` and `allow_https_popups`, and zero plugin script execution.
  - **Declarative read-only desktop credentials (`desktop.credentials.declarative.v1`)**: Added `wasm.json` `desktop_credentials` (requires `accounts.cas.v1` + `login.forms.v1`; invoked via `desktop.credentials.read` with `{}` or `{ "sourceId": "..." }`). Supports `json_file` (optional prefix/suffix glob and dotted field projection), read-only `sqlite`, and `keyring`, with sensitive-directory/keyring blacklists, symlink blocking, size limits, and optional `remote_snapshot: true`.
  - **SDK helpers (`agent2api-wasm-sdk`)**: Added `sdk::pow`, `sdk::desktop_credentials`, and `sdk::webview_capture` wrappers matching the three capabilities above.
- **Effective from**: First Agent2API host release after `3.7.5` (built-in Skill `1.0.13`).
- **Compatibility & migration**:
  - **Existing plugins**: 100% backward-compatible with no rebuild or manifest changes required (`protocol: 1`, `abi: 1`, and legacy capabilities/helpers remain unchanged).
  - **Plugins adopting the new capabilities or expanded loopback limits on an older host (`<= 3.7.5`)**: Rejected at manifest validation — upgrade the Agent2API host first.

### After `3.7.4` — `protocol.request` Limit Aligned with Channel Message Cap & Clear 413 / Resource Limit Diagnostics

- **What changed**:
  - Raised the host `protocol.request` input/output JSON size limit from the legacy hardcoded **4 MiB** to align with the plugin's active single-message channel cap (**128 MiB** for current SDK builds, **16 MiB** for legacy SDK builds without `a2a_message_limit`, reserving the 11-byte host reply envelope so results never fail during reply serialization). Exposed `"protocolRequestBytes": 128 MiB` alongside `"protocolOutputBytes": 4 MiB` in the `init` contract.
  - Streaming response conversion (`protocol.push`) keeps its existing **4 MiB** per-chunk output guardrail and **64 MiB** total stream cap unchanged.
  - Oversized `protocol.request` payloads now return `plugin_request_too_large` (mapped to HTTP **413** / `BadRequest` hard-stop with size, cap, and actionable hint) instead of `plugin_resource_limit` (HTTP **503**), preventing clients from treating size-limit rejections as transient errors and retrying repeatedly.
  - Expanded host `plugin_resource_limit` pass-through so all known host limit messages (protocol streaming caps, resource pool caps, memory budget, inbound image limits, call count/state limits) surface verbatim, and ensured the fallback branch logs and preserves sanitized detail instead of silently swallowing the root cause.
- **Effective from**: First Agent2API host release after `3.7.4` (built-in Skill `1.0.12`).
- **Compatibility & migration**:
  - **Existing plugins**: 100% backward-compatible with **no plugin rebuild or manifest changes required** (`pack.json` `protocol: 1`, `wasm.json` `abi: 1`, and `requires` unchanged). Plugins already built with the 128 MiB SDK immediately gain 128 MiB `protocol.request` headroom upon upgrading the host; older SDK plugins automatically gain 16 MiB (up from 4 MiB) and can rebuild against the latest `agent2api-wasm-sdk` to reach 128 MiB.
  - **Plugins running on an older host (`<= 3.7.4`)**: Older hosts still enforce the legacy 4 MiB `protocol.request` cap and map it to 503 — upgrade the Agent2API host to unlock larger contexts.

### After `3.7.3` — `desktop.launch.v1` `presence_file` Storage & Keyring Deletion

- **What changed**:
  - Extended `wasm.json` `desktop_launch.clients[].resources[].storage` with a new `"kind": "presence_file"` resource type (`{ "kind": "presence_file", "location": { "root", "path" } }`, allowed on both Windows and Linux under the same safe path allowlist, max 4 KiB). `desktop.launch.read` exposes a boolean (`true` if the marker file exists, `false` otherwise); `desktop.launch.prepare` accepts `true` (atomically create an empty marker file) or `false` (remove the marker file), with full encrypted backup and CAS rollback of original presence/bytes.
  - Extended `"kind": "keyring"` `desktop.launch.prepare` changes to accept `null` in addition to a JSON object, enabling plugins to clear an alternate Windows Credential Manager slot during account switching while preserving encrypted backup and rollback.
  - Updated `desktop_launch` contract metadata (`storage` now lists `["json_file", "sqlite", "keyring", "presence_file"]`) and paired `agent2api-wasm-antigravity` to clear Antigravity v2.41+ unified login session markers (`~/.gemini/antigravity-unified-session` and `gemini:antigravity-unified`) when switching accounts.
- **Effective from**: First Agent2API host release after `3.7.3` (paired with updated `agent2api-wasm-antigravity` and built-in Skill `1.0.11`).
- **Compatibility & migration**:
  - **Existing plugins**: 100% backward-compatible (`pack.json` `protocol: 1`, `wasm.json` `abi: 1` unchanged); existing `json_file`, `sqlite`, and object-valued `keyring` declarations continue working with no changes.
  - **Plugins declaring `"kind": "presence_file"` or passing `null` to `"kind": "keyring"` on an older host (`<= 3.7.3`)**: Rejected at manifest load time (`presence_file` unknown variant) or at credential-plan validation (`keyring` requires object) — upgrade the Agent2API host before installing or updating such plugins.

### After `3.6.11` — Static Outbound Keyword Replacement Rules in `wasm.json` (`sanitize_rules`)

- **What changed**:
  - Added optional static `sanitize_rules` array in `wasm.json` (no extra `requires` capability needed; up to 32 rules per plugin, `pattern` / `replacement` up to 1024 chars each, same schema as `/api/sanitize` rules).
  - Rules declared by a plugin are strictly scoped to that plugin's own provider only (applied after global rules if global rules also target this provider; disabled whenever the global Keyword Replacement switch is turned off).
  - Users can inspect, toggle, edit, delete, or restore defaults per plugin under **Settings → Security → Keyword Replacement**; user edits and deletions are persisted by rule ID and are never overwritten by plugin upgrades or restarts, and are cleaned up automatically on uninstall.
- **Effective from**: First Agent2API host release after `3.6.11` (built-in Skill `1.0.10`).
- **Compatibility & migration**:
  - **Existing plugins**: 100% backward-compatible; `pack.json` (`protocol: 1`) and `wasm.json` (`abi: 1`) remain unchanged and `sanitize_rules` defaults to `[]`.
  - **Plugins declaring `sanitize_rules` on an older host (`<= 3.6.11`)**: Rejected at manifest load time because `wasm.json` uses strict field validation — upgrade the Agent2API host before installing plugins that declare `sanitize_rules`.

### After `3.6.8` — Flexible Generic Web Auth Callbacks (`managed_login.custom_loopback_profiles` & `login.callback.v1`)

- **What changed**:
  - **Expanded `wasm.json` `managed_login.custom_loopback_profiles`** (up to 8 profiles; top-level `authorization_origins` may be omitted when only custom profiles are declared):
    - `callback_method`: `"get"` (default) or `"post_form"` (CORS-pinned `POST application/x-www-form-urlencoded` + `OPTIONS` preflight restricted strictly to the profile's declared `authorization_origins`; requires `manualCallback: false`).
    - `require_state` (default `true`; setting `false` requires ephemeral port `ports: [0]` for CSRF protection) and custom `state_param` (default `"state"`), `code_param` (default `"code"`), `redirect_in_query` (default `true`), `redirect_param` (default `"redirect_uri"`).
    - `allow_poll_completion` (default `false`): when `true`, `login.poll` may atomically complete login once the browser step is published (supporting dual-channel loopback + upstream polling).
  - **Chained multi-stage callbacks**: After consuming input via `login.input.take` inside `login.callback`, plugins may call `login.loopback.open` and `login.step.publish` to chain a subsequent browser or CAPTCHA step (up to 6 transitions per flow); unpublished leases are reclaimed automatically when a call finishes.
  - **Path-bound gateway callback (`login.callback.v1`)**: Added `GET /api/session/login/wasm-callback/{flow}` alongside `/api/session/login/wasm-callback?state={flow}`, and injected `callback_url_with_flow` and `callback_origin` into `login.start` so providers whose upstream strips or rewrites `state` can still reuse the gateway's loopback port.
  - **SDK (`agent2api-wasm-sdk`)**: Added `login::managed::publish_browser_with_options`, `CallbackInput`, and `take_callback_input`.
- **Effective from**: First Agent2API host release after `3.6.8` (paired with updated `agent2api-wasm-sdk` and Skill `1.0.9`).
- **Compatibility & migration**:
  - **Existing plugins**: 100% backward-compatible (`protocol: 1`, `abi: 1`, all new fields optional with legacy defaults; existing `/api/session/login/wasm-callback?state=<flow>` unchanged).
  - **Plugins using the new fields or path-bound callback on an older host (`<= 3.6.8`)**: Older hosts reject new `custom_loopback_profiles` keys at manifest load time and lack `/api/session/login/wasm-callback/{flow}` — upgrade the Agent2API host first.

### After `3.6.6` — Broad Third-Party Capability Opening (CAPTCHA, Universal QR, Inbound Images, Verification Pool & Custom Loopback OAuth)

- **What changed**:
  - **Inbound chat image resources (`resources.inbound-images.v1`)**: Removed the `deepseek-web`-only restriction; any Agent or Web provider declaring `resources.v1` + `resources.inbound-images.v1` can receive inbound chat images as host resource handles outside WASM linear memory.
  - **Universal QR code login (`login.interaction.v1`)**: Removed the `codar`-only and fixed-domain restriction on `qr` steps. Plugins can pass offline-rendered `text` (≤ 450 bytes), validated `imageDataUrl` (PNG/JPEG/WebP ≤ 128 KiB), or an HTTPS `url` matching `wasm.json` `origins` (retaining `mp.weixin.qq.com` compatibility).
  - **Login & SMS CAPTCHA (`login.captcha.aliyun.v1`, `login.captcha.alicom4.v1`, `login.sms.alicom4.v1`)**: Decoupled `login.captcha.aliyun.v1` from `login.managed.v1` so any plugin with `login.managed.v1`, `login.interaction.v1`, or `login.sms.v1` can trigger Aliyun V2/V3 CAPTCHA across desktop, web, and mobile; removed `codar`-only and hardcoded `captchaId` checks on Alicom4. Updated `agent2api-wasm-sdk` `login` helpers (`AliyunCaptcha`, `Alicom4`, `Captcha`, `Qr`, `sms::Challenge::Aliyun`).
  - **Account/model-request CAPTCHA token pool (`verification.account.v1`)**: Removed the `zcode`-only restriction. Any provider declaring `verification.account.v1` is automatically surfaced in `/api/session` (`accountVerificationProviders`), universal endpoints (`/api/verification/captcha`, `/api/accounts/{id}/verification/captcha-config`, keeping `/api/zcode/captcha` compatible), and desktop/web/mobile pool & account settings UIs (supporting V2/V3).
  - **Sandboxed custom loopback OAuth (`login.managed.v1` + `login.loopback.v1`)**: Added `wasm.json` `managed_login.custom_loopback_profiles` (up to 4 profiles; `127.0.0.1`/`localhost`; ports `0` or `1024–65535`; public HTTPS `authorization_origins`; standard OAuth2 `code`+`state` validation) plus mobile UI support for managed login steps.
  - **Formally documented already-open capabilities**: `verification.claim.v1` (check-in/claim Aliyun V2/V3 CAPTCHA), `login.sms.v1`, `login.device.v1`, `login.captcha.geetest.v1`, `login.callback.v1`, `tasks.v1`, `http.account-origin.v1`, `desktop.launch.v1`, `runtime.*`, and `request.context.v1`.
- **Effective from**: First Agent2API host release after `3.6.6` (paired with updated `agent2api-wasm-sdk`).
- **Compatibility & migration**:
  - **Existing plugins**: 100% backward-compatible; no manifest or code changes required (`pack.json` `protocol: 1`, `wasm.json` `abi: 1` unchanged; legacy `codar` QR and `zcode` CAPTCHA routes remain supported).
  - **Plugins using newly opened capabilities on an older host (`<= 3.6.6`)**: Older hosts reject newly relaxed capabilities (e.g. `resources.inbound-images.v1`, `login.captcha.alicom4.v1`, `verification.account.v1` on third-party IDs, `login.captcha.aliyun.v1` without `login.managed.v1`, or `managed_login.custom_loopback_profiles`) at manifest load time — upgrade the Agent2API host before installing such plugins.

### After `3.6.6` — Constrained Single-Label Subdomain Wildcards in `wasm.json` `origins`

- **What changed**:
  - `wasm.json` `origins` now accepts constrained single-label subdomain wildcards of the form `https://*.<registrable-domain>` alongside exact `https://host[:port]` origins, unblocking providers whose primary gateway dynamically mints short-lived session endpoints on sibling subdomains (e.g. `https://*.qwenwork.ai` for `api1.qwenwork.ai`).
  - Strict security guardrails enforced at manifest load time and runtime: default port 443 only; matches only a single DNS label (`api1.example.com`, never bare `example.com` or multi-level `a.b.example.com`); rejects reserved/local TLDs, common 2-level public suffixes (`com.cn`, `co.uk`, etc.), and shared multi-tenant hosting/cloud domains (`github.io`, `workers.dev`, `amazonaws.com`, `aliyuncs.com`, etc.); forbids overlap with `account_origin`; keeps HTTP redirects disabled; blocks loopback/private/link-local/reserved IPs on direct connections (while preserving explicit/system proxy remote DNS resolution and TUN FakeIP compatibility).
  - Third-party catalog normalization and `#agent2api-plugin` community inspection now recognize the same constrained single-label subdomain syntax.
- **Effective from**: First Agent2API host release after `3.6.6` (paired with updated `agent2api-wasm-qwenwork-intl` adding `chat-modes` catalog + MaaS session routing).
- **Compatibility & migration**:
  - **Existing plugins using exact `origins`**: 100% backward-compatible; no manifest or code changes required.
  - **Plugins declaring `https://*.<domain>` on an older host (`<= 3.6.6`)**: Rejected by `wasm.json` manifest validation at load time — upgrade the Agent2API host before installing a plugin that declares single-label subdomain wildcards.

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
