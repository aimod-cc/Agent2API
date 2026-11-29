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
  "category": "checkin",
  "defaultCron": "15 8 * * *",
  "timeoutSecs": 60,
  "permissions": {
    "domains": ["*"],
    "notify": true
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
- `permissions.notify`: set `true` only if the script calls `ctx.notify(...)`.

## 3. Entrypoints & `ctx` Sandbox API

Export two async functions:
- `export async function onAction(action, ctx)` — triggered when clicking a declared button in `actions`.
- `export async function onSchedule(ctx)` — triggered by Cron or clicking "Run now".

### Available `ctx` Properties
- `ctx.form`: Decrypted form values keyed by field `key`.
- `ctx.task`: `{ id, name, pluginId, cron }`.
- `ctx.http.request({ method, url, headers, body, timeoutMs, followRedirects })`: Returns `{ status, headers, setCookies, body }`.
- `ctx.storage`: Per-task encrypted KV store (`await ctx.storage.get(k)`, `set(k, v)`, `delete(k)`, `keys()`).
- `ctx.notify({ title, body, level })`: Sends notification via host channels.
- `ctx.crypto`: `sha256`, `hmacSha256`, `md5`, `randomBytes`, `base64Encode`, `base64Decode`.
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

## 5. Testing & Packaging

- Single file test: import `script.js` directly in Agent2API → **Scheduled Tasks → Task Plugins → Import script / ZIP**.
- ZIP package layout (`{id}-{version}-task-script.zip`): `script.js` at ZIP root, optional `icon.svg`/`icon.png`/`icon.webp`, optional `pack.json`. Reference packager: `node scripts/pack.mjs` in `Agent2TaskPlugins`.
