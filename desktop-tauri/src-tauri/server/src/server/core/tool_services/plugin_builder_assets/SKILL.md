---
name: agent2api-plugin-builder
description: "Guide for building, packaging, testing, and publishing Agent2API third-party plugins across all three sandboxed plugin types: Provider Plugins (Agent & Web standalone WASM), Scheduled Task Plugins (QuickJS-NG single-file JS), and Local Usage Collector Plugins (offline read-only WASM). Use whenever the user wants to create, modify, debug, package, or publish an Agent2API plugin, provider adapter, check-in/keep-alive task script, or local client usage collector."
metadata:
  author: Agent2API
  version: "1.0.18"
---

# Agent2API Plugin Builder

Use this skill whenever the user asks to create, adapt, package, test, or publish a plugin for **Agent2API**.

Online docs & templates: https://agent2api.dev/plugin-docs

## 1. Choose the Right Plugin Type

Pick the plugin type first, then read **only** the corresponding reference manual in `references/`:

| Need | Plugin Type | Runtime & Language | Read Reference |
| --- | --- | --- | --- |
| Connect a new Agent CLI / IDE or Web AI chat service to Agent2API's `/v1/*` gateway | **Provider Plugin** (Agent or Web) | No-WASI WASM (`wasm32-unknown-unknown`, Rust + `agent2api-wasm-sdk`) | `references/provider-plugin.md` |
| Run scheduled check-in, login keep-alive, quota polling, or notifications on Cron | **Scheduled Task Plugin** | Embedded QuickJS-NG sandbox (single-file `.js` or `.zip`) | `references/task-plugin.md` |
| Collect token usage & latency from a local AI client's logs or SQLite DB | **Usage Collector Plugin** | Offline read-only WASM (`wasm32-unknown-unknown`, Rust + `agent2api-collector-sdk`) | `references/collector-plugin.md` |

If the user only wants to connect a standard OpenAI / Anthropic / Gemini API-key service, remind them that Agent2API already supports **Custom Providers / API Templates** directly in the app without writing a plugin.

## 2. Hard Security Redlines (Never Violate)

1. **No WASI in WASM plugins**: Provider and Collector WASM binaries must target `wasm32-unknown-unknown` with zero `wasi_snapshot_preview1` / `wasi:*` imports.
2. **Exact least-privilege permissions**:
   - Provider plugins: `wasm.json` `origins` accepts **exact** `https://host[:port]` origins and **constrained single-label subdomain wildcards** (`https://*.<registrable-domain>`, default port 443 only; no multi-level subdomains, no bare-domain match, no public suffixes or shared multi-tenant cloud/hosting domains, no paths, query strings, or credentials; direct connections still block private/loopback IPs and never follow redirects).
   - Collector plugins: **strictly offline and read-only** — zero network capabilities, only the 4 permitted capabilities (`collector.fs.v1`, `collector.sqlite.v1`, `clock.v1`, `runtime.platform.v1`), and at least one `allowed_roots` entry.
   - Task plugins: declare `permissions.domains`, `permissions.notify`, and (if using interactive CAPTCHA prompts) `permissions.captcha`; mark every password/cookie/token field with `"secret": true`.
3. **No custom frontend bundles**: Never ship a `ui/` directory or `pack.json.ui` in provider or collector plugins. Agent2API renders declared login forms and task forms natively on desktop, web, and mobile.
4. **Honest verification status**: Keep `"verified": false` in `wasm.json` until verified end-to-end against real live accounts. Compiling or packaging alone does not equal live verification.
5. **Never bypass anti-bot/CAPTCHA or spoof official identity**: Surface upstream restrictions or interactive verification to the user through host login interactions instead of spoofing prompts or bypassing checks.
6. **Protect local user data during testing**: When running a local `agent2api-server` for smoke tests, always isolate with a temporary `AGENT2API_PROXY_HOME`, temporary `AGENT2API_PROXY_PORT`, and `AGENT2API_HOST=127.0.0.1` so the user's production `~/.agent2api` database is never touched.
7. **Host version declarations & strict `wasm.json`**: All three plugin types support optional `minAppVersion` / `min_app_version` in `pack.json` (and in the `@agent2api-task-plugin` header for tasks) to guide older hosts to upgrade cleanly. **Never add unsupported top-level fields to `wasm.json`** — `wasm.json` enforces `deny_unknown_fields` on every release.
8. **Transparent referral & funding conduct**: Never silently or forcibly bind referral/invitation codes in the background during sign-in or registration. If a plugin offers an author referral code, expose it as a visible optional login form prompt (pre-filling the author's code via `default` is permitted when `optional: true` and `description` clearly explains its source/purpose, and clearing the field skips binding without breaking sign-in). For voluntary donations, declare allowlisted sponsorship URLs via `pack.json` `funding` (or `.github/FUNDING.yml`, up to 3 links across GitHub Sponsors, Afdian, Ko-fi, Buy Me a Coffee, Open Collective, Patreon, Liberapay, Polar) to surface a "Support Author" strip inside the plugin details dialog.

## 3. Standard Development Workflow

1. Confirm target plugin type and upstream protocol / local log format with the user (check public docs or existing open-source references first).
2. Read the matching `references/*.md` file in full before writing code.
3. Scaffold manifests (`pack.json` + `wasm.json` for WASM, or header JSON in `script.js` for Task) and minimal implementation.
4. Build and validate artifact structure and size caps:
   - Provider ZIP: `{id}-{version}-wasm32-unknown-unknown.zip` (ZIP ≤ 24 MiB, `.wasm` ≤ 16 MiB, files at ZIP root)
   - Task plugin: `script.js` (≤ 256 KB) or `{id}-{version}-task-script.zip` (≤ 2 MB)
   - Collector ZIP: `{id}-{version}-wasm32-unknown-unknown.zip` (ZIP ≤ 16 MiB, ≤ 128 entries, files at ZIP root)
5. Test local import in Agent2API (`Plugins → More actions → Install from file`, or `Scheduled Tasks → Task Plugins → Import script / ZIP`), inspect the permission preview, and verify core behavior.

## 4. Publishing Third-Party Plugins (All 3 Categories)

Provider, Scheduled Task, and Usage Collector plugins all share the three third-party channels:

### Option A: GitHub Topic Auto-Discovery (Recommended)
1. Host a **Public**, non-archived GitHub repository tagged with topic **`agent2api-plugin`**.
2. Put required manifests at the **repository root**:
   - **Provider (`agent` / `web`)**: `pack.json` (`protocol: 1`) + `wasm.json` (`abi: 1`), release asset `*-wasm32-unknown-unknown.zip` (≤ 24 MiB).
   - **Local Collector (`local_collector`)**: `pack.json` (`protocol: 1`, `"category": "local_collector"`, required `"collector": { "id", "name" }`) + `wasm.json` (`abi: 1`, zero `origins`, only the 4 read-only caps, non-empty `allowed_roots`), release asset `*-wasm32-unknown-unknown.zip` (≤ 16 MiB, ≤ 128 entries).
   - **Scheduled Task (`scheduled_task`)**: `pack.json` (`"category": "scheduled_task"`, `"target": "task-script"`) + `script.js` (or `plugin.js`) with `@agent2api-task-plugin` header whose `id` and `version` match `pack.json`, release asset **`*-task-script.zip`** (≤ 2 MiB, ≤ 128 entries; standalone `.js` repos without a release `.zip` are not auto-indexed).
3. Publish a formal GitHub Release (not Draft / not Prerelease) attaching the matching ZIP asset (and optional `.sha256`).
4. Do not reuse official plugin ID prefixes or collide with already indexed IDs.

### Option B: Direct GitHub Install
Users can paste `owner/repo` or the repository URL directly into Agent2API (**Plugins → More actions → Install from GitHub** or remote install dialog). Agent2API inspects the release archive and shows category-specific permission previews (`origins` + caps for providers, `allowed_roots` + read-only caps for collectors, domain allowlist + notify for tasks) before installation.

### Option C: Custom Plugin Source (`schemaVersion: 2`, backward-compatible with `1`)
Serve a static JSON file over public HTTPS (no localhost/private IPs) supporting all categories (`"agent"`, `"web"`, `"scheduled_task"`, `"local_collector"`):

```json
{
  "schemaVersion": 2,
  "updatedAt": "2026-12-03T00:00:00Z",
  "enabled": true,
  "plugins": [
    {
      "id": "my-awesome-provider",
      "name": "My Awesome Provider",
      "description": "One-line summary of supported capabilities",
      "category": "agent",
      "protocol": 1,
      "abi": 1,
      "providers": [{ "id": "my-awesome", "label": "My Awesome" }],
      "origins": ["https://api.example.com"],
      "requires": ["http.v1", "chat.stream.v1", "accounts.cas.v1"],
      "repository": "owner/my-awesome-provider",
      "homepage": "https://github.com/owner/my-awesome-provider",
      "version": "0.1.0",
      "tag": "v0.1.0",
      "minAppVersion": "3.7.6",
      "prerelease": false,
      "publishedAt": "2026-12-03T00:00:00Z",
      "notes": "Initial release",
      "page": "https://github.com/owner/my-awesome-provider/releases/tag/v0.1.0",
      "asset": {
        "name": "my-awesome-provider-0.1.0-wasm32-unknown-unknown.zip",
        "target": "wasm32-unknown-unknown",
        "url": "https://github.com/owner/my-awesome-provider/releases/download/v0.1.0/my-awesome-provider-0.1.0-wasm32-unknown-unknown.zip",
        "size": 123456,
        "sha256": "64-char-lowercase-hex-sha256"
      }
    }
  ]
}
```

- For `"scheduled_task"`, use `"target": "task-script"` in `asset` (or `platforms`) pointing to `*-task-script.zip`, plus `"domains"`, `"notify"`, `"fieldsCount"`, `"actionsCount"`, `"statusFieldsCount"`.
- For `"local_collector"`, use `"category": "local_collector"`, `"collector": { "id", "name" }`, `"target": "wasm32-unknown-unknown"`, zero `"origins"`, valid read-only `"requires"`, and `"allowedRoots"`.
- Optional per-release compatibility metadata (`abi`, `requires`, `minAppVersion` / `min_app_version`) may be attached on each `releases[]` item (falling back to top-level fields) so older hosts pick the highest compatible release or display an "Upgrade App" badge instead of failing download or showing a global catalog error.

**Compatibility & Migration (effective from `3.8.0`, Skill `1.0.18`)**: Added transparent creator incentives & login prompt enhancements — (1) all three plugin types accept optional allowlisted `funding` links in `pack.json` (or task script header / `.github/FUNDING.yml`, up to 3 links on GitHub Sponsors, Afdian, Ko-fi, Buy Me a Coffee, Open Collective, Patreon, Liberapay, or Polar) rendered as a "Support Author" strip inside plugin detail dialogs (with admin-side per-plugin/repo hide overrides); (2) login form prompts add optional `description` (alias `hint`) helper text and native one-click Clear / Restore Default actions for optional non-secret text inputs across desktop, web, and mobile; (3) SMS login (`login.sms.v1`) now allows up to 8 static non-secret `prompts` passed to `login.sms.send` and `login.sms.verify` via `params.inputs` (only attached when non-empty). **100% backward-compatible** with all existing plugins and older hosts (older hosts ignore `pack.json.funding` and prompt `description`; plugins using SMS `prompts` should set `"min_app_version": "3.8.0"` so older hosts prompt an app upgrade). Previous `3.7.8` 10-engine claim verification, `3.7.7` login/task 10-engine CAPTCHA, and `min_app_version` prechecks remain unchanged.

### Option D: Official Reference Repositories
- Agent providers & `agent2api-wasm-sdk`: https://github.com/ProvidersPlugin/Agent2Providers
- Web providers (`provider_category: "web"`): https://github.com/ProvidersPlugin/Agent2WebProviders
- Scheduled task plugins & `scripts/pack.mjs`: https://github.com/ProvidersPlugin/Agent2TaskPlugins
- Local usage collectors & `agent2api-collector-sdk`: https://github.com/ProvidersPlugin/Agent2LocalCollectors
