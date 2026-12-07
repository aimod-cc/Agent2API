<div align="center">

# Agent2API

**AI 路由閘道 + Agent 客戶端接管，統一管理模型介面與本機客戶端設定**

[English](../README.md) | [简体中文](./README.zh-CN.md) | **繁體中文** | [日本語](./README.ja.md) | [한국어](./README.ko.md) | [Português (BR)](./README.pt-BR.md)

[![license](https://img.shields.io/badge/license-AGPL--3.0-green)](../LICENSE)
[![release](https://img.shields.io/github/v/release/aimod-cc/Agent2API?include_prereleases)](https://github.com/aimod-cc/Agent2API/releases/latest)
[![docker pulls](https://img.shields.io/docker/pulls/aimodcc/agent2api)](https://hub.docker.com/r/aimodcc/agent2api)
[![stars](https://img.shields.io/github/stars/aimod-cc/Agent2API?style=flat&color=yellow)](https://github.com/aimod-cc/Agent2API/stargazers)
[![platform](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux%20%7C%20Docker-blue)](https://github.com/aimod-cc/Agent2API/releases/latest)

[✨ 核心特性](#-核心特性) • [💬 社群與支援](#-社群與支援) • [🚀 快速開始](#-快速開始) • [📦 安裝與部署](./install.zh-Hant.md) • [📸 介面預覽與操作手冊](#-介面預覽與操作手冊) • [🔧 開發與建置](#-開發與建置) • [📜 使用聲明](#-使用聲明)

</div>

---

Agent2API 是一個 **AI 路由閘道 + Agent 客戶端接管**專案。它將自訂 AI 供應商接入統一的模型介面，集中管理帳號選路、模型對應、閘道金鑰與請求報表；同時管理本機 Agent 客戶端的連線設定，支援設定匯入、切換與寫入預覽。

## ✨ 核心特性

- 🔌 **統一模型介面** —— 支援 OpenAI Chat / Responses / Images 與 Anthropic Messages 協定，以及統一的模型清單；小浣熊、Loomy、ModelScope、WorkBuddy、豆包工作 提供文字生圖，小浣熊、Loomy、ModelScope 與 WorkBuddy 亦支援參考圖編輯；生圖與編輯也可由 AI 助手工具呼叫
- 🧭 **AI 路由** —— 集中設定模型對應、帳號優先順序、負載平衡、工作階段黏性與失敗切換
- 🤖 **Agent 客戶端接管** —— 管理本機客戶端的多套連線設定，匯入既有設定、預覽寫入內容並切換閘道或自訂服務
- 🧩 **插件擴充** —— 額外供應商獨立安裝與更新，地區及額度池保持隔離。原基礎批包已補齊：CodeArts 對話、官方登入、託管續期與福利；CatPaw 對話、工具續接、圖片輸入與授權本機即時關聯；豆包工作對話、非同步回覆、圖片上傳及生圖、登入、本機匯入、簽到與任務領獎；MonkeyCode 國內及國際兩地獨立對話任務、工具橋、登入和每日簽到。MonkeyCode 任務及本機憑據讀取必須明確授權。Kiro 託管登入和明確登記後的 Cline Free 續期仍可使用；上述原始碼實作尚未以真實帳號驗收。
- 🧰 **網頁工具模擬** —— 主程式共用適配層為明確宣告的智譜清言、DeepSeek 網頁與 Tabbit 模型轉換工具宣告、歷史及結果；預設開啟、可關閉，非網頁原生能力，尚未以真實帳號驗收。
- 🛡️ **出口代理** —— 帳號與更新任務可選擇代理池中的出口
- 🔑 **閘道安全** —— 閘道金鑰可分權、面板登入支援人機驗證，未設定金鑰時預設拒絕模型請求
- 📊 **請求報表** —— 請求量、成功率、Token 消耗、快取命中率與 365 天熱力圖
- ⏰ **背景維護** —— 管理模型清單更新、憑證維護與軟體更新檢查；每日簽到按各家自己的視窗時刻執行（Qoder 10:01、ZCode 19:01，其餘跟隨條目時刻），另有一輪補簽只處理當天還沒簽上的帳號；額外供應商專屬任務由插件擴充
- 🖥️ **三種形態** —— Windows / macOS / Linux 桌面端、Windows / Linux 無介面伺服器與 Docker（amd64 / arm64）；無需 Node 執行環境，介面支援六種語言

## ❤️ 贊助商

感謝北辰 API、IPWO 和 ProxyLane 三家贊助商對本專案的支持。

<table>
<tr>
<td width="180" align="center"><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><img src="../desktop-tauri/ui/assets/providers/beichen.png" alt="北辰 API" width="64" /><br /><strong>北辰 API 中轉站</strong></a></td>
<td><strong>一個介面，連接多家主流模型。</strong><br />北辰提供相容 OpenAI 協定的 AI 介面中轉服務，支援串流回應與長思考模型連線。可在 Agent2API「新增帳號 → API 範本」首張卡片中選用，預填接入位址後填寫自己的 API Key。<br /><br /><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><strong>註冊 / 取得 API Key ↗</strong></a></td>
</tr>
<tr>
<td width="180" align="center"><a href="https://www.ipwo.net/?code=LQW28BAYK"><img src="../desktop-tauri/ui/assets/sponsors/ipwo.png" alt="IPWO" width="140" /><br /><strong>IPWO 家庭住宅 IP</strong></a></td>
<td><strong>動態、靜態與不限量住宅代理，依需求選擇網路出口。</strong><br />IPWO 提供多地區住宅 IP，支援國家及城市級定位，以及 HTTP(S) / SOCKS5 協定。取得代理位址後，可在 Agent2API「網路代理」中新增，供帳號與服務線路使用。<br /><br /><a href="https://www.ipwo.net/?code=LQW28BAYK"><strong>了解方案 / 取得住宅 IP ↗</strong></a></td>
</tr>
<tr>
<td width="180" align="center"><a href="https://proxylane.dev/zh-cn/isp-proxies?utm_source=agent2api&utm_medium=partnership&utm_campaign=agent2api_202610&utm_content=github_readme"><picture><source media="(prefers-color-scheme: dark)" srcset="../assets/proxylane-logo-for-dark-bg.png" /><img src="../assets/proxylane-logo-for-light-bg.png" alt="ProxyLane" width="140" /></picture><br /><strong>ProxyLane 靜態住宅 IP</strong></a></td>
<td><strong>AI 帳號專用原生靜態住宅 IP，獨享出口不限流量。</strong><br />ProxyLane 提供靜態住宅 ISP 代理：IP 來自真實家庭寬頻營運商，Scamalytics 詐欺評分低，每個 IP 獨享且不限流量，$3.90 起。可在 Agent2API「網路代理」頁給每個帳號配一個出口，首次購買使用優惠碼 <code>AGENT2API25</code> 享 75 折。<br /><br /><a href="https://proxylane.dev/zh-cn/isp-proxies?utm_source=agent2api&utm_medium=partnership&utm_campaign=agent2api_202610&utm_content=github_readme"><strong>了解方案 / 取得靜態住宅 IP ↗</strong></a></td>
</tr>
</table>

## 💬 社群與支援

- **QQ 群**：Agent2API 交流群，在 QQ 裡搜尋群號即可加入。
  - 群 1：`1127656296`
  - 群 2：`1130894674`
  - 群 3：`1108276647`
- **Telegram 群**：<https://t.me/+9gM8YPvgRL02NGRl>
- **💖 贊助**：如果 Agent2API 幫到了你，歡迎[請作者喝杯咖啡](./SPONSOR.md)；贊助完全自願，不解鎖任何功能。
- **🤝 贊助 / 商務合作**：想贊助本專案，或想讓你的產品出現在這裡？寄信到 [541675139@qq.com](mailto:541675139@qq.com)。

## 🚀 快速開始

三種形態，依你的環境挑一個；**完整的安裝、升級、解除安裝與排錯見 [安裝與部署](./install.zh-Hant.md)**。

| 形態 | 產物 | 介面 |
| --- | --- | --- |
| **桌面端**（Windows / macOS / Linux） | `Agent2API_<版本>_x64-setup.exe`、`_universal.dmg`、`_amd64.deb`、`_amd64.AppImage` | 應用程式視窗 |
| **伺服器端**（Windows Server / Linux，無 GUI） | `agent2api-server-windows-amd64.zip`、`agent2api-server-linux-<arch>.tar.gz` | 瀏覽器面板 |
| **Docker** | `aimodcc/agent2api:latest`（amd64 / arm64） | 瀏覽器面板 |

**桌面端**：啟動後新增自訂供應商與帳號，建立閘道金鑰，再於「Agent」頁套用連線設定，或在客戶端填入 `http://127.0.0.1:3065/v1` 與該金鑰。額外供應商能力需先安裝對應插件。

**伺服器端**（無圖形介面，註冊成系統服務、開機自動啟動）：

```bash
# Linux
tar -xzf agent2api-server-linux-amd64.tar.gz && cd agent2api-server-linux-amd64 && sudo bash install.sh
```

```powershell
# Windows Server（管理員 PowerShell）
Expand-Archive agent2api-server-windows-amd64.zip -DestinationPath C:\agent2api-pkg
cd C:\agent2api-pkg; .\install-service.ps1
```

**Docker**：

```bash
docker run -d --name agent2api --restart unless-stopped -p 3065:3065 -v ./data:/data aimodcc/agent2api:latest
```

三種形態裝完後都開啟面板（`http://127.0.0.1:3065/`，伺服器端與 Docker 換成主機 IP）註冊管理員帳號，再在「閘道 Key」頁建一把 Key。連線性自測：`curl http://127.0.0.1:3065/health`

**手機端**：瀏覽器開啟 `http://<閘道IP>:3065/m` 即可（可「加入主畫面」變成全螢幕 PWA）；想要獨立圖示就裝 Release 裡的 `Agent2API-<版本>.apk`（Android）或 `Agent2API-<版本>.ipa`（iOS，未簽名，需自行重簽）。細節見[安裝與部署 → 手機端](install.zh-Hant.md#手機端)。

## 📸 介面預覽與操作手冊

> 依照下方 6 步驟帶標註的操作圖解即可完成從安裝外掛到接入 AI 用戶端的完整流程。截圖會自動適配 GitHub 深淺色主題；完整圖文手冊也內建於軟體 **「文件」** 頁與官網 [agent2api.dev/docs](https://agent2api.dev/docs)。

### 1. 安裝外掛

開啟左側 **「外掛」**，依分類瀏覽或搜尋目標服務，點擊 **「安裝」** 即可下載並啟用：

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/plugins-catalog-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/plugins-catalog-light.webp" alt="外掛目錄：依分類瀏覽、搜尋服務並一鍵安裝啟用" />
</picture>

### 2. 新增與管理帳號

點擊 **「新增帳號」**，選擇已安裝的外掛供應商完成登入，或選用內建 API 範本 / 自訂填寫 Base URL 與 Key：

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/accounts-add-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/accounts-add-light.webp" alt="新增帳號：切換外掛供應商、預置 API 範本與自訂介面" />
</picture>

在帳號列表中統一管理多帳號池、綁定獨立出網代理、隨時啟停並檢視餘額與冷卻恢復時間：

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/accounts-list-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/accounts-list-light.webp" alt="帳號管理頁：多帳號池、獨立代理、限流冷卻、有效期與餘額" />
</picture>

### 3. 取得與設定模型

依供應商篩選清單、一鍵重新整理上游模型、控制對外啟停，並設定別名對應與協定參數：

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/models-list-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/models-list-light.webp" alt="模型管理頁：依供應商篩選、重新整理模型、啟停控制與對外別名對應" />
</picture>

### 4. 路由與分組設定

建立虛擬模型分組、拖曳編排供應商優先順序、管理會話黏滯，並在 **「請求回放」** 中核對 429 自動切換軌跡：

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/routing-config-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/routing-config-light.webp" alt="路由設定：建立虛擬模型分組、拖曳調整供應商優先順序與會話黏滯" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/routing-replay-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/routing-replay-light.webp" alt="請求回放：檢視命中的路由規則、429 切換過程與最終承載帳號" />
</picture>

### 5. 建立閘道 API Key

依用戶端或成員分配獨立閘道金鑰，精細控制允許存取的供應商與模型範圍、最大併發以及 Token / 次數上限：

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/keys-create-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/keys-create-light.webp" alt="閘道 API Key 設定：設定允許存取的供應商與模型範圍、併發與用量上限" />
</picture>

### 6. 一鍵接入本機 Agent 用戶端

在 **「Agent 設定」** 選擇自動偵測到的用戶端（Claude Code、Codex、OpenCode、VS Code Copilot 等），綁定閘道 Key、勾選模型並預覽差異後一鍵套用：

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/clients-agent-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/clients-agent-light.webp" alt="Agent 設定頁：自動偵測本機用戶端、綁定閘道 Key、預覽套用並支援一鍵還原" />
</picture>

### 報表

概覽：請求數 / 成功率 / Token 總量 / Top 模型與帳號、供應商排名，附用量環圈圖與 365 天活躍熱力圖：

![報表概覽：統計卡片、Top 帳號 / 供應商、模型與供應商用量環圈圖](../assets/screenshots/report-overview.png)

趨勢：24 小時**快取命中率**（折線）與 **Token 消耗**（面積）雙軸同圖，底部依天 Token 長條圖：

![報表趨勢：快取命中率與 Token 消耗雙軸趨勢、依天 Token 長條圖](../assets/screenshots/report-trends.png)

## 🔧 開發與建置

### 環境需求

- Rust >= 1.77 與 Tauri 2 工具鏈（編譯桌面端本體；Windows 上還需 WebView2 執行環境）
- Node.js >= 18.17（僅用來執行 `npm run tauri:*` 與前端建置腳本，桌面端執行時不依賴 Node）
- 目標平台：Windows / macOS / Linux 桌面端（各平台 bundle：Windows NSIS、macOS app+dmg、Linux deb+AppImage）與 Docker 伺服器

### 常用腳本

```bash
npm run tauri:install      # 安裝桌面端依賴（等價 npm --prefix desktop-tauri install）
npm run tauri:dev          # 開發模式調起桌面端（自動熱重載）
npm run tauri:build        # 建置桌面端安裝包

npm run build:icon         # 產生圖示來源圖（改圖示設計後執行，再跑 tauri icon）
```

打包產物為 `target/release/bundle/nsis/Agent2API_<版本>_x64-setup.exe`（3.0 版約 8.6 MB；`src-tauri/.cargo/config.toml` 把 cargo 的 `target-dir` 指到了專案根的 `target/`）。

macOS 的 `.dmg` **只能在 macOS 上建置**（`npm --prefix desktop-tauri run build -- --target universal-apple-darwin`），無法從 Windows 交叉編譯，因此正式產物由 CI 的 `build` 工作流產出（`macos-latest` + 雙目標合併）；Linux 桌面端包由同一工作流的 `linux-desktop` job 產出（deb + AppImage）；Docker 映像與容器內更新用的伺服器包由 `linux-server` job 產出（沿用 Dockerfile 的編譯路徑，包內執行檔與映像同源同工具鏈）。

## 📜 使用聲明

### 憑證與資料安全

帳號憑證在本機資料庫中加密保存，但匯出檔案、備份及密鑰檔仍可能包含敏感資料。請妥善保管，勿上傳公開倉庫、雲端硬碟或分享給他人。

### 無擔保

本專案依「現狀」提供，不保證可用性、穩定性、安全性或特定用途適用性。相關商標與服務的權利歸各自所有者；完整授權與免責條款見 [LICENSE](../LICENSE)。

## 📄 授權

本專案與供應商插件倉庫一致，採用 [GNU Affero General Public License v3.0（AGPL-3.0）](../LICENSE)。可依授權使用、修改與分發（包括商業用途），須保留版權及授權聲明並履行相應原始碼提供義務；透過網路向使用者提供修改版服務時，須向這些使用者提供該版本的對應原始碼。

## ⭐ Star History

<a href="https://star-history.com/#aimod-cc/Agent2API&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=aimod-cc/Agent2API&type=Date&theme=dark" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=aimod-cc/Agent2API&type=Date" />
    <img alt="Star History Chart" src="https://api.star-history.com/svg?repos=aimod-cc/Agent2API&type=Date" />
  </picture>
</a>

<div align="center">

**[下載最新版](https://github.com/aimod-cc/Agent2API/releases/latest)** • **[問題回饋](https://github.com/aimod-cc/Agent2API/issues)**

如果這個專案對你有幫助，歡迎點一個 ⭐️ Star！

</div>
