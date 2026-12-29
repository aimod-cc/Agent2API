# Installation & Deployment

This page is the complete install-and-operate guide for all three delivery forms: **desktop** (Windows / macOS / Linux), **server** (Windows / Linux, headless) and **Docker**. If you are not sure which one to pick, start with the table below.

Every form is managed from the **browser panel** afterwards (accounts, gateway keys, reports) — the panel shares the gateway's port; the desktop form additionally has an app window.

[简体中文](./install.md) | **English** | [繁體中文](./install.zh-Hant.md) | [日本語](./install.ja.md) | [한국어](./install.ko.md) | [Português (BR)](./install.pt-BR.md)

## Contents

- [Which form to pick](#which-form-to-pick)
- [Desktop (Windows / macOS / Linux)](#desktop-windows--macos--linux)
- [Server (Windows / Linux, headless)](#server-windows--linux-headless)
- [Docker](#docker)
- [Verification and client setup](#verification-and-client-setup)
- [Network access](#network-access)
- [Mobile](#mobile)

## Which form to pick

Releases ship the artifacts below; pick the row that matches your machine:

| Form | Artifact | Interface | Notes |
| --- | --- | --- | --- |
| **Windows desktop** | `Agent2API_<version>_x64-setup.exe` | App window | NSIS installer, installs to `C:\\Program Files\Agent2API` by default, needs administrator approval |
| **macOS desktop** | `Agent2API_<version>_universal.dmg` | App window | Universal binary (Apple Silicon and Intel each built, then merged); macOS 10.15+ |
| **Linux desktop** | `Agent2API_<version>_amd64.deb` or `Agent2API_<version>_amd64.AppImage` | App window | deb installs system-wide (needs webkit2gtk-4.1 / gtk3); the AppImage is a single self-contained file that runs on any distro |
| **Windows server** (no GUI) | `agent2api-server-windows-amd64.zip` | **Browser panel** | Command-line install, registered as a Windows service — see [Server](#server-windows--linux-headless) |
| **Linux server** (no GUI) | `agent2api-server-linux-<arch>.tar.gz` | **Browser panel** | Command-line install, run under systemd; the same package is also the in-container update payload |
| **Docker** | `aimodcc/agent2api:latest` | **Browser panel** | amd64 / arm64 images — see [Docker](#docker) |

> Which one: **you have a desktop** (want the tray, launch-at-login, local login-state import) → the desktop app;
> **the server has no graphical interface** (Windows Server / a Linux box) → the server package;
> **you already run Docker** → the image.
>
> The desktop form needs a graphical session and **cannot be installed on a headless server**.
> The server package links no WebView / GTK at all: one executable plus a `ui/` directory is everything it needs.

## Desktop (Windows / macOS / Linux)

**Desktop apps** (Windows / macOS / Linux) simply launch after installation — **no Node or any other runtime required**; the gateway runs inside the app process and stays in the tray.

1. First launch starts the local gateway (port 3065) inside the app process and opens the main window. If an older version's data directory or data files are found, a dialog walks you through the migration.
2. Click "Add account" on the Accounts page, pick a provider and follow the dialog: sign in or fill in credentials (web login / SMS code / pasted credentials / importing this machine's desktop login state).
3. Set your OpenAI client's `base_url` to `http://127.0.0.1:3065/v1` and put anything in `api_key` (for example `sk-local`; the server does not check it while authentication is disabled).

Closing the window minimizes to the tray by default and the gateway keeps forwarding in the background; to quit for real, right-click the tray icon and choose "Exit".

> **First launch & local network permission on macOS**: the app inside the dmg uses ad-hoc signing without a paid Apple Developer ID certificate or notarization, so Gatekeeper still blocks the first launch — allow it once under "System Settings → Privacy & Security". On macOS 15+, allow the Local Network prompt when connecting to LAN services; because an ad-hoc signature changes on each release, if LAN connections are blocked after upgrading, toggle Agent2API off and back on under "System Settings → Privacy & Security → Local Network".
>
> **Linux desktop notes**: the tray needs `libayatana-appindicator3` (most desktops ship it; install `libayatana-appindicator3-1` if the tray icon does not appear, then restart). An AppImage needs the executable bit before its first run (`chmod +x`; the app sets it automatically when you pick "Open installer"). Updates: deb goes through the system installer (it asks for your password once), while an AppImage is upgraded by replacing the file.
>
> **Desktop differences**: "import desktop login state" for AutoClaw and ChatGLM (智谱清言) is Windows-only (it reads Windows DPAPI ciphertext, so that section is hidden on macOS / Linux); the others (Raccoon / CatPaw / Cline) read plaintext files under `HOME` and work on all three platforms. Tray, launch-at-login, network access and web-panel hosting are supported on macOS / Linux too.

## Server (Windows / Linux, headless)

For **servers without a graphical interface** (Windows Server, Linux boxes, cloud instances). The artifacts are one and the same `agent2api-server` binary: no window, no tray, no WebView / GTK linkage, and no Node or any other runtime at run time. The command only **installs**; everything after that (accounts, keys, reports) happens in the browser panel.

The service runs as a system service: launched at boot, restarted automatically after a crash, no console in the background.

### Windows Server

Download `agent2api-server-windows-amd64.zip`, unpack it and open PowerShell **as administrator**:

```powershell
Expand-Archive agent2api-server-windows-amd64.zip -DestinationPath C:\agent2api-pkg
cd C:\agent2api-pkg
.\install-service.ps1
```

The script installs the program to `C:\Agent2API`, puts data in `C:\ProgramData\Agent2API`, registers a Windows service named `Agent2API` (`LocalSystem`, starts at boot), adds a firewall inbound rule, then starts it.

```powershell
# Custom location and port
.\install-service.ps1 -InstallDir D:\apps\agent2api -DataDir D:\data\agent2api -Port 8080

# Day-to-day management
Get-Service Agent2API
Restart-Service Agent2API
Stop-Service Agent2API

# Uninstall (keeps data); add -Purge to delete program and data together
.\install-service.ps1 -Uninstall
```

**One-click updates**: standard Windows service installations offer “One-click update” under Settings → Updates. After confirmation, the server package is downloaded and independently verified against the official digest. A temporary updater stops the service, waits for file handles to close, backs up and replaces files, and starts it again. The page refreshes after confirming the new service version; accounts, settings and data are preserved.

**Existing installations / manual upgrade**: extract the new server package into a new directory and run `install-service.ps1` once as administrator. It preserves registered install and data paths, ports, environment settings and the service account by default. Only explicit options such as the port override existing values; directory migration is separate. Subsequent upgrades can use the panel.

Only SYSTEM and administrators can write program files. Update work files are under `<install directory>\.service-update`; no persistent service is added. Set `AGENT2API_WINDOWS_UPDATE=0` in the service environment to disable the entry. Custom service accounts, directory links, network paths and external job-managed deployments remain manual without automatic elevation. Replacement failures restore old files; startup failures retain logs and backups without rolling back the database.

> **Two Windows-specific traps that the script already handles**:
> a service process's working directory is `C:\Windows\system32`, not the folder the exe lives in — the UI directory is located from the exe path, so it is unaffected; the data directory is written explicitly into the service's registry entry as `AGENT2API_PROXY_HOME` (without it, data would land under LocalSystem's `C:\Windows\system32\config\systemprofile`, where nobody would ever find it).
> A service has no console, so logs also go to the file `C:\ProgramData\Agent2API\logs\server.log`.

### Linux (systemd)

```bash
tar -xzf agent2api-server-linux-amd64.tar.gz
cd agent2api-server-linux-amd64      # or whatever the unpacked directory is called
sudo bash install.sh
```

The script runs the service under your **current login account** by default (no dedicated non-login account is created; it picks the invoking `sudo` user, or `root` when run directly as root, and you can pass `sudo bash install.sh --user <username>` to target another existing login account). It installs the program to `/opt/agent2api`, puts data in `/var/lib/agent2api`, writes config to `/etc/agent2api/agent2api.env`, and installs the systemd unit with `enable + start`.

Write access is restricted to the data directory and that user's home directory (the program directory, system paths, and other users' homes remain read-only). This enables **remote client account switching, remote client configuration, MCP/Skill installation, and direct usage collection** out of the box. For fully isolated deployments, use Docker instead.

```bash
# Upgrade (keeps data and config; old binary is backed up as .bak; legacy isolated installs auto-migrate to your login account)
sudo bash install.sh --upgrade

# Uninstall (keeps data); add --purge to delete data and config (never deletes personal login users)
sudo bash install.sh --uninstall

# Day-to-day management
systemctl status agent2api
systemctl restart agent2api
journalctl -u agent2api -f
```

Launch at boot, automatic restart after a crash (`Restart=always`) and graceful shutdown on SIGTERM (it waits for in-flight requests, so long-lived SSE connections are not cut off) are all preconfigured. After editing `/etc/agent2api/agent2api.env`, run `systemctl restart agent2api` to apply it.

> **systemd one-click updates**: standard installations include a restricted update helper. Click “One-click update” and confirm to download, independently verify official checksums, back up and replace files, restart and confirm the new service. The service account, accounts, and settings are preserved, and program files stay root-owned.
>
> Legacy installations using the isolated `agent2api` account can still use one-click updates; to migrate automatically to your current login account and unlock remote client features, download a new server package and run `sudo bash install.sh --upgrade` once from the extracted directory (all accounts and settings are preserved). Unmanaged custom service accounts or paths are not overwritten; keep using your existing deployment procedure. Set `AGENT2API_SYSTEMD_UPDATE=0` to hide the panel entry, or disable `agent2api-updater.socket` to disable the helper. `AGENT2API_SELF_UPDATE` remains Docker-only; do not enable it on bare metal.
>
> The helper uses a local socket, not a network port. Release policies and checksums come only from the official website. Set `HTTPS_PROXY` in `/etc/agent2api/updater.env` if independent verification needs a proxy. Replacement failures restore the old files. If the new service cannot be confirmed ready, recovery files remain in `/opt/agent2api/.before-update-*` and failure is reported; the database is never rolled back automatically.

### After installing

Both platforms are the same — open a browser:

```
http://<server-ip>:3065/
```

1. The first visit walks you through **registering the admin account** (it can also be preset with an environment variable, see below)
2. Once logged in, create an API key on the "Gateway Keys" page
3. Point your client's `base_url` at `http://<server-ip>:3065/v1` and use the key you just created as `api_key`

> ⚠️ **`/v1/*` refuses service until a key exists** (fail-closed). That is deliberate: the server form binds `0.0.0.0`, and exposing upstream quota to the whole network without a key is not acceptable.

### Unattended deployment

Both the administrator and the gateway key can be preset with environment variables, skipping the manual browser steps:

| Variable | Description |
| --- | --- |
| `AGENT2API_ADMIN_USER` + `AGENT2API_ADMIN_PASSWORD` | Preset the administrator (password in plain text, converted to bcrypt at startup); `AGENT2API_ADMIN_PASSWORD_HASH` takes a ready-made hash instead |
| `AGENT2API_PROXY_API_KEY` | Preset one gateway key, skipping "create the first one in the panel" |
| `AGENT2API_PROXY_HOME` | Data directory |
| `AGENT2API_HOST` / `AGENT2API_PROXY_PORT` | Listen address (default `0.0.0.0`) / port (default `3065`) |
| `AGENT2API_TLS_CERT` / `AGENT2API_TLS_KEY` | Paths to the PEM certificate chain and unencrypted private key. Set both to serve the gateway and panel over HTTPS on their existing ports. Leave both empty for HTTP. A missing half or a load error prevents startup. |
| `AGENT2API_TRUSTED_PROXIES` | Comma-separated trusted reverse-proxy IP/CIDR allowlist (e.g. `127.0.0.1/32,10.0.0.0/8`). Empty by default (forwarding headers are ignored); when the direct peer matches, the client IP is resolved right-to-left from `X-Forwarded-For` |
| `AGENT2API_IP_WHITELIST` | Read-only global IP whitelist rules (comma-separated IP/CIDR, e.g. `10.0.0.0/8,203.0.113.5`). Merged with database rules and shown as read-only in the panel |
| `AGENT2API_IP_WHITELIST_DISABLE` | Set to `1` / `true` / `on` to temporarily bypass the global IP whitelist (emergency recovery only; remove and restart after fixing rules) |
| `AGENT2API_PANEL_ENTRY` | Enforce a custom panel login safe entry path (6–64 chars of letters, digits, `-`, `_`, e.g. `my-panel-8a3f`). Requests outside `/<entry>` get 404; shown as read-only in the panel |
| `AGENT2API_PANEL_ENTRY_DISABLE` | Set to `1` / `true` / `on` to temporarily bypass the login safe entry (emergency recovery if forgotten; remove and restart afterward) |
| `AGENT2API_ALLOW_API_KEY_MANAGEMENT` | Override whether unrestricted API keys may access standard management endpoints when admin login is enabled (`1`/`true`/`0`/`false`). Follows panel settings (default off) when unset; high-risk security endpoints always require an admin session |
| `AGENT2API_GATEWAY_MAX_BODY_BYTES` | Maximum inference request body size in bytes (positive integer, unlimited by default). Larger requests return HTTP 413. |
| `AGENT2API_PANEL_PORT` | Split the panel onto its own port: the management plane listens there and the main port only serves `/v1/*` |
| `AGENT2API_ALLOW_NO_KEY` | Set to `1` to turn fail-closed off (private networks only) |
| `AGENT2API_LOG_FILE` | Log file path, default `{data directory}/logs/server.log` |
| `AGENT2API_VERBOSE` | Set to `1` for debug logging |
| `AGENT2API_BUN_PATH` | Absolute path to a local Bun executable (1.2.0+) for third-party script plugins; takes precedence over UI settings |
| `AGENT2API_AGY_MAX_POOLED_PROCS` | Upper bound of the Antigravity `agy acp` idle process pool (default `4`, range 0–64; `0` closes idle processes immediately after use) |
| `AGENT2API_AGY_IDLE_TTL_SECS` | Idle timeout before reclaiming Antigravity `agy acp` processes (seconds, default `180`, range 10–3600) |
| `AGENT2API_SAFEGUARDS_ENABLED` | Enable server-side safeguards for Claude Code Auto mode: default `0` (off), set `1` to enable (settings saved in Settings → Gateway → Claude Code Auto Mode Safeguards take precedence over env vars) |
| `AGENT2API_SAFEGUARDS_CLASSIFIER_MODEL` | Classifier model for Claude Code Auto mode safeguards (any enabled model, alias, or route group in the gateway; a lightweight model is recommended; panel settings take precedence) |
| `AGENT2API_SAFEGUARDS_TIMEOUT_SECS` | Per-review timeout for Claude Code Auto mode safeguards (seconds, default `20`, range 5–120; panel settings take precedence) |

**HTTPS**

- The same port now accepts only HTTPS. Plain HTTP connections close without a redirect. Change `http://` to `https://` in browser bookmarks, AI clients and the mobile app. For local agents using `https://127.0.0.1`, the client must trust the certificate and the certificate must cover that IP.
- The server checks both files every 30 seconds. On Unix, send `SIGHUP` for an immediate check. Only a matching pair takes effect on new connections. Failed reloads keep the previous certificate and retry without interrupting existing connections. In Docker, mount the entire certificate directory read-only (e.g. `./certs:/tls:ro`) so the container sees files replaced during renewal.
- On Linux, `install.sh` runs the systemd service as the current login user by default. If that account cannot read Certbot’s `/etc/letsencrypt/live` or `archive` directories, deploy the chain and key after each renewal to a dedicated directory the service can read, such as `/etc/agent2api/tls`. Restrict read access to the key. Only HTTPS mode handles `SIGHUP`. In HTTP mode the signal terminates the process by default.

On Linux put them in `/etc/agent2api/agent2api.env`; on Windows edit the service registry key `HKLM\SYSTEM\CurrentControlSet\Services\Agent2API\Environment` (`install-service.ps1` writes the basic settings and preserves existing configuration on reruns, changing only settings explicitly supplied as parameters).

> **Accounts cannot be preset**: they need a QR scan / SMS code / pasted credentials, which the upstream protocols decide, so there is no way around it. For bulk deployment, copy a fully configured **data directory** over (the SQLite database and `account.key` live side by side), and the accounts move with it.

**Trae response completeness check (desktop / server / Docker)**: enabled by default. Only when investigating compatibility false positives, set `AGENT2API_TRAE_NO_REQUIRE_TERMINAL=1` in the gateway process environment (`true`, `yes` and `on` are also accepted), then restart the gateway so the plugin inherits the new environment. Disabling it may once again accept partial replies without an upstream completion signal as successful; remove the variable and restart to restore the check. This switch requires the provider plugin package containing this fix.

## Docker

Image tags: `latest` follows the latest stable release, while `beta` follows the latest beta prerelease. Use a full version such as `3.3.0-beta.3` to pin a version. To use beta, replace `aimodcc/agent2api:latest` with `aimodcc/agent2api:beta` in the command or Compose configuration below; update with `docker compose pull && docker compose up -d`. Beta releases never move `latest`, and manual development builds only update `dev`. The same image is also published to the GitHub Container Registry: replace the image name with `ghcr.io/aimod-cc/agent2api` (the tag rules are identical).

```bash
docker run -d --name agent2api --restart unless-stopped \
  -p 3065:3065 -v ./data:/data \
  aimodcc/agent2api:latest
```

Open `http://<host>:3065` in a browser — the first visit walks you through **registering the admin account**; log in and create an API key in the "Gateway Keys" page for your clients — `http://<host>:3065/v1` is the OpenAI-compatible endpoint (it refuses to forward until the first key exists). All state (SQLite database / config / logs) lives in the `./data` volume.

Compose users (images are published for amd64 and arm64):

```yaml
services:
  agent2api:
    image: aimodcc/agent2api:latest
    container_name: agent2api
    restart: unless-stopped
    ports:
      - "3065:3065"
    volumes:
      - ./data:/data
```

Environment variables (all optional):

| Variable | Description |
| --- | --- |
| `AGENT2API_ADMIN_USER` + `AGENT2API_ADMIN_PASSWORD` | Preset the admin account & password (password in plain text, hashed automatically at startup). Leave unset to register in the panel |
| `AGENT2API_PANEL_PORT` | Serve the panel (UI + `/api/*`) on its own port; map only the main port publicly to keep the management plane internal (bind the panel port as `127.0.0.1:3066:3066`) |
| `AGENT2API_HOST` / `AGENT2API_PROXY_PORT` | Listen address (default `0.0.0.0`) / port (default `3065`) |
| `AGENT2API_TLS_CERT` / `AGENT2API_TLS_KEY` | Paths to the PEM certificate chain and unencrypted private key. Set both to serve the gateway and panel over HTTPS on their existing ports. Leave both empty for HTTP. A missing half or a load error prevents startup. |
| `AGENT2API_TRUSTED_PROXIES` | Comma-separated trusted reverse-proxy IP/CIDR allowlist (e.g. Docker default bridge `172.17.0.1/32` or internal subnet `172.16.0.0/12`). Empty by default (forwarding headers are ignored); when the direct peer matches, the client IP is resolved right-to-left from `X-Forwarded-For`. Required behind Nginx or other reverse proxies so login brute-force protection does not ban the shared bridge IP |
| `AGENT2API_IP_WHITELIST` | Read-only global IP whitelist rules (comma-separated IP/CIDR, e.g. `10.0.0.0/8,203.0.113.5`). Merged with database rules and shown as read-only in the panel |
| `AGENT2API_IP_WHITELIST_DISABLE` | Set to `1` / `true` / `on` to temporarily bypass the global IP whitelist (emergency recovery only; remove and restart after fixing rules) |
| `AGENT2API_PANEL_ENTRY` | Enforce a custom panel login safe entry path (6–64 chars of letters, digits, `-`, `_`, e.g. `my-panel-8a3f`). Requests outside `/<entry>` get 404; shown as read-only in the panel |
| `AGENT2API_PANEL_ENTRY_DISABLE` | Set to `1` / `true` / `on` to temporarily bypass the login safe entry (emergency recovery if forgotten; remove and restart afterward) |
| `AGENT2API_ALLOW_API_KEY_MANAGEMENT` | Override whether unrestricted API keys may access standard management endpoints when admin login is enabled (`1`/`true`/`0`/`false`). Follows panel settings (default off) when unset; high-risk security endpoints always require an admin session |
| `AGENT2API_GATEWAY_MAX_BODY_BYTES` | Maximum inference request body size in bytes (positive integer, unlimited by default). Larger requests return HTTP 413. |
| `AGENT2API_ALLOW_NO_KEY` | Set to `1` to serve `/v1` without any key — private networks only |
| `AGENT2API_CAPTCHA_ENABLED` | Login-page human verification widget: `1` enabled (default), `0` disabled |
| `TZ` | Container process time zone (default `Asia/Shanghai`). Daily report / request-log day boundaries, account warm-up, credit daily report, key usage & limiter windows and log retention all follow it. Outside China set it explicitly (e.g. `UTC`); changing it shifts all those day boundaries |
| `AGENT2API_SELF_UPDATE` | In-container update entry: `1` enabled by default (the panel offers "Download and update"); set `0` to upgrade manually only |
| `AGENT2API_IMAGE_CACHE_MB` | Upper bound of the in-memory download cache for generated images (MiB, default `128`, range 8–4096). Invalid or out-of-range values fall back to the default |
| `AGENT2API_IMAGE_COMPRESS_CACHE_MB` | Upper bound of the in-memory cache for compressed session images (MiB, default `128`, range 8–4096, same rules) |
| `AGENT2API_AGY_MAX_POOLED_PROCS` | Upper bound of the Antigravity `agy acp` idle process pool (default `4`, range 0–64; `0` closes idle processes immediately after use) |
| `AGENT2API_AGY_IDLE_TTL_SECS` | Idle timeout before reclaiming Antigravity `agy acp` processes (seconds, default `180`, range 10–3600) |
| `AGENT2API_SAFEGUARDS_ENABLED` | Enable server-side safeguards for Claude Code Auto mode: default `0` (off), set `1` to enable (settings saved in Settings → Gateway → Claude Code Auto Mode Safeguards take precedence over env vars) |
| `AGENT2API_SAFEGUARDS_CLASSIFIER_MODEL` | Classifier model for Claude Code Auto mode safeguards (any enabled model, alias, or route group in the gateway; a lightweight model is recommended; panel settings take precedence) |
| `AGENT2API_SAFEGUARDS_TIMEOUT_SECS` | Per-review timeout for Claude Code Auto mode safeguards (seconds, default `20`, range 5–120; panel settings take precedence) |

Software and plugin updates check versions and download packages only through the [Agent2API website](https://agent2api.dev/downloads). Custom update sources and GitHub accelerators are no longer supported, and no GitHub token is required. Select an outbound proxy for website access in Update settings.

Build from source: clone the repo and run `docker compose up -d --build` (the image contains only the gateway and the panel, no Rust toolchain).

### Memory usage

The gateway in the image (Linux targets) ships with the jemalloc allocator built in. Over long uptimes and under concurrent multi-account forwarding it fragments far less than the system allocator, so RSS no longer creeps upward — the single most common way a small machine gets dragged down or OOM-killed.

On small machines, cap the container's memory: when it goes over, the kernel kills the process and `restart: unless-stopped` brings it back, which shows up as one restart instead of taking the host (or other services on it) down.

```bash
# docker run
docker run -d --name agent2api --restart unless-stopped --memory=1g \
  -p 3065:3065 -v ./data:/data \
  aimodcc/agent2api:latest
```

For compose, add `mem_limit: 1g` to the service (a commented example is in `docker-compose.yml`); on swarm or `docker compose --compatibility`, use `deploy.resources.limits.memory`. Treat 1g as a starting point and tune it to your concurrency.

Both in-memory image caches can be shrunk with environment variables (128 MiB each by default): `AGENT2API_IMAGE_CACHE_MB` (download cache for generated images) and `AGENT2API_IMAGE_COMPRESS_CACHE_MB` (cache of compressed session images). Invalid or out-of-range values fall back to the default and never prevent startup.

glibc allocator tuning such as `MALLOC_ARENA_MAX=2` only matters for builds **without** jemalloc (older images, a self-compiled server, desktop); this image no longer needs it.

**Web panel capability notes** (these stem from having no local desktop client): web login (WorkBuddy / Qoder / Cline), SMS codes and pasted credentials work fully; web logins that need a callback on this machine (AutoClaw / CatPaw / Accio / CodeArts / Trae) and "import desktop login state" are unavailable — use pasted credentials instead. A desktop app with "expose the web management panel" turned on shows the same differences in a browser: one interface, one set of rules.

### In-container updates (optional)

The panel's Software update page can download and apply updates inside the container. It obtains `agent2api-server-linux-<arch>.tar.gz` from the official website, verifies the SHA-256 published there, replaces the executable and `ui/`, then exits gracefully so the restart policy brings the same container back up. This is controlled by `AGENT2API_SELF_UPDATE` (`1` in the Dockerfile); set it to `0` for manual upgrades only.

The same `agent2api-server-linux-<arch>.tar.gz` is also the installer package for the [Linux server](#linux-systemd): its `agent2api-server` and `ui/` entries are exactly what the update chain reads by name, and it additionally ships `install.sh` / `agent2api.service` / `agent2api.env.example`. The update chain only reads the first two (the rest are discarded — see `selfupdate::extract_bundle`), so one artifact serves both purposes: unpack and replace inside a container, unpack and run `install.sh` on a bare-metal host.

Be aware of the trade-off: after an in-container update the image tag and the version actually running **drift apart** (`docker inspect` still reports the old tag), and `docker compose pull && up -d` rebuilds the container back to the version baked into the image. If you want pinned versions, leave this entry point off.

## Verification and client setup

Once the gateway is up, use curl to confirm connectivity (put any name that actually exists in `GET /v1/models` into `model`):

```bash
curl http://127.0.0.1:3065/health
curl http://127.0.0.1:3065/v1/models

curl http://127.0.0.1:3065/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"Hello"}],"stream":true}'
```

Client example (Python SDK):

```python
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:3065/v1", api_key="sk-local")
resp = client.chat.completions.create(
    model="deepseek-v4.1-flash",     # whichever provider owns it — see GET /v1/models
    messages=[{"role": "user", "content": "Hello"}],
)
print(resp.choices[0].message.content)
```

**Pages running in a browser** (a self-built web UI, …) that call this endpoint with `fetch` hit a cross-origin preflight rejection — the gateway does **not** answer CORS by default, so the preflight lands on the API-key check and gets a 401. Two ways out: ① turn on "Security → Gateway CORS" in Settings (origin `*`; with `*` any web page could drive your local gateway, so set a "Gateway Key" too); ② make the page same-origin — serve it from a small local static server that reverse-proxies `/v1` to `127.0.0.1:3065`.

<a id="lan-access"></a>

## Network access

The desktop app listens only on `127.0.0.1` by default. Under "Settings → Gateway → Network access", enable "Allow other devices to access the gateway" to listen on all IPv4 interfaces (`0.0.0.0`). **This does not restrict access to the LAN or automatically expose the gateway to the internet**; actual reachability depends on routing, port forwarding, and firewall settings. The UI displays separate API and web management addresses for this machine. Use an address reachable from the connecting device; the displayed address does not guarantee public internet access. A panel administrator must be registered first. Management endpoints require an admin session or gateway key; API calls require an enabled gateway key, with a default key created automatically if needed. The web management panel is off by default. Either switch requires an app restart.

Desktop packages include the web panel's `ui/` resources. Enabling "Also expose the web management panel" lets devices that can reach the gateway open the panel in a browser and sign in. Its access scope is the same as the gateway's. Disabling it only stops serving the web UI; API forwarding and local desktop management remain available. **The desktop window uses its own local session and does not require a separate web sign-in**; browser access requires an administrator account.

### Reverse proxy (Nginx)

When exposing the panel or gateway behind Nginx, increasing `proxy_read_timeout` alone is not enough:

- **Disable buffering and gzip for `/api/panel/events`**: the server sends a heartbeat every 15 seconds and sets `X-Accel-Buffering: no` plus `Cache-Control: no-cache, no-store, no-transform`, but if Nginx has `gzip on` (or an upstream CDN/proxy buffers or compresses responses), small SSE chunks can still be held in the buffer until the frontend times out and reconnects.
- **Forward `/health` as-is**: the web panel periodically checks `/health` for its JSON status payload. If a proxy blocks, rewrites, or omits `/health`, the top banner will repeatedly report that the server is disconnected. In split-port deployments (`AGENT2API_PANEL_PORT`), the panel port also serves `/health` (versions `3.6.3` and earlier did not mount `/health` on the panel port, so older deployments must proxy `location = /health` to the gateway port).
- **Preserve real client IPs (required behind a reverse proxy)**: by default, the gateway uses only the direct TCP peer address and ignores `X-Forwarded-For` / `X-Real-IP` to prevent header spoofing. Meanwhile, panel brute-force auto-ban is enabled by default and only exempts loopback (`127.0.0.1` / `::1`). In a **Docker bridge network + Nginx** setup without a trusted-proxy allowlist, every visitor appears to come from the bridge gateway IP (such as `172.17.0.1`), so repeated login failures will ban that bridge IP and lock out all proxied users including the administrator. Set `AGENT2API_TRUSTED_PROXIES` on the gateway process (e.g. `127.0.0.1/32` on the same host, `172.17.0.1/32` for Docker's default bridge, or your actual proxy IP/CIDR for custom container networks; multi-hop chains are stripped right-to-left across trusted entries, and `X-Real-IP` is intentionally not used alone), and make sure Nginx forwards `X-Forwarded-For`. Add only proxy addresses you control; never use `0.0.0.0/0`.

Reference configuration:

```nginx
location / {
    proxy_pass http://127.0.0.1:3065;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $http_connection;
    proxy_read_timeout 3600s;
    proxy_send_timeout 3600s;
}

# Panel SSE stream: disable buffering and gzip so heartbeats flush immediately
location = /api/panel/events {
    proxy_pass http://127.0.0.1:3065;
    proxy_http_version 1.1;
    proxy_set_header Connection "";
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_buffering off;
    proxy_cache off;
    gzip off;
    proxy_read_timeout 3600s;
    proxy_send_timeout 3600s;
}
```

> If another CDN, WAF, or reverse proxy sits in front of Nginx, disable response buffering and compression for `/api/panel/events` (and `/v1/` streaming endpoints) there as well.
>
> **How to recover if the Docker bridge IP is already banned?**
>
> 1. **Recommended (no database edit needed)**: add `AGENT2API_TRUSTED_PROXIES` to the container (e.g. `172.17.0.1/32`), confirm Nginx forwards `X-Forwarded-For`, and restart the container. The gateway will then see your real client IP so you can sign in immediately and unban the old bridge IP under Settings → Security → IP Blacklist & Brute-Force Protection.
> 2. **Emergency blacklist clear**: IP bans are persisted in the `kv` table of `agent2api.db` under key `panelIpBlacklist`, so a plain restart does not clear them. If you cannot update the reverse proxy right away, stop the container/service, delete that key, and start it again (accounts, gateway keys, and logs are untouched):
>
>    ```bash
>    docker compose stop
>    sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelIpBlacklist';"
>    docker compose start
>    ```
>
>    Configure `AGENT2API_TRUSTED_PROXIES` promptly afterward so the bridge IP is not banned again.
>
> **How to recover if locked out by the global IP whitelist?**
>
> 1. **Recommended (temporary bypass)**: set `AGENT2API_IP_WHITELIST_DISABLE=1` on the service or container and restart to temporarily skip whitelist checks. Sign in and fix or disable the whitelist under Settings → Security → Global IP Whitelist, then remove the variable and restart again.
> 2. **Clear from database**: the whitelist is persisted in the `kv` table of `agent2api.db` under key `panelIpWhitelist`. Stop the service/container, run `sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelIpWhitelist';"`, and start it again (accounts, gateway keys, and logs are untouched).
>
> **How to recover if you forget the login safe entry path?**
>
> 1. **Recommended (temporary bypass)**: set `AGENT2API_PANEL_ENTRY_DISABLE=1` on the service or container and restart to temporarily bypass the safe entry check. Sign in and inspect, update, or disable it under Settings → Security → Panel Safe Entry, then remove the variable and restart again.
> 2. **Clear from database**: the safe entry is persisted in the `kv` table of `agent2api.db` under key `panelSafeEntry`. Stop the service/container, run `sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelSafeEntry';"`, and start it again (accounts, gateway keys, and logs are untouched).

## Mobile

There are three forms — pick what you need:

| Form | How to install | Good for |
| --- | --- | --- |
| **Browser / PWA** | Open `/m` in a phone browser; optionally "Add to Home Screen" | Quick look, nothing to install, the easiest option on iPhone |
| **Android APK** | Install `Agent2API-<version>.apk` from [Downloads](https://agent2api.dev/downloads) or Release | Home-screen icon, full screen, multiple servers |
| **iOS IPA** | Install `Agent2API-<version>.ipa` from [Downloads](https://agent2api.dev/downloads) or Release (unsigned — you re-sign it) | Home-screen icon, full screen |

All three run the same UI code. The difference is who serves the page: the PWA is served by the gateway (so "also expose the web management panel" must be on), while the APK / IPA ship the UI inside the package (so they can start the UI offline and do not need that switch).

### Prerequisites (by form)

**Desktop (Windows / macOS / Linux)**: enable network access first. Browser / PWA use also requires the web management panel.

1. "Settings → Gateway → Network access → Allow other devices to access the gateway" — lets other devices connect, subject to network and firewall settings. Register a panel administrator first; a default gateway key is created automatically if no enabled key exists.
2. "Settings → Gateway → Network access → also expose the web management panel" — serves the `ui/` static folder. **Required for the browser / PWA form** (`/m` is served by the gateway, so it returns 404 while this switch is off). **The APK / IPA do not need it** (the UI is inside the package), but they still need switch 1 — otherwise the gateway only listens on `127.0.0.1` and the phone cannot reach it.

Both require a restart to take effect.

**Server / Docker**: no extra switches — both forms already listen on all adapters and serve `ui/` by default (`AGENT2API_UI_DIR=/app/ui` is hard-coded in the Dockerfile). You only need the container's or service's port to be reachable from the LAN. If you manually set `AGENT2API_HOST=127.0.0.1`, change it to `0.0.0.0`; if `AGENT2API_UI_DIR` points to a missing directory the panel returns 404 while the API keeps working.

### Open it on the phone (browser / PWA)

`http://<LAN IP of the machine running the gateway>:3065/m`

On desktop, that is the address shown in the settings pane above (for example `192.168.1.23`) — replace the trailing `/v1` with `/m`. For Docker / server use the host machine's LAN IP and the mapped port.

The first visit redirects to the login page; sign in with the panel administrator and it returns you to the mobile UI automatically. If no administrator exists yet, the login page asks you to create one.

### Install the APK (Android)

On first launch you get a "Servers" screen. Three steps:

1. Tap "Add" and enter the gateway's `IP or domain:port` (e.g. `192.168.1.23:3065`). The scheme may be `http://` or `https://` (http is assumed if omitted); without a port, http gets 3065 and https uses the standard 443;
2. Tap "Connect & save" — it probes the gateway first, so a wrong address or a gateway without network access is reported right there;
3. A login page appears. Enter this gateway's administrator account and password (if none exists yet, it becomes "Create admin account").

**Multiple servers**: tap "Add" again. Each server keeps its own sign-in — switching over does not require signing in again, and neither does switching back. The entry point is "Settings → Servers"; tap a row to switch to it. **The login page also has a "Switch server" link**, so after signing out (or being signed out) you don't have to log in first just to reach that list.

**Known limitations of the APK**:

- Without a scheme it uses a cleartext `http://` LAN address. The risk is "sniffable on the same LAN"; the gateway itself still requires administrator login. To remove it, give the gateway TLS (native HTTPS, a reverse proxy or a tunnel) and enter an `https://` address — the scheme is preserved as typed, and an invalid certificate makes the probe fail immediately.
- The UI follows the APK version, not the gateway. If a gateway upgrade adds new screens, you need a newer APK to see them; pure data changes are unaffected.

### Install the IPA (iOS)

`Agent2API-<version>.ipa` in the Release is **unsigned by default** — Apple does not let developers hand out installable apps freely, so an unsigned package has to be re-signed once with your own Apple ID. Three routes:

| Route | Requires | Validity |
| --- | --- | --- |
| **AltStore / SideStore / Sideloadly** | A computer (first time) + a free Apple ID | 7 days, re-sign afterwards |
| **Apple Developer Program** | $99/year, your own certificate and provisioning profile | 1 year |
| **App Store / TestFlight** | $99/year + review | Long term |

To sideload: drop the `.ipa` into AltStore (or SideStore), re-sign with your Apple ID, install. Free accounts are capped at 3 apps at a time and must be re-signed every 7 days.

**If you only want to check the gateway from an iPhone, just open `/m` in Safari and "Add to Home Screen"** — no IPA needed. It looks nearly identical to a native app and saves you the re-signing chore.

**Known limitations of the IPA**:

- **In-app updates link to download**: iOS does not allow an app to download and install executable code directly, so checking for updates in settings offers a "Download IPA" button (fetching the `.ipa` from the official CDN for re-signing with AltStore / SideStore or your own certificate) and a link to the official downloads page, instead of installing in-place like Android does. The PWA form updates through the Service Worker — just refresh.
- Cleartext `http://` gateways: `Info.plist` already relaxes ATS and declares the local-network usage. The first connection triggers an "allow local network" prompt — you must accept it, otherwise every request fails with no visible explanation.
- Everything else matches the APK: the UI follows the package version, and http is the default scheme.

### Add to home screen (browser / PWA)

Optional — gives you full screen with no address bar. The mobile UI offers the entry point under "Settings → Install as app":

- **Android / Chrome**: tap "Add to Home Screen" in settings (opens the system install dialog); or use the menu → "Add to Home screen" / "Install app"
- **iOS / Safari**: Safari has no install API, so the settings page spells out the steps — Share → "Add to Home Screen"

Opening it from the home screen icon lands directly on the mobile home page. When already running in a standalone window, the settings page shows "Installed".

When a new version is available, a "Restart & update" bar floats at the bottom: after a gateway upgrade the new UI is already downloaded, and one tap switches to it (ignoring it is fine too — it takes effect on the next open).

> **Why no store package**: the mobile UI always talks to a gateway running on **another machine** (the gateway needs to read that machine's client logins and write its config files — it cannot run on a phone). It is fundamentally "remote access to an HTTP service", and the browser is the right carrier: same-origin auth, no install, and it upgrades together with the gateway. The PWA form adds full screen and a home-screen icon, so it feels like a native app; the APK / IPA package that same UI to get a standalone icon and an offline shell.
>
> **Service Worker (offline shell) only works over `https` or `localhost`**: LAN access uses `http://<IP>`, where browsers do not provide SW, so the mobile UI will not open while offline. That is a browser security restriction, not a missing feature — in normal use the gateway is online, so it does not matter.

### What it can and cannot do

| Can | Cannot (use the desktop app) |
| --- | --- |
| Reports, account status, balances, request logs, runtime logs | Add accounts (QR / paste token / import client login) |
| Enable/disable accounts, refresh credentials, delete accounts | Edit an account's credentials, proxy or rate-limit rules |
| One-tap check-in, view check-in history | Claim onboarding rewards and plans one by one |
| Enable/disable models, filter by provider | Edit model mappings, reasoning levels, capability flags |
| Copy gateway keys, enable/disable keys | Create keys, set provider/model allowlists |
| Add, edit and delete manual HTTP / SOCKS5 proxies; sync EasyClash endpoints; enable/disable and test connectivity | — (proxy subscriptions and the built-in kernel have been discontinued) |
| Enable/disable scheduled tasks, change intervals | Change port, routing, retry, timeouts, data retention |
| Assistant quick queries (balances / duplicate models / today's usage / rate-limited accounts) | Free-form assistant chat and tool calling |
| View Agent takeover status, restore | Rewrite client configs (a phone cannot read local files) |

The desktop sidebar has an "Open on phone" entry at the bottom that leads to the same page.
