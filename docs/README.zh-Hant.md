<div align="center">

<a href="https://github.com/aimod-cc/Agent2API">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/hero-zh-Hant-dark.svg" />
    <img src="../assets/readme/hero-zh-Hant-light.svg" width="100%" alt="Agent2API — AI 路由閘道與 Agent 客戶端接管" />
  </picture>
</a>

<br />

<a href="#-快速開始">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-desktop-zh-Hant-dark.svg" />
    <img src="../assets/readme/entry-desktop-zh-Hant-light.svg" width="32.5%" alt="桌面客戶端" />
  </picture>
</a>
<a href="#-快速開始">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-server-zh-Hant-dark.svg" />
    <img src="../assets/readme/entry-server-zh-Hant-light.svg" width="32.5%" alt="伺服器與 Docker" />
  </picture>
</a>
<a href="https://agent2api.dev/docs">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-plugins-zh-Hant-dark.svg" />
    <img src="../assets/readme/entry-plugins-zh-Hant-light.svg" width="32.5%" alt="插件生態與官網文件" />
  </picture>
</a>

<br /><br />

[![license](https://img.shields.io/badge/license-AGPL--3.0-007AFF?style=flat-square)](../LICENSE)
[![release](https://img.shields.io/github/v/release/aimod-cc/Agent2API?include_prereleases&style=flat-square&color=10B981)](https://github.com/aimod-cc/Agent2API/releases/latest)
[![docker pulls](https://img.shields.io/docker/pulls/aimodcc/agent2api?style=flat-square&color=0891B2)](https://hub.docker.com/r/aimodcc/agent2api)
[![stars](https://img.shields.io/github/stars/aimod-cc/Agent2API?style=flat-square&color=F59E0B)](https://github.com/aimod-cc/Agent2API/stargazers)
[![website](https://img.shields.io/badge/website-agent2api.dev-8B5CF6?style=flat-square)](https://agent2api.dev)

[English](../README.md) · [简体中文](./README.zh-CN.md) · **繁體中文** · [日本語](./README.ja.md) · [한국어](./README.ko.md) · [Português (BR)](./README.pt-BR.md)

[核心能力](#-核心能力) · [快速開始](#-快速開始) · [介面預覽](#-介面預覽與操作手冊) · [贊助商](#-贊助商) · [社群與貢獻者](#-社群與貢獻者) · [安裝文件](./install.zh-Hant.md) · [插件開發](./plugin-development.md)

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## ✨ 核心能力

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/pillars-zh-Hant-dark.svg" />
  <img src="../assets/readme/pillars-zh-Hant-light.svg" width="100%" alt="Agent2API 六大核心能力" />
</picture>

<details>
<summary><strong>檢視完整能力明細與支援協定說明</strong></summary>

<br />

- 🔌 **統一模型介面** —— 支援 OpenAI Chat / Responses / Images 與 Anthropic Messages 協定，以及統一的模型清單；小浣熊、Loomy、ModelScope、WorkBuddy、豆包工作 提供文字生圖，小浣熊、Loomy、ModelScope 與 WorkBuddy 亦支援參考圖編輯；生圖與編輯也可由 AI 助手工具呼叫
- 🧭 **AI 路由** —— 集中設定模型對應、帳號優先順序、負載平衡、工作階段黏性與失敗切換
- 🤖 **Agent 客戶端接管** —— 管理本機客戶端的多套連線設定，匯入既有設定、預覽寫入內容並切換閘道或自訂服務
- 🧩 **插件擴充** —— 額外供應商、排程任務與用量採集透過獨立插件按需安裝與更新，不同地區與額度池彼此隔離；涉及本機憑據讀取或自動化任務等敏感操作需經明確授權
- 🧰 **網頁工具模擬** —— 閘道內建統一的網頁工具適配層，為支援的網頁端模型提供標準協定相容的工具呼叫與結果回傳，預設開啟並可按需關閉
- 🛡️ **出口代理** —— 帳號與更新任務可選擇代理池中的出口
- 🔑 **閘道安全** —— 閘道金鑰可分權、面板登入支援人機驗證，未設定金鑰時預設拒絕模型請求
- 📊 **請求報表** —— 請求量、成功率、Token 消耗、快取命中率與 365 天熱力圖
- ⏰ **背景維護** —— 管理模型清單更新、憑證維護與軟體更新檢查；每日簽到按各家自己的視窗時刻執行（Qoder 10:01、ZCode 19:01，其餘跟隨條目時刻），另有一輪補簽只處理當天還沒簽上的帳號；額外供應商專屬任務由插件擴充
- 🖥️ **三種形態** —— Windows / macOS / Linux 桌面端、Windows / Linux 無介面伺服器與 Docker（amd64 / arm64）；無需 Node 執行環境，介面支援六種語言

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 🚀 快速開始

三種形態，依你的環境挑一個；**完整的安裝、升級、解除安裝與排錯見 [安裝與部署](./install.zh-Hant.md)**。

| 形態 | 產物 | 介面 | 適合場景 |
| :--- | :--- | :--- | :--- |
| **桌面端**（Windows / macOS / Linux） | `Agent2API_<版本>_x64-setup.exe`、`_universal.dmg`、`_amd64.deb`、`_amd64.AppImage` | 應用程式視窗 | 個人電腦日常使用，常駐系統匣 |
| **伺服器端**（Windows Server / Linux，無 GUI） | `agent2api-server-windows-amd64.zip`、`agent2api-server-linux-<arch>.tar.gz` | 瀏覽器面板 | 雲端伺服器、軟路由、開機自啟 |
| **Docker** | `aimodcc/agent2api:latest`（amd64 / arm64） | 瀏覽器面板 | NAS、容器環境快速部署 |

**桌面端**：啟動後新增自訂供應商與帳號，建立閘道金鑰，再於「Agent」頁套用連線設定，或在客戶端填入 `http://127.0.0.1:3065/v1` 與該金鑰。額外供應商能力需先安裝對應插件。

```bash
# Docker 一鍵啟動
docker run -d --name agent2api --restart unless-stopped -p 3065:3065 -v ./data:/data aimodcc/agent2api:latest
```

```bash
# Linux 伺服器（註冊成系統服務、開機自動啟動）
tar -xzf agent2api-server-linux-amd64.tar.gz && cd agent2api-server-linux-amd64 && sudo bash install.sh
```

```powershell
# Windows Server（管理員 PowerShell）
Expand-Archive agent2api-server-windows-amd64.zip -DestinationPath C:\agent2api-pkg
cd C:\agent2api-pkg; .\install-service.ps1
```

> 三種形態裝完後都開啟面板（`http://127.0.0.1:3065/`，伺服器端與 Docker 換成主機 IP）註冊管理員帳號，再在「閘道 Key」頁建一把 Key。連線性自測：`curl http://127.0.0.1:3065/health`。手機端可直接開啟 `http://<閘道IP>:3065/m` 或安裝 Release 裡的 APK / IPA，細節見 [安裝與部署 → 手機端](install.zh-Hant.md#手機端)。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 📸 介面預覽與操作手冊

> 截圖會自動適配 GitHub 深淺色主題；完整圖文手冊也內建於軟體 **「文件」** 頁與官網 [agent2api.dev/docs](https://agent2api.dev/docs)。

### 1. 安裝外掛

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/plugins-catalog-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/plugins-catalog-light.webp" width="100%" alt="外掛目錄：依分類瀏覽、搜尋服務並一鍵安裝啟用" />
</picture>

### 2. 一鍵接入本機 Agent 用戶端

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/clients-agent-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/clients-agent-light.webp" width="100%" alt="Agent 設定頁：自動偵測本機用戶端、綁定閘道 Key、預覽套用並支援一鍵還原" />
</picture>

<details>
<summary><strong>展開其餘 6 張功能截圖（帳號管理 / 模型清單 / 路由與回放 / 閘道金鑰 / 報表）</strong></summary>

<br />

#### 新增與管理帳號

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/accounts-add-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/accounts-add-light.webp" width="100%" alt="新增帳號：切換外掛供應商、預置 API 範本與自訂介面" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/accounts-list-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/accounts-list-light.webp" width="100%" alt="帳號管理頁：多帳號池、獨立代理、限流冷卻、有效期與餘額" />
</picture>

#### 取得與設定模型

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/models-list-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/models-list-light.webp" width="100%" alt="模型管理頁：依供應商篩選、重新整理模型、啟停控制與對外別名對應" />
</picture>

#### 路由與分組設定

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/routing-config-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/routing-config-light.webp" width="100%" alt="路由設定：建立虛擬模型分組、拖曳調整供應商優先順序與會話黏滯" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/routing-replay-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/routing-replay-light.webp" width="100%" alt="請求回放：檢視命中的路由規則、429 切換過程與最終承載帳號" />
</picture>

#### 建立閘道 API Key

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/keys-create-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/keys-create-light.webp" width="100%" alt="閘道 API Key 設定：設定允許存取的供應商與模型範圍、併發與用量上限" />
</picture>

#### 報表

概覽：請求數 / 成功率 / Token 總量 / Top 模型與帳號、供應商排名，附用量環圈圖與 365 天活躍熱力圖：

![報表概覽：統計卡片、Top 帳號 / 供應商、模型與供應商用量環圈圖](../assets/screenshots/report-overview.png)

趨勢：24 小時**快取命中率**（折線）與 **Token 消耗**（面積）雙軸同圖，底部依天 Token 長條圖：

![報表趨勢：快取命中率與 Token 消耗雙軸趨勢、依天 Token 長條圖](../assets/screenshots/report-trends.png)

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## ❤️ 贊助商

感謝 **北辰 API** 與 **IPWO** 兩家贊助商對本專案的支持。

<table>
<tr>
<td width="190" align="center" valign="middle"><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><img src="../desktop-tauri/ui/assets/providers/beichen.png" alt="北辰 API" width="60" /><br /><br /><strong>北辰 API 中轉站</strong></a></td>
<td valign="middle"><strong>一個介面，連接多家主流模型。</strong><br />北辰提供相容 OpenAI 協定的 AI 介面中轉服務，支援串流回應與長思考模型連線。可在 Agent2API「新增帳號 → API 範本」首張卡片中選用，預填接入位址後填寫自己的 API Key。<br /><br /><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><strong>註冊 / 取得 API Key ↗</strong></a></td>
</tr>
<tr>
<td width="190" align="center" valign="middle"><a href="https://www.ipwo.net/?code=LQW28BAYK"><img src="../desktop-tauri/ui/assets/sponsors/ipwo.png" alt="IPWO" width="136" /><br /><br /><strong>IPWO 家庭住宅 IP</strong></a></td>
<td valign="middle"><strong>動態、靜態與不限量住宅代理，依需求選擇網路出口。</strong><br />IPWO 提供多地區住宅 IP，支援國家及城市級定位，以及 HTTP(S) / SOCKS5 協定。取得代理位址後，可在 Agent2API「網路代理」中新增，供帳號與服務線路使用。<br /><br /><a href="https://www.ipwo.net/?code=LQW28BAYK"><strong>了解方案 / 取得住宅 IP ↗</strong></a></td>
</tr>
</table>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 💬 社群與貢獻者

| 交流管道 | 入口 |
| :--- | :--- |
| **QQ 交流群** | 群 1：`1127656296` · 群 2：`1130894674` · 群 3：`1108276647` |
| **Telegram** | <https://t.me/+9gM8YPvgRL02NGRl> |
| **回報與貢獻** | [Issues](https://github.com/aimod-cc/Agent2API/issues) · [提 PR 指南](../.agents/skills/pr-guide/SKILL.md)（目標分支請選 `main`） |
| **贊助與合作** | [請作者喝杯咖啡](./SPONSOR.md)（完全自願）· 商務信箱 [541675139@qq.com](mailto:541675139@qq.com) |

<div align="center">

<br />

**感謝每一位參與貢獻的開發者（共 28 位貢獻者）**

<br />

<a href="https://github.com/aimod-cc" title="aimod-cc · 695 次提交"><img src="https://avatars.githubusercontent.com/u/57995614?v=4" width="44" height="44" alt="aimod-cc" /></a>&nbsp;<a href="https://github.com/shadyrispy" title="shadyrispy · 53 次提交"><img src="https://avatars.githubusercontent.com/u/144605632?v=4" width="44" height="44" alt="shadyrispy" /></a>&nbsp;<a href="https://github.com/noobxiaomeng" title="noobxiaomeng · 46 次提交"><img src="https://avatars.githubusercontent.com/u/162561395?v=4" width="44" height="44" alt="noobxiaomeng" /></a>&nbsp;<a href="https://github.com/coulsontl" title="coulsontl · 19 次提交"><img src="https://avatars.githubusercontent.com/u/149155411?v=4" width="44" height="44" alt="coulsontl" /></a>&nbsp;<a href="https://github.com/Agent2Bot" title="Agent2Bot · 19 次提交"><img src="https://avatars.githubusercontent.com/u/256854488?v=4" width="44" height="44" alt="Agent2Bot" /></a>&nbsp;<a href="https://github.com/xb0or" title="xb0or · 9 次提交"><img src="https://avatars.githubusercontent.com/u/57210034?v=4" width="44" height="44" alt="xb0or" /></a>&nbsp;<a href="https://github.com/Alexander4731" title="Alexander4731 · 7 次提交"><img src="https://avatars.githubusercontent.com/u/50546208?v=4" width="44" height="44" alt="Alexander4731" /></a>&nbsp;<a href="https://github.com/Rat0323" title="Rat0323 · 6 次提交"><img src="https://avatars.githubusercontent.com/u/261020116?v=4" width="44" height="44" alt="Rat0323" /></a>&nbsp;<a href="https://github.com/mvanhorn" title="mvanhorn · 5 次提交"><img src="https://avatars.githubusercontent.com/u/455140?v=4" width="44" height="44" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/mojie126" title="mojie126 · 4 次提交"><img src="https://avatars.githubusercontent.com/u/7426101?v=4" width="44" height="44" alt="mojie126" /></a><br /><a href="https://github.com/Tyron-G" title="Tyron-G · 3 次提交"><img src="https://avatars.githubusercontent.com/u/215849201?v=4" width="44" height="44" alt="Tyron-G" /></a>&nbsp;<a href="https://github.com/rulanup" title="rulanup · 3 次提交"><img src="https://avatars.githubusercontent.com/u/260456835?v=4" width="44" height="44" alt="rulanup" /></a>&nbsp;<a href="https://github.com/wangzheuser" title="wangzheuser · 3 次提交"><img src="https://avatars.githubusercontent.com/u/272714168?v=4" width="44" height="44" alt="wangzheuser" /></a>&nbsp;<a href="https://github.com/windfsy" title="windfsy · 3 次提交"><img src="https://avatars.githubusercontent.com/u/86504603?v=4" width="44" height="44" alt="windfsy" /></a>&nbsp;<a href="https://github.com/Tan-yi-xiong" title="Tan-yi-xiong · 2 次提交"><img src="https://avatars.githubusercontent.com/u/44261104?v=4" width="44" height="44" alt="Tan-yi-xiong" /></a>&nbsp;<a href="https://github.com/larkspur8506" title="larkspur8506 · 2 次提交"><img src="https://avatars.githubusercontent.com/u/229295585?v=4" width="44" height="44" alt="larkspur8506" /></a>&nbsp;<a href="https://github.com/isee22" title="isee22 · 2 次提交"><img src="https://avatars.githubusercontent.com/u/248199397?v=4" width="44" height="44" alt="isee22" /></a>&nbsp;<a href="https://github.com/BandieraRosa" title="BandieraRosa · 1 次提交"><img src="https://avatars.githubusercontent.com/u/189198914?v=4" width="44" height="44" alt="BandieraRosa" /></a>&nbsp;<a href="https://github.com/Flyneen" title="Flyneen · 1 次提交"><img src="https://avatars.githubusercontent.com/u/48707833?v=4" width="44" height="44" alt="Flyneen" /></a>&nbsp;<a href="https://github.com/Lux12138" title="Lux12138 · 1 次提交"><img src="https://avatars.githubusercontent.com/u/65526870?v=4" width="44" height="44" alt="Lux12138" /></a><br /><a href="https://github.com/glieen" title="glieen · 1 次提交"><img src="https://avatars.githubusercontent.com/u/40432187?v=4" width="44" height="44" alt="glieen" /></a>&nbsp;<a href="https://github.com/karleytplaurion569" title="karleytplaurion569 · 1 次提交"><img src="https://avatars.githubusercontent.com/u/270261503?v=4" width="44" height="44" alt="karleytplaurion569" /></a>&nbsp;<a href="https://github.com/msyouq" title="msyouq · 1 次提交"><img src="https://avatars.githubusercontent.com/u/163698566?v=4" width="44" height="44" alt="msyouq" /></a>&nbsp;<a href="https://github.com/olaycc37-cyber" title="olaycc37-cyber · 1 次提交"><img src="https://avatars.githubusercontent.com/u/305779683?v=4" width="44" height="44" alt="olaycc37-cyber" /></a>&nbsp;<a href="https://github.com/pigagony" title="pigagony · 1 次提交"><img src="https://avatars.githubusercontent.com/u/92883215?v=4" width="44" height="44" alt="pigagony" /></a>&nbsp;<a href="https://github.com/youki258" title="youki258 · 1 次提交"><img src="https://avatars.githubusercontent.com/u/177468176?v=4" width="44" height="44" alt="youki258" /></a>&nbsp;<a href="https://github.com/zhangsheng377" title="zhangsheng377 · 1 次提交"><img src="https://avatars.githubusercontent.com/u/3692247?v=4" width="44" height="44" alt="zhangsheng377" /></a>&nbsp;<a href="https://github.com/niuda-kok" title="niuda-kok · 1 次提交"><img src="https://avatars.githubusercontent.com/u/260590112?v=4" width="44" height="44" alt="niuda-kok" /></a>

<sub>[檢視完整貢獻者名單 →](https://github.com/aimod-cc/Agent2API/graphs/contributors)</sub>

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 🔧 開發與建置

<details>
<summary><strong>展開環境需求與常用建置腳本</strong></summary>

<br />

- Rust >= 1.77 與 Tauri 2 工具鏈（編譯桌面端本體；Windows 上還需 WebView2 執行環境）
- Node.js >= 18.17（僅用來執行 `npm run tauri:*` 與前端建置腳本，桌面端執行時不依賴 Node）
- 目標平台：Windows / macOS / Linux 桌面端（各平台 bundle：Windows NSIS、macOS app+dmg、Linux deb+AppImage）與 Docker 伺服器

```bash
npm run tauri:install      # 安裝桌面端依賴（等價 npm --prefix desktop-tauri install）
npm run tauri:dev          # 開發模式調起桌面端（自動熱重載）
npm run tauri:build        # 建置桌面端安裝包

npm run build:icon         # 產生圖示來源圖（改圖示設計後執行，再跑 tauri icon）
```

打包產物為 `target/release/bundle/nsis/Agent2API_<版本>_x64-setup.exe`（3.0 版約 8.6 MB；`src-tauri/.cargo/config.toml` 把 cargo 的 `target-dir` 指到了專案根的 `target/`）。

macOS 的 `.dmg` **只能在 macOS 上建置**（`npm --prefix desktop-tauri run build -- --target universal-apple-darwin`），無法從 Windows 交叉編譯，因此正式產物由 CI 的 `build` 工作流產出（`macos-latest` + 雙目標合併）；Linux 桌面端包由同一工作流的 `linux-desktop` job 產出（deb + AppImage）；Docker 映像與容器內更新用的伺服器包由 `linux-server` job 產出（沿用 Dockerfile 的編譯路徑，包內執行檔與映像同源同工具鏈）。

</details>

## 📜 使用聲明與授權

- **憑證與資料安全**：帳號憑證在本機資料庫中加密保存，但匯出檔案、備份及密鑰檔仍可能包含敏感資料。請妥善保管，勿上傳公開倉庫、雲端硬碟或分享給他人。
- **無擔保**：本專案依「現狀」提供，不保證可用性、穩定性、安全性或特定用途適用性。相關商標與服務的權利歸各自所有者。
- **開源授權**：採用 [GNU Affero General Public License v3.0（AGPL-3.0）](../LICENSE)。可依授權使用、修改與分發（包括商業用途），須保留版權及授權聲明並履行相應原始碼提供義務；透過網路向使用者提供修改版服務時，須向這些使用者提供該版本的對應原始碼。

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
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/footer-zh-Hant-dark.svg" />
    <img src="../assets/readme/footer-zh-Hant-light.svg" width="100%" alt="Agent2API — 一個本地閘道，連通你的全部 AI 客戶端與模型額度" />
  </picture>
</a>
