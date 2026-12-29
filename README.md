<div align="center">

<a href="https://github.com/aimod-cc/Agent2API">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/hero-en-dark.svg" />
    <img src="./assets/readme/hero-en-light.svg" width="100%" alt="Agent2API — Local AI Routing Gateway & Agent Client Takeover" />
  </picture>
</a>

<br />

<a href="#-quick-start">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/entry-desktop-en-dark.svg" />
    <img src="./assets/readme/entry-desktop-en-light.svg" width="32.5%" alt="Desktop App" />
  </picture>
</a>
<a href="#-quick-start">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/entry-server-en-dark.svg" />
    <img src="./assets/readme/entry-server-en-light.svg" width="32.5%" alt="Server & Docker" />
  </picture>
</a>
<a href="https://agent2api.dev/docs">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/entry-plugins-en-dark.svg" />
    <img src="./assets/readme/entry-plugins-en-light.svg" width="32.5%" alt="Plugins & Docs" />
  </picture>
</a>

<br /><br />

[![license](https://img.shields.io/badge/license-AGPL--3.0-007AFF?style=flat-square)](./LICENSE)
[![release](https://img.shields.io/github/v/release/aimod-cc/Agent2API?include_prereleases&style=flat-square&color=10B981)](https://github.com/aimod-cc/Agent2API/releases/latest)
[![docker pulls](https://img.shields.io/docker/pulls/aimodcc/agent2api?style=flat-square&color=0891B2)](https://hub.docker.com/r/aimodcc/agent2api)
[![stars](https://img.shields.io/github/stars/aimod-cc/Agent2API?style=flat-square&color=F59E0B)](https://github.com/aimod-cc/Agent2API/stargazers)
[![website](https://img.shields.io/badge/website-agent2api.dev-8B5CF6?style=flat-square)](https://agent2api.dev)

**English** · [简体中文](./docs/README.zh-CN.md) · [繁體中文](./docs/README.zh-Hant.md) · [日本語](./docs/README.ja.md) · [한국어](./docs/README.ko.md) · [Português (BR)](./docs/README.pt-BR.md)

[Core Capabilities](#-core-capabilities) · [Quick Start](#-quick-start) · [Screenshots](#-walkthrough--screenshots) · [Sponsors](#-sponsors) · [Community & Contributors](#-community--contributors) · [Install Guide](./docs/install.en.md) · [Plugin Docs](./docs/plugin-development.md)

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/divider-dark.svg" />
  <img src="./assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## ✨ Core Capabilities

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/pillars-en-dark.svg" />
  <img src="./assets/readme/pillars-en-light.svg" width="100%" alt="Agent2API Six Core Capabilities" />
</picture>

<details>
<summary><strong>View full capability &amp; protocol breakdown</strong></summary>

<br />

- 🔌 **Unified model APIs** — OpenAI Chat / Responses / Images and Anthropic Messages, with a unified model catalog; Raccoon, Loomy, ModelScope, WorkBuddy and Doubao Work supply image generation, while Raccoon, Loomy, ModelScope and WorkBuddy also support reference-image editing. Both are available as AI assistant tools
- 🧭 **AI routing** — model mapping, account priority, load balancing, session affinity and failover in one place
- 🤖 **Agent client takeover** — manage multiple connection profiles for local clients, import existing settings, preview writes and switch between the gateway and custom services
- 🧩 **Plugin extensions** — install and update additional providers, scheduled tasks and usage collectors on demand as standalone plugins, with regions and quota pools kept isolated; sensitive actions such as local credential access or automated tasks require explicit permission
- 🧰 **Web tool emulation** — a built-in gateway adapter layer provides standard-protocol tool calling and result round-trips for supported web models, enabled by default and toggleable on demand
- 🛡️ **Egress proxies** — select proxy-pool exits for accounts and update tasks
- 🔑 **Gateway security** — scoped gateway keys, optional human verification for panel sign-in, and model requests refused by default until a key is configured
- 📊 **Request reports** — request volume, success rate, token usage, cache hit rate and a 365-day heatmap
- ⏰ **Background maintenance** — model catalog refresh, credential maintenance and software update checks; daily check-in runs per provider on that provider's own window (Qoder 10:01, ZCode 19:01, others follow the schedule time), plus a catch-up round that only touches accounts not yet checked in; additional provider-specific tasks are supplied by plugins
- 🖥️ **Three deployment forms** — Windows / macOS / Linux desktop apps, headless Windows / Linux servers and Docker (amd64 / arm64); no Node runtime required, with a six-language interface

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/divider-dark.svg" />
  <img src="./assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 🚀 Quick Start

Three forms — pick the one that matches your setup; **the complete install, upgrade, uninstall and troubleshooting guide is in [Installation & deployment](./docs/install.en.md)**.

| Form | Artifact | Interface | Best for |
| :--- | :--- | :--- | :--- |
| **Desktop** (Windows / macOS / Linux) | `Agent2API_<version>_x64-setup.exe`, `_universal.dmg`, `_amd64.deb`, `_amd64.AppImage` | App window | Daily personal use with tray support |
| **Server** (Windows Server / Linux, headless) | `agent2api-server-windows-amd64.zip`, `agent2api-server-linux-<arch>.tar.gz` | Browser panel | Cloud VMs, routers, auto-start services |
| **Docker** | `aimodcc/agent2api:latest` (amd64 / arm64) | Browser panel | NAS and container deployments |

**Desktop**: add a custom provider and account, create a gateway key, then apply a connection profile on the Agent page or configure your client with `http://127.0.0.1:3065/v1` and that key. Additional provider capabilities require the corresponding plugin.

```bash
# Docker quick run
docker run -d --name agent2api --restart unless-stopped -p 3065:3065 -v ./data:/data aimodcc/agent2api:latest
```

```bash
# Linux server (system service, starts at boot)
tar -xzf agent2api-server-linux-amd64.tar.gz && cd agent2api-server-linux-amd64 && sudo bash install.sh
```

```powershell
# Windows Server (administrator PowerShell)
Expand-Archive agent2api-server-windows-amd64.zip -DestinationPath C:\agent2api-pkg
cd C:\agent2api-pkg; .\install-service.ps1
```

> Whichever form you pick, open the panel afterwards (`http://127.0.0.1:3065/`; use the host IP for the server and Docker forms), register the admin account, then create a key on the "Gateway Keys" page. Connectivity check: `curl http://127.0.0.1:3065/health`. Mobile web access is available at `http://<gateway-ip>:3065/m`, with standalone APK / IPA builds in Releases. Details: [Install & deploy → Mobile](./docs/install.en.md#mobile).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/divider-dark.svg" />
  <img src="./assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 📸 Walkthrough & Screenshots

> All screenshots adapt automatically to GitHub's light/dark theme; full documentation is also built into the app's **Docs** page and on [agent2api.dev/docs](https://agent2api.dev/docs).

### 1. Install Plugins

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./desktop-tauri/ui/assets/docs/en/plugins-catalog-dark.webp" />
  <img src="./desktop-tauri/ui/assets/docs/en/plugins-catalog-light.webp" width="100%" alt="Plugins catalog: browse categories, search providers, and install with one click" />
</picture>

### 2. One-Click Agent Client Setup

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./desktop-tauri/ui/assets/docs/en/clients-agent-dark.webp" />
  <img src="./desktop-tauri/ui/assets/docs/en/clients-agent-light.webp" width="100%" alt="Agent Setup: auto-detect local AI clients, bind Gateway Key, and apply configs with backup" />
</picture>

<details>
<summary><strong>Show 6 more screenshots (Accounts / Models / Routing &amp; Replay / Gateway Keys / Reports)</strong></summary>

<br />

#### Add & Manage Accounts

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./desktop-tauri/ui/assets/docs/en/accounts-add-dark.webp" />
  <img src="./desktop-tauri/ui/assets/docs/en/accounts-add-light.webp" width="100%" alt="Add account: switch between plugin providers, API templates, and custom endpoints" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./desktop-tauri/ui/assets/docs/en/accounts-list-dark.webp" />
  <img src="./desktop-tauri/ui/assets/docs/en/accounts-list-light.webp" width="100%" alt="Accounts management: per-account proxy, rate-limit cooldown, expiry, and balance" />
</picture>

#### Fetch & Configure Models

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./desktop-tauri/ui/assets/docs/en/models-list-dark.webp" />
  <img src="./desktop-tauri/ui/assets/docs/en/models-list-light.webp" width="100%" alt="Model management: filter by provider, refresh catalog, toggle models, and map aliases" />
</picture>

#### Routing Groups & Request Replay

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./desktop-tauri/ui/assets/docs/en/routing-config-dark.webp" />
  <img src="./desktop-tauri/ui/assets/docs/en/routing-config-light.webp" width="100%" alt="Routing configuration: virtual model groups, drag-to-order provider priority, and sticky sessions" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./desktop-tauri/ui/assets/docs/en/routing-replay-dark.webp" />
  <img src="./desktop-tauri/ui/assets/docs/en/routing-replay-light.webp" width="100%" alt="Request Replay: inspect rule matching, 429 failover traces, and final serving accounts" />
</picture>

#### Create Gateway API Keys

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./desktop-tauri/ui/assets/docs/en/keys-create-dark.webp" />
  <img src="./desktop-tauri/ui/assets/docs/en/keys-create-light.webp" width="100%" alt="Gateway API Key configuration: scope allowed providers/models and set usage quotas" />
</picture>

#### Report

Overview: requests / success rate / tokens / top model, with account and provider rankings, usage donuts and a 365-day activity heatmap:

![Report overview: stat cards, top accounts / providers, model and provider usage donuts](./assets/screenshots/report-overview.png)

Trends: 24-hour **cache hit rate** (line) and **token consumption** (area) on twin axes, with a per-day token bar chart below:

![Report trends: dual-axis cache hit rate and token consumption, per-day token bars](./assets/screenshots/report-trends.png)

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/divider-dark.svg" />
  <img src="./assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## ❤️ Sponsors

Thanks to **Beichen API** and **IPWO** for sponsoring this project.

<table>
<tr>
<td width="190" align="center" valign="middle"><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><img src="./desktop-tauri/ui/assets/providers/beichen.png" alt="Beichen API" width="60" /><br /><br /><strong>Beichen API</strong></a></td>
<td valign="middle"><strong>One API for multiple leading model providers.</strong><br />Beichen offers an OpenAI-compatible AI API relay with streaming responses and connection support for long-reasoning models. Select the first card in Agent2API's Add account → API templates, then enter your own API key alongside the prefilled endpoint.<br /><br /><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><strong>Register / Get an API key ↗</strong></a></td>
</tr>
<tr>
<td width="190" align="center" valign="middle"><a href="https://www.ipwo.net/?code=LQW28BAYK"><img src="./desktop-tauri/ui/assets/sponsors/ipwo.png" alt="IPWO" width="136" /><br /><br /><strong>IPWO Residential IPs</strong></a></td>
<td valign="middle"><strong>Rotating, static and unlimited residential proxy plans.</strong><br />IPWO offers residential IPs across multiple regions, with country- and city-level targeting and HTTP(S) / SOCKS5 support. Add the proxy address in Agent2API's Network proxy page for use by accounts and service routes.<br /><br /><a href="https://www.ipwo.net/?code=LQW28BAYK"><strong>Explore plans / Get residential IPs ↗</strong></a></td>
</tr>
</table>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/divider-dark.svg" />
  <img src="./assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 💬 Community & Contributors

| Channel | Link |
| :--- | :--- |
| **QQ Groups** | Group 1: `1127656296` · Group 2: `1130894674` · Group 3: `1108276647` |
| **Telegram** | <https://t.me/+9gM8YPvgRL02NGRl> |
| **Feedback & PRs** | [Issues](https://github.com/aimod-cc/Agent2API/issues) · [PR Guide](./.agents/skills/pr-guide/SKILL.md) (target `main`) |
| **Donate & Business** | [Buy the author a coffee](./docs/SPONSOR.md) (voluntary) · [541675139@qq.com](mailto:541675139@qq.com) |

<div align="center">

<br />

**Thanks to everyone who contributes (28 contributors)**

<br />

<a href="https://github.com/aimod-cc" title="aimod-cc · 695 commits"><img src="https://avatars.githubusercontent.com/u/57995614?v=4" width="44" height="44" alt="aimod-cc" /></a>&nbsp;<a href="https://github.com/shadyrispy" title="shadyrispy · 53 commits"><img src="https://avatars.githubusercontent.com/u/144605632?v=4" width="44" height="44" alt="shadyrispy" /></a>&nbsp;<a href="https://github.com/noobxiaomeng" title="noobxiaomeng · 46 commits"><img src="https://avatars.githubusercontent.com/u/162561395?v=4" width="44" height="44" alt="noobxiaomeng" /></a>&nbsp;<a href="https://github.com/coulsontl" title="coulsontl · 19 commits"><img src="https://avatars.githubusercontent.com/u/149155411?v=4" width="44" height="44" alt="coulsontl" /></a>&nbsp;<a href="https://github.com/Agent2Bot" title="Agent2Bot · 19 commits"><img src="https://avatars.githubusercontent.com/u/256854488?v=4" width="44" height="44" alt="Agent2Bot" /></a>&nbsp;<a href="https://github.com/xb0or" title="xb0or · 9 commits"><img src="https://avatars.githubusercontent.com/u/57210034?v=4" width="44" height="44" alt="xb0or" /></a>&nbsp;<a href="https://github.com/Alexander4731" title="Alexander4731 · 7 commits"><img src="https://avatars.githubusercontent.com/u/50546208?v=4" width="44" height="44" alt="Alexander4731" /></a>&nbsp;<a href="https://github.com/Rat0323" title="Rat0323 · 6 commits"><img src="https://avatars.githubusercontent.com/u/261020116?v=4" width="44" height="44" alt="Rat0323" /></a>&nbsp;<a href="https://github.com/mvanhorn" title="mvanhorn · 5 commits"><img src="https://avatars.githubusercontent.com/u/455140?v=4" width="44" height="44" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/mojie126" title="mojie126 · 4 commits"><img src="https://avatars.githubusercontent.com/u/7426101?v=4" width="44" height="44" alt="mojie126" /></a><br /><a href="https://github.com/Tyron-G" title="Tyron-G · 3 commits"><img src="https://avatars.githubusercontent.com/u/215849201?v=4" width="44" height="44" alt="Tyron-G" /></a>&nbsp;<a href="https://github.com/rulanup" title="rulanup · 3 commits"><img src="https://avatars.githubusercontent.com/u/260456835?v=4" width="44" height="44" alt="rulanup" /></a>&nbsp;<a href="https://github.com/wangzheuser" title="wangzheuser · 3 commits"><img src="https://avatars.githubusercontent.com/u/272714168?v=4" width="44" height="44" alt="wangzheuser" /></a>&nbsp;<a href="https://github.com/windfsy" title="windfsy · 3 commits"><img src="https://avatars.githubusercontent.com/u/86504603?v=4" width="44" height="44" alt="windfsy" /></a>&nbsp;<a href="https://github.com/Tan-yi-xiong" title="Tan-yi-xiong · 2 commits"><img src="https://avatars.githubusercontent.com/u/44261104?v=4" width="44" height="44" alt="Tan-yi-xiong" /></a>&nbsp;<a href="https://github.com/larkspur8506" title="larkspur8506 · 2 commits"><img src="https://avatars.githubusercontent.com/u/229295585?v=4" width="44" height="44" alt="larkspur8506" /></a>&nbsp;<a href="https://github.com/isee22" title="isee22 · 2 commits"><img src="https://avatars.githubusercontent.com/u/248199397?v=4" width="44" height="44" alt="isee22" /></a>&nbsp;<a href="https://github.com/BandieraRosa" title="BandieraRosa · 1 commits"><img src="https://avatars.githubusercontent.com/u/189198914?v=4" width="44" height="44" alt="BandieraRosa" /></a>&nbsp;<a href="https://github.com/Flyneen" title="Flyneen · 1 commits"><img src="https://avatars.githubusercontent.com/u/48707833?v=4" width="44" height="44" alt="Flyneen" /></a>&nbsp;<a href="https://github.com/Lux12138" title="Lux12138 · 1 commits"><img src="https://avatars.githubusercontent.com/u/65526870?v=4" width="44" height="44" alt="Lux12138" /></a><br /><a href="https://github.com/glieen" title="glieen · 1 commits"><img src="https://avatars.githubusercontent.com/u/40432187?v=4" width="44" height="44" alt="glieen" /></a>&nbsp;<a href="https://github.com/karleytplaurion569" title="karleytplaurion569 · 1 commits"><img src="https://avatars.githubusercontent.com/u/270261503?v=4" width="44" height="44" alt="karleytplaurion569" /></a>&nbsp;<a href="https://github.com/msyouq" title="msyouq · 1 commits"><img src="https://avatars.githubusercontent.com/u/163698566?v=4" width="44" height="44" alt="msyouq" /></a>&nbsp;<a href="https://github.com/olaycc37-cyber" title="olaycc37-cyber · 1 commits"><img src="https://avatars.githubusercontent.com/u/305779683?v=4" width="44" height="44" alt="olaycc37-cyber" /></a>&nbsp;<a href="https://github.com/pigagony" title="pigagony · 1 commits"><img src="https://avatars.githubusercontent.com/u/92883215?v=4" width="44" height="44" alt="pigagony" /></a>&nbsp;<a href="https://github.com/youki258" title="youki258 · 1 commits"><img src="https://avatars.githubusercontent.com/u/177468176?v=4" width="44" height="44" alt="youki258" /></a>&nbsp;<a href="https://github.com/zhangsheng377" title="zhangsheng377 · 1 commits"><img src="https://avatars.githubusercontent.com/u/3692247?v=4" width="44" height="44" alt="zhangsheng377" /></a>&nbsp;<a href="https://github.com/niuda-kok" title="niuda-kok · 1 commits"><img src="https://avatars.githubusercontent.com/u/260590112?v=4" width="44" height="44" alt="niuda-kok" /></a>

<sub>[View full contributors list →](https://github.com/aimod-cc/Agent2API/graphs/contributors)</sub>

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/divider-dark.svg" />
  <img src="./assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 🔧 Development & Build

<details>
<summary><strong>Show requirements &amp; common build scripts</strong></summary>

<br />

- Rust >= 1.77 and the Tauri 2 toolchain (to compile the desktop app itself; Windows also needs the WebView2 runtime)
- Node.js >= 18.17 (only to run `npm run tauri:*` and frontend build scripts; the desktop app does not depend on Node at runtime)
- Target platforms: Windows / macOS / Linux desktops, headless Windows / Linux servers, and a Docker server

```bash
npm run tauri:install      # Install desktop dependencies (same as npm --prefix desktop-tauri install)
npm run tauri:dev          # Launch the desktop app in dev mode (with hot reload)
npm run tauri:build        # Build the desktop installer

npm run build:icon         # Generate the icon source image (run after changing the icon design, then run tauri icon)
```

The build artifact is `target/release/bundle/nsis/Agent2API_<version>_x64-setup.exe` (about 8.6 MB as of 3.0; `src-tauri/.cargo/config.toml` points cargo's `target-dir` at the project root's `target/`).

The macOS `.dmg` **can only be built on macOS** (`npm --prefix desktop-tauri run build -- --target universal-apple-darwin`) — it cannot be cross-compiled from Windows, so the official artifact comes from the CI `build` workflow (`macos-latest`, two targets merged). Docker images and the server archives used for in-container updates come from the same workflow's `linux-server` job, which reuses the Dockerfile's compile path so the executable inside is built from the same toolchain as the image.

</details>

## 📜 Usage Notice & License

- **Credential and data security**: Account credentials are encrypted in the local database, but exports, backups and key files may still contain sensitive data. Keep them private; do not upload them to public repositories or cloud storage, or share them with others.
- **No warranty**: The project is provided "as is", without guarantees of availability, stability, security or suitability for a particular purpose. Trademarks and services belong to their respective owners.
- **License**: [GNU Affero General Public License v3.0 (AGPL-3.0)](./LICENSE). Use, modification and distribution, including commercial use, are permitted under the license. Preserve copyright and license notices and fulfill applicable source-code obligations. If you offer a modified version over a network, you must offer its Corresponding Source to those users.

## ⭐ Star History

<a href="https://star-history.com/#aimod-cc/Agent2API&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=aimod-cc/Agent2API&type=Date&theme=dark" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=aimod-cc/Agent2API&type=Date" />
    <img alt="Star History Chart" src="https://api.star-history.com/svg?repos=aimod-cc/Agent2API&type=Date" />
  </picture>
</a>

<br />

<a href="https://github.com/aimod-cc/Agent2API/releases/latest">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/footer-en-dark.svg" />
    <img src="./assets/readme/footer-en-light.svg" width="100%" alt="Agent2API — One local gateway for all your AI clients and model quotas" />
  </picture>
</a>
