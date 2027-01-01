# Scheduled Task Plugin Reference (QuickJS-NG Sandbox)

## 1. Runtime & Sandbox Limits

- **Engine**: Embedded QuickJS-NG ES Module sandbox (no Node.js / Python needed on user machines).
- **Isolation**: No filesystem, no child processes, no environment variables, no raw TCP/UDP sockets.
- **Per-run hard limits**:
  - Memory: **32 MB**
  - Stack: **512 KB**
  - Execution timeout: **1–300 seconds** (`timeoutSecs`)
- **Package limits**:
  - Single file `script.js` ≤ **256 KB**
  - Optional icon (`icon.svg` / `icon.png` / `icon.webp`) ≤ **512 KB**
  - Packaged archive `{id}-{version}-task-script.zip` ≤ **2 MB**
- **Native UI generation**: Forms, encrypted password fields, action buttons, and status cards are rendered automatically across desktop, web, and mobile from the header JSON block.

## 2. Header Manifest (`/* @agent2api-task-plugin { ... } */`)

Place the JSON manifest block at the top of `script.js`:

```js
/* @agent2api-task-plugin
{
  "id": "agent2api-task-my-checkin",
  "name": "Example Site Check-In",
  "version": "1.0.0",
  "description": "Keep login session alive and run daily check-in.",
  "author": "your-name",
  "homepage": "https://github.com/owner/repo",
  "minAppVersion": "3.7.6",
  "category": "checkin",
  "defaultCron": "15 8 * * *",
  "timeoutSecs": 60,
  "permissions": {
    "domains": ["*"],
    "notify": true,
    "captcha": false
  },
  "fields": [
    {
      "key": "baseUrl",
      "label": "Site URL",
      "type": "text",
      "required": true,
      "placeholder": "https://example.com"
    },
    {
      "key": "authMode",
      "label": "Sign-in Method",
      "type": "segmented",
      "default": "password",
      "options": [
        { "label": "Password", "value": "password" },
        { "label": "Cookie", "value": "cookie" }
      ]
    },
    {
      "key": "username",
      "label": "Username",
      "type": "text",
      "when": { "key": "authMode", "equals": "password" }
    },
    {
      "key": "password",
      "label": "Password",
      "type": "password",
      "secret": true,
      "when": { "key": "authMode", "equals": "password" }
    },
    {
      "key": "cookie",
      "label": "Session Cookie",
      "type": "textarea",
      "secret": true,
      "when": { "key": "authMode", "equals": "cookie" }
    },
    {
      "key": "notifyOnSuccess",
      "label": "Notify on success",
      "type": "switch",
      "default": false
    }
  ],
  "actions": [
    { "id": "verify", "label": "Verify Login", "variant": "primary" }
  ],
  "statusFields": [
    { "key": "balance", "label": "Balance" },
    { "key": "lastCheckin", "label": "Last Check-In" }
  ]
}
*/
```

### Supported Field Types (8 total)
`text`, `password`, `textarea`, `number` (`min`, `max`, `step`), `switch`, `select`, `segmented`, `multiselect`.
- Always set `"secret": true` on passwords, tokens, and cookies so values are encrypted with AES-256-GCM in the local DB and never echoed back to the UI in plaintext.
- Conditional visibility: `"when": { "key": "<otherKey>", "equals": "<value>" }`.

### Permissions
- `permissions.domains`: exact hostnames (e.g. `["api.example.com"]`) or `["*"]` when the user configures custom site URLs.
- `permissions.notify`: set `true` only if the script calls `ctx.notify.send(...)`.
- `permissions.captcha`: set `true` if the script calls `ctx.captcha.solve(...)` to pop up interactive CAPTCHA verification (10 engines: Aliyun V2/V3, Geetest v3/v4, Alicom4, Tencent TCaptcha, NetEase YiDun, DingXiang, Cloudflare Turnstile, Google reCAPTCHA v2, or hCaptcha) on desktop, web, or mobile; users can toggle this permission per plugin at any time.

## 3. Entrypoints & `ctx` Sandbox API

Export two async functions:
- `export async function onAction(action, ctx)` — triggered when clicking a declared button in `actions`.
- `export async function onSchedule(ctx)` — triggered by Cron or clicking "Run now".

### Available `ctx` Properties
- `ctx.form`: Decrypted form values keyed by field `key`.
- `ctx.task`: `{ id, name, pluginId, cron }`.
- `ctx.http.request({ method, url, headers, body, timeoutMs, followRedirects })`: Returns `{ status, headers, setCookies, body }`.
- `ctx.storage`: Per-task encrypted KV store (`await ctx.storage.get(k)`, `set(k, v)`, `delete(k)`, `keys()`).
- `ctx.notify.send(title, body, data?)`: Sends notification via host channels (requires `permissions.notify: true`).
- `await ctx.captcha.solve(options)`: Requests an interactive CAPTCHA from any open desktop, web, or mobile client (requires `permissions.captcha: true` and user permission enabled). Supports 10 engines:
  - `{ engine: "aliyun", protocol?: "v2" | "v3", prefix, sceneId, region, title?, timeoutMs? }` → `{ ok: true, engine: "aliyun", param }`
  - `{ engine: "geetest", gt, challenge, success?, new_captcha?, title?, timeoutMs? }` → `{ ok: true, engine: "geetest", geetest_challenge, geetest_validate, geetest_seccode }`
  - `{ engine: "alicom4", captchaId, title?, timeoutMs? }` → `{ ok: true, engine: "alicom4", lot_number, captcha_output, pass_token, gen_time }`
  - `{ engine: "tcaptcha", appId, aidEncrypted?, region?: "cn" | "global", title?, timeoutMs? }` → `{ ok: true, engine: "tcaptcha", ticket, randstr }`
  - `{ engine: "geetest4", captchaId, riskType?, title?, timeoutMs? }` → `{ ok: true, engine: "geetest4", lot_number, captcha_output, pass_token, gen_time }`
  - `{ engine: "yidun", captchaId, mode?: "popup" | "embed" | "float" | "bind", title?, timeoutMs? }` → `{ ok: true, engine: "yidun", validate, token? }`
  - `{ engine: "dingxiang", appId, style?: "popup" | "embed" | "inline" | "oneclick", title?, timeoutMs? }` → `{ ok: true, engine: "dingxiang", token }`
  - `{ engine: "turnstile", siteKey, action?, cData?, title?, timeoutMs? }` → `{ ok: true, engine: "turnstile", token }`
  - `{ engine: "recaptcha", siteKey, mirror?: "recaptcha.net" | "google", size?: "normal" | "compact", title?, timeoutMs? }` → `{ ok: true, engine: "recaptcha", token }`
  - `{ engine: "hcaptcha", siteKey, size?: "normal" | "compact", title?, timeoutMs? }` → `{ ok: true, engine: "hcaptcha", token }`
- `ctx.crypto`: `sha256`, `hmacSha256`, `md5`, `sha1`, `randomHex`, `base64Encode`, `base64Decode`.
- `ctx.sleep(ms)` and `ctx.log(msg)`.

### Return Object Fields
- `message`: Summary text shown in task run logs and toast.
- `level`: `"info" | "success" | "warning" | "error"`.
- `status`: Key-value map matching `statusFields` keys, rendered on the task card.
- `qrText`: Optional QR string rendered as a QR code (e.g. QR login).
- `imageDataUrl`: Optional `data:image/...` shown to the user (e.g. CAPTCHA).
- `patchForm`: Optional partial map to write back updated form values.

## 4. Minimal Implementation Template

```js
export async function onAction(action, ctx) {
  if (action !== 'verify') return { level: 'warning', message: `Unknown action: ${action}` }
  const baseUrl = String(ctx.form.baseUrl || '').replace(/\/+$/, '')
  const res = await ctx.http.request({
    method: 'POST',
    url: `${baseUrl}/api/user/login`,
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username: ctx.form.username, password: ctx.form.password }),
  })
  if (res.status < 200 || res.status >= 300) {
    throw new Error(`Login failed (HTTP ${res.status})`)
  }
  const cookie = (res.setCookies || []).map(c => c.split(';')[0]).join('; ')
  await ctx.storage.set('session_cookie', cookie)
  return { level: 'success', message: 'Login verified and session saved', status: { balance: 'Ready' } }
}

export async function onSchedule(ctx) {
  const baseUrl = String(ctx.form.baseUrl || '').replace(/\/+$/, '')
  const cookie = ctx.form.authMode === 'cookie' ? ctx.form.cookie : await ctx.storage.get('session_cookie')
  if (!cookie) throw new Error('Not signed in; click "Verify Login" first')
  const res = await ctx.http.request({
    method: 'POST',
    url: `${baseUrl}/api/user/checkin`,
    headers: { Cookie: cookie },
  })
  const data = JSON.parse(res.body || '{}')
  const msg = data.message || 'Check-in completed'
  if (ctx.form.notifyOnSuccess) {
    await ctx.notify({ title: ctx.task.name, body: msg })
  }
  return {
    level: 'success',
    message: msg,
    status: {
      balance: String(data.balance ?? '-'),
      lastCheckin: new Date().toISOString().slice(0, 10),
    },
  }
}
```

## 5. Testing, Packaging & Third-Party Distribution

- Single file test: import `script.js` directly in Agent2API → **Scheduled Tasks → Task Plugins → Import script / ZIP**.
- ZIP package layout (`{id}-{version}-task-script.zip`): `script.js` (or `plugin.js`) at ZIP root, optional `icon.svg`/`icon.png`/`icon.webp`, and `pack.json` (`"category": "scheduled_task"`, `"target": "task-script"`). Reference packager: `node scripts/pack.mjs` in `Agent2TaskPlugins`.
- **Third-party community indexing (`#agent2api-plugin`) / GitHub direct install / Custom sources**:
  - Only packaged ZIP releases (`*-task-script.zip`, ≤ 2 MB) are indexed; loose single `.js` repositories remain local-import only.
  - Keep `pack.json` (`"category": "scheduled_task"`, `"target": "task-script"`) and `script.js` / `plugin.js` at the repository root with matching `id` and `version`, attach `*-task-script.zip` to a non-draft GitHub Release, and add GitHub topic `agent2api-plugin` (or reference `"target": "task-script"` in a `schemaVersion: 2` custom plugin source).

## 6. Protocol & Distribution Changelog

### `3.8.0`: Optional Allowlisted Creator `funding` Links

- **What changed**: Scheduled task plugins accept optional `funding` in `pack.json` or the `@agent2api-task-plugin` header (string, `{ "url", "label"? }`, or up to 3 allowlisted sponsorship links: GitHub Sponsors, Afdian, Ko-fi, Buy Me a Coffee, Open Collective, Patreon, Liberapay, Polar), with `.github/FUNDING.yml` fallback during community discovery. Rendered inside the plugin details dialog only, respecting admin hide overrides (`fundingHidden`).
- **Effective from**: Agent2API `3.8.0` (built-in Skill `1.0.18`).
- **Compatibility & migration**: 100% backward-compatible; existing plugins require no changes and older hosts safely ignore `funding`.

### After `3.7.7`: 7 New Interactive CAPTCHA Engines in `ctx.captcha.solve`

- **What changed**: Expanded `ctx.captcha.solve(options)` from 3 engines to 10 engines by adding `tcaptcha` (Tencent TCaptcha CN/Global), `geetest4` (GeeTest v4), `yidun` (NetEase YiDun), `dingxiang` (DingXiang), `turnstile` (Cloudflare Turnstile), `recaptcha` (Google reCAPTCHA v2), and `hcaptcha` (hCaptcha) across desktop, web, and mobile clients. Origin-sensitive widgets run in dedicated host-served isolated pages (`/api/plugin-captcha/frame/{engine}`).
- **Effective from**: First Agent2API release after `3.7.7` (built-in Skill `1.0.16`).
- **Compatibility & migration**: 100% backward-compatible with all existing task scripts and `.zip` packages. Scripts calling `ctx.captcha.solve` with any of the 7 new engines require upgrading the host past `3.7.7` (and may declare `"minAppVersion"` accordingly).

### After `3.7.6`: Optional `minAppVersion` / `min_app_version` Compatibility Guard

- **What changed**: Scheduled task plugins now support optional `"minAppVersion"` (alias `"min_app_version"`) in both the `@agent2api-task-plugin` header and `pack.json`. Older hosts fail cleanly with an app-upgrade message before import/download. Store catalogs keep incompatible items visible with dedicated compatibility fields (`hostCompatible`, `upgradeAppRequired`, `compatibilityReason`), mark `updatable: false`, and exclude them from update counts and automatic updates.
- **Effective from**: First Agent2API release after `3.7.6` (built-in Skill `1.0.15`).
- **Compatibility & migration**: 100% backward-compatible with all existing task scripts and `.zip` packages; no changes required unless you need to enforce a minimum host version.

### 2026-12 (after `3.6.6`): Interactive CAPTCHA Channel (`permissions.captcha` & `ctx.captcha.solve`)

- **What changed**: Added `permissions.captcha` (default `false`, with per-plugin user toggle `captchaAllowed`) and `await ctx.captcha.solve(options)` in the QuickJS-NG task sandbox, backed by host-managed temporary verification leases (`/api/task-plugins/captcha/poll` & `/complete`) and native verification prompts across desktop, web, and mobile supporting Aliyun V2/V3, Geetest v3, and Alicom4.
- **Effective from**: First Agent2API release after `3.6.6`.
- **Compatibility & migration**: 100% backward-compatible with all existing task scripts and `.zip` packages (defaults to `captcha: false`). Scripts calling `ctx.captcha.solve(...)` require upgrading the Agent2API host to a version that supports `permissions.captcha`.

### After `3.6.2-beta.2`: Unified Third-Party Distribution Support

- **What changed**: Scheduled task plugins (`scheduled_task`) now support `#agent2api-plugin` GitHub topic auto-discovery, direct GitHub `owner/repo` installation (two-step permission preview), and `schemaVersion: 2` custom plugin sources via `*-task-script.zip` release packages.
- **Effective from**: First Agent2API release after `3.6.2-beta.2` and unified community catalog (`community-plugins.json`, `schemaVersion: 2`).
- **Compatibility & migration**: Fully backward-compatible with existing local single-file `.js` and `.zip` task scripts. Existing single-file authors who want community auto-discovery or custom source distribution only need to package a `*-task-script.zip` with matching root `pack.json` (`"category": "scheduled_task"`, `"target": "task-script"`) and publish a formal GitHub Release.
