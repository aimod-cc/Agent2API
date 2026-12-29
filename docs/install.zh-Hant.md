# 安裝與部署

本頁是三種交付形態的**完整安裝與維運說明**：桌面端（Windows / macOS / Linux）、伺服器端（Windows / Linux，無介面）、Docker。不確定該選哪個，先看下面的對照表。

各形態裝完之後**都在瀏覽器面板裡管理**（加帳號、建閘道 Key、看報表）—— 面板與閘道同連接埠，桌面端則額外有應用程式視窗。

[简体中文](./install.md) | [English](./install.en.md) | **繁體中文** | [日本語](./install.ja.md) | [한국어](./install.ko.md) | [Português (BR)](./install.pt-BR.md)

## 目錄

- [選哪種形態](#選哪種形態)
- [桌面端（Windows / macOS / Linux）](#桌面端windows--macos--linux)
- [伺服器端（Windows / Linux，無介面）](#伺服器端windows--linux無介面)
- [Docker](#docker)
- [驗證與客戶端接入](#驗證與客戶端接入)
- [網路存取](#網路存取)
- [手機端](#手機端)

## 選哪種形態

依你的機器挑一行：

| 形態 | 產物 | 介面 | 說明 |
| --- | --- | --- | --- |
| **Windows 桌面端**（推薦） | `Agent2API_<版本>_x64-setup.exe` | 應用程式視窗 | NSIS 安裝包，預設裝到 `C:\Program Files\Agent2API`，安裝時需要管理員授權 |
| **macOS 桌面端** | `Agent2API_<版本>_universal.dmg` | 應用程式視窗 | 通用二進位（Apple Silicon 與 Intel 各編一遍再合併），最低 macOS 10.15 |
| **Linux 桌面端** | `Agent2API_<版本>_amd64.deb` 或 `Agent2API_<版本>_amd64.AppImage` | 應用程式視窗 | deb 裝進系統（依賴 webkit2gtk-4.1 / gtk3）；AppImage 免安裝單檔，任何發行版可用 |
| **Windows 伺服器端**（無 GUI） | `agent2api-server-windows-amd64.zip` | **瀏覽器面板** | 命令列安裝、註冊成 Windows 服務，見 [伺服器端](#伺服器端windows--linux無介面) |
| **Linux 伺服器端**（無 GUI） | `agent2api-server-linux-<arch>.tar.gz` | **瀏覽器面板** | 命令列安裝、systemd 代管；同一個包也是容器內更新載荷 |
| **Docker** | `aimodcc/agent2api:latest` | **瀏覽器面板** | amd64 / arm64 雙架構，見 [Docker 部署](#docker) |

> 選哪個：**自己有桌面**（要系統匣、開機自動啟動、本機登入狀態匯入）→ 桌面端；
> **伺服器上沒有圖形介面**（Windows Server / Linux 伺服器）→ 伺服器端包；
> **已經跑 Docker** → 映像檔。
>
> 桌面端需要圖形介面，**裝不到無 GUI 的伺服器上**。伺服器端包不連結任何
> WebView / GTK 依賴，一個執行檔加一個 `ui/` 目錄就能跑。

## 桌面端（Windows / macOS / Linux）

**桌面端**（Windows / macOS / Linux）安裝後啟動即可，**無需安裝 Node 或任何其它執行環境**；閘道跑在應用程式行程內，常駐系統匣。

1. 首次啟動即在應用程式行程內啟動本機閘道（連接埠 3065）並開啟主視窗；若偵測到舊版本的資料目錄或資料檔案，會彈窗提示遷移，依指引操作即可。
2. 點「帳號」頁的「新增帳號」，選供應商後依彈窗提示完成登入或填寫憑證即可（方式以彈窗為準：網頁登入 / 手機驗證碼 / 貼上憑證 / 匯入本機登入狀態）。
3. 把 OpenAI 客戶端的 `base_url` 填成 `http://127.0.0.1:3065/v1`，`api_key` 隨便填（例如 `sk-local`，未啟用鑑權時伺服器端不校驗）。

關閉視窗預設最小化到系統匣，閘道繼續在背景轉發；徹底結束請在系統匣圖示按右鍵選「結束」。

> **macOS 首次開啟與區域網路權限**：dmg 裡的應用程式預設採用臨時簽章（ad-hoc），未做付費 Apple Developer ID 簽章與公證，Gatekeeper 會攔下首次啟動 —— 到「系統設定 → 隱私權與安全性」手動放行一次即可。macOS 15+ 首次連線區域網路服務時會彈出區域網路權限提示，允許即可；由於臨時簽章指紋會隨版本變動，覆蓋升級後若區域網路連線被攔截，可在「系統設定 → 隱私權與安全性 → 區域網路」把 Agent2API 開關先關閉再重新打開。
>
> **Linux 桌面端**：系統匣依賴 `libayatana-appindicator3`（多數桌面環境已內建）；若圖示不顯示，裝 `libayatana-appindicator3-1` 後重開即可。AppImage 首次執行前需要可執行位（`chmod +x`，程式在「開啟安裝包」時會自動補）。更新方式：deb 走系統安裝器（安裝時會問一次密碼），AppImage 是換檔案即升級。
>
> **桌面端的差異**：AutoClaw 與智譜清言的「匯入本機登入狀態」只在 Windows 可用（讀的是 Windows 的 DPAPI 密文，macOS / Linux 上整段收起）；其餘家（小浣熊 / CatPaw / Cline）讀的是 `HOME` 下的明文檔案，三個平台都可用。系統匣、開機自動啟動、網路存取與網頁面板代管在 macOS / Linux 上同樣支援。

## 伺服器端（Windows / Linux，無介面）

給**沒有圖形介面的伺服器**用（Windows Server、Linux 伺服器、雲端主機）。產物是同一份
`agent2api-server` 二進位檔：無視窗、無系統匣、不連結 WebView / GTK，執行時不依賴
Node 或任何其它執行環境。指令只負責**安裝**，裝完之後的管理（加帳號、建 Key、
看報表）都在瀏覽器面板裡做。

服務以系統服務方式常駐：開機自動啟動、崩潰自動拉起、無主控台在背景下執行。

### Windows Server

下載 `agent2api-server-windows-amd64.zip`，解壓後**以系統管理員身分**開啟 PowerShell：

```powershell
Expand-Archive agent2api-server-windows-amd64.zip -DestinationPath C:\agent2api-pkg
cd C:\agent2api-pkg
.\install-service.ps1
```

腳本會：把程式裝到 `C:\Agent2API`、資料落到 `C:\ProgramData\Agent2API`、註冊名為
`Agent2API` 的 Windows 服務（`LocalSystem`，開機自動啟動）、加入防火牆輸入規則，然後啟動。

```powershell
# 自訂位置與連接埠
.\install-service.ps1 -InstallDir D:\apps\agent2api -DataDir D:\data\agent2api -Port 8080

# 日常管理
Get-Service Agent2API
Restart-Service Agent2API
Stop-Service Agent2API

# 解除安裝（保留資料）；加 -Purge 連程式與資料一起刪
.\install-service.ps1 -Uninstall
```

**一鍵更新**：標準 Windows 服務安裝可在「設定 → 更新」點擊「一鍵更新」。確認後自動下載 Windows x64 伺服器套件，獨立驗證官方摘要，由臨時升級程序停止服務、等待檔案占用釋放、備份替換並重新啟動。確認新版服務執行後頁面自動重新整理；帳號、設定和資料不刪除。

**舊安裝接入 / 手動升級**：把新版伺服器套件解壓縮到新的目錄，以管理員身分執行一次 `install-service.ps1`。腳本預設保留已登記的安裝目錄、資料目錄、連接埠、環境設定和服務帳號；只有明確傳入的連接埠等選項才覆蓋原值，目錄遷移需單獨進行。此次接入完成後可使用面板一鍵更新。

程式目錄僅系統和管理員可寫，升級工作目錄為 `<安裝目錄>\.service-update`，不新增常駐服務。`AGENT2API_WINDOWS_UPDATE=0` 可在服務環境變數中關閉入口。自訂服務帳號、目錄連結、網路路徑及受外部處理程序群組託管的部署保留手動升級，不自動提升權限。替換失敗會恢復舊檔案；新版啟動未確認時保留升級日誌與備份，不自動回退資料庫。

> **兩個 Windows 特有的坑，腳本已經處理好了**：
> 服務行程的工作目錄是 `C:\Windows\system32` 而不是 exe 所在目錄 —— 介面目錄靠
> exe 路徑定位，不受影響；資料目錄則由腳本明確寫入服務登錄檔的
> `AGENT2API_PROXY_HOME`（不設的話會落到 LocalSystem 的
> `C:\Windows\system32\config\systemprofile` 下，幾乎不可能找到）。
> 服務沒有主控台，所以日誌同時落檔案 `C:\ProgramData\Agent2API\logs\server.log`。

### Linux（systemd）

```bash
tar -xzf agent2api-server-linux-amd64.tar.gz
cd agent2api-server-linux-amd64      # 或解包後的目錄名
sudo bash install.sh
```

腳本會：預設以**目前登入帳號**執行（不新建不可登入系統帳號；透過 `sudo` 執行自動取目前登入使用者，直接 `root` 登入則取 `root`；也可用 `sudo bash install.sh --user <使用者名稱>` 指定其他已存在的登入帳號），裝程式到 `/opt/agent2api`、資料落 `/var/lib/agent2api`、設定寫到 `/etc/agent2api/agent2api.env`、裝 systemd 單元並 `enable + start`。

服務僅放行資料目錄與該使用者主目錄的讀寫權限（程式目錄、系統目錄與其他使用者主目錄仍維持唯讀保護），裝完即支援**遠端切換用戶端帳號、遠端設定伺服器用戶端、安裝 MCP/Skill 與伺服器直連用量採集**。如需完全隔離部署，建議使用 Docker。

```bash
# 升級（保留資料與設定，舊二進位檔備份為 .bak；舊版隔離模式安裝會自動無損遷移至目前登入帳號）
sudo bash install.sh --upgrade

# 解除安裝（保留資料）；加 --purge 連資料與設定一起刪（絕不刪除個人登入帳號）
sudo bash install.sh --uninstall

# 日常管理
systemctl status agent2api
systemctl restart agent2api
journalctl -u agent2api -f
```

開機自動啟動、崩潰自動拉起（`Restart=always`）、SIGTERM 優雅停機（等在途請求跑完
再結束，SSE 長連線不會被打斷）都已配好。設定改 `/etc/agent2api/agent2api.env`
後 `systemctl restart agent2api` 生效。

> **systemd 一鍵更新**：標準安裝均包含受限升級程式，在面板點擊「一鍵更新」並確認後，會下載、獨立驗證官方校驗值、備份替換、重新啟動並確認新版服務。服務執行帳號、帳號資料與設定均保持不變，程式目錄始終由 root 保護。
>
> 早期以隔離帳號 `agent2api` 安裝的機器，面板仍可正常一鍵更新；若需自動遷移至目前登入帳號以解鎖遠端用戶端功能，下載新版伺服器套件後在解壓目錄執行一次 `sudo bash install.sh --upgrade` 即可（保留全部帳號與設定）。非官方受管的自訂服務帳號或安裝路徑不會被腳本強制改寫，繼續使用原部署方式升級。`AGENT2API_SYSTEMD_UPDATE=0` 可關閉面板入口；停用 `agent2api-updater.socket` 可停用升級元件。`AGENT2API_SELF_UPDATE` 仍為 Docker 專用，不要在裸機開啟。
>
> 更新元件透過本機 socket 運作，不開放網路連接埠。發布策略與校驗資訊只從官網取得；獨立驗證需要代理時，可在 `/etc/agent2api/updater.env` 設定 `HTTPS_PROXY`。替換失敗會還原；新版啟動未確認成功時保留 `/opt/agent2api/.before-update-*` 恢復檔案並報告失敗，不自動回退資料庫。

### 裝完之後

兩個平台都一樣 —— 開啟瀏覽器：

```
http://<伺服器IP>:3065/
```

1. 首次進入會引導**註冊管理員帳號**（也可以用環境變數預置，見下）
2. 登入後在「閘道 Key」頁建立一把 API Key
3. 客戶端 `base_url` 填 `http://<伺服器IP>:3065/v1`，`api_key` 填剛建的那把

> ⚠️ **建 Key 之前 `/v1/*` 會拒絕服務**（fail-closed）。這是刻意的：伺服器端形態
> 綁 `0.0.0.0`，沒配 Key 就把上游額度對全網開放是不可接受的。

### 無人值守部署

管理員和閘道 Key 都能用環境變數預置，跳過瀏覽器裡的手動步驟：

| 變數 | 說明 |
| --- | --- |
| `AGENT2API_ADMIN_USER` + `AGENT2API_ADMIN_PASSWORD` | 預置管理員（密碼明文填，啟動時自動轉 bcrypt）；也可用 `AGENT2API_ADMIN_PASSWORD_HASH` 直接給雜湊 |
| `AGENT2API_PROXY_API_KEY` | 預置一把閘道 Key，跳過「面板裡建第一把」 |
| `AGENT2API_PROXY_HOME` | 資料目錄 |
| `AGENT2API_HOST` / `AGENT2API_PROXY_PORT` | 監聽位址（預設 `0.0.0.0`）/ 連接埠（預設 `3065`） |
| `AGENT2API_TLS_CERT` / `AGENT2API_TLS_KEY` | PEM 憑證鏈和未加密私密金鑰路徑。同時設定後，閘道和面板都使用 HTTPS，連接埠不變。兩者皆空時使用 HTTP，缺一項或載入失敗時拒絕啟動。 |
| `AGENT2API_TRUSTED_PROXIES` | 可信反向代理 IP/CIDR 白名單（逗號分隔，如 `127.0.0.1/32,10.0.0.0/8`）。預設留空不信任轉發標頭；僅直連對端命中白名單時從 `X-Forwarded-For` 由右向左解析真實用戶端 IP |
| `AGENT2API_IP_WHITELIST` | 全域 IP 白名單唯讀補充規則（逗號分隔 IP/CIDR，如 `10.0.0.0/8,203.0.113.5`）。與資料庫規則合併生效，介面唯讀顯示 |
| `AGENT2API_IP_WHITELIST_DISABLE` | 設為 `1` / `true` / `on` 臨時旁路全域 IP 白名單（誤鎖應急解鎖用；排障後請移除並重啟） |
| `AGENT2API_PANEL_ENTRY` | 指定管理面板登入安全入口路徑（6～64 位字母、數字、`-`、`_`，如 `my-panel-8a3f`）。設定後未透過 `/<入口>` 存取面板或登入介面將回傳 404，介面唯讀顯示 |
| `AGENT2API_PANEL_ENTRY_DISABLE` | 設為 `1` / `true` / `on` 臨時旁路登入安全入口（忘記入口應急解鎖用；恢復後請移除並重啟） |
| `AGENT2API_ALLOW_API_KEY_MANAGEMENT` | 覆寫「管理員登入開啟後是否允許不受限 API Key 存取一般管理介面」（`1`/`true`/`0`/`false`）。未設定時跟隨面板設定（預設關閉）；高危安全設定仍硬性要求管理員工作階段 |
| `AGENT2API_GATEWAY_MAX_BODY_BYTES` | 推論請求本文上限（正整數位元組數，預設無限制）。超限時回傳 HTTP 413。 |
| `AGENT2API_PANEL_PORT` | 面板分連接埠：管理面單獨監聽該連接埠，主連接埠只留 `/v1/*` |
| `AGENT2API_ALLOW_NO_KEY` | 設 `1` 關閉 fail-closed（僅純內網） |
| `AGENT2API_LOG_FILE` | 日誌檔路徑，預設 `{資料目錄}/logs/server.log` |
| `AGENT2API_VERBOSE` | 設 `1` 開啟 debug 日誌 |
| `AGENT2API_BUN_PATH` | 指定本機 Bun 執行檔絕對路徑（需 1.2.0+），用於執行第三方相容腳本外掛，優先級高於介面設定 |
| `AGENT2API_AGY_MAX_POOLED_PROCS` | Antigravity `agy acp` 閒置行程池上限（預設 `4`，範圍 0~64；設為 `0` 時閒置行程用完即關） |
| `AGENT2API_AGY_IDLE_TTL_SECS` | Antigravity `agy acp` 閒置行程逾時回收時間（秒，預設 `180`，範圍 10~3600） |
| `AGENT2API_SAFEGUARDS_ENABLED` | 開啟 Claude Code Auto mode 伺服器端安全檢查：預設 `0` 關閉，設為 `1` 開啟（面板「設定 → 閘道 → Claude Code 自動模式安全檢查」儲存的設定優先於環境變數） |
| `AGENT2API_SAFEGUARDS_CLASSIFIER_MODEL` | Claude Code Auto mode 安全審核模型（填寫閘道內任意已啟用模型、別名或路由組，建議使用輕量模型；面板儲存的設定優先於環境變數） |
| `AGENT2API_SAFEGUARDS_TIMEOUT_SECS` | Claude Code Auto mode 單次安全審核逾時（秒，預設 `20`，範圍 5~120；面板儲存的設定優先於環境變數） |

**HTTPS**

- 啟用後原連接埠只接受 HTTPS，HTTP 請求會中斷，不會自動重新導向。請把瀏覽器書籤、AI 用戶端和手機 App 的網址從 `http://` 改成 `https://`。本機 Agent 使用 `https://127.0.0.1` 時，用戶端必須信任憑證，且憑證須涵蓋該 IP。
- 伺服器每 30 秒檢查檔案，Unix 也可傳送 `SIGHUP` 立即檢查。新憑證和私密金鑰相符後才用於新連線。更新失敗時保留舊憑證並重試，不影響現有連線。Docker 請以唯讀方式掛載整個憑證目錄（例如 `./certs:/tls:ro`），讓容器能看見續期時替換的檔案。
- 在 Linux 上，`install.sh` 預設使用目前登入帳號執行 systemd 服務。若該帳號無法讀取 Certbot 的 `/etc/letsencrypt/live` 或 `archive` 目錄，請在續期後將憑證鏈和私密金鑰部署到服務帳號可讀的專用目錄（如 `/etc/agent2api/tls`），並限制私密金鑰的讀取權限。只有啟用 HTTPS 才會處理 `SIGHUP`，HTTP 模式下傳送此訊號預設會終止程序。

Linux 寫在 `/etc/agent2api/agent2api.env`；Windows 改服務登錄檔的
`HKLM\SYSTEM\CurrentControlSet\Services\Agent2API\Environment`（`install-service.ps1`
已經寫好基礎項，重跑時保留既有設定，只依明確傳入的參數修改對應項目）。

> **帳號無法預置**：帳號需要掃碼 / 驗證碼 / 貼上憑證，這一步由上游協定決定，
> 繞不過去。批量部署可以把已經配好的**資料目錄整個拷過去**（SQLite 庫 +
> `account.key` 在同一個目錄裡），帳號隨之遷移。

**Trae 回答完整性檢查（桌面端 / 伺服器端 / Docker）**：預設開啟。僅在排查相容性誤判時，才為閘道行程設定 `AGENT2API_TRAE_NO_REQUIRE_TERMINAL=1`（也接受 `true` / `yes` / `on`），再重新啟動閘道，讓外掛繼承新環境。關閉後可能再次把缺少上游結束訊號的半截回答視為成功；移除該變數並重新啟動即可恢復檢查。此開關需要包含此修復的「提供商增強」外掛。

## Docker

映像標籤：`latest` 跟隨最新正式版，`beta` 跟隨最新 beta 預發布版；也可使用完整版本號（例如 `3.3.0-beta.3`）固定版本。要使用 beta，將下方命令或 Compose 設定中的 `aimodcc/agent2api:latest` 改為 `aimodcc/agent2api:beta`；更新時執行 `docker compose pull && docker compose up -d`。beta 發布不會改動 `latest`，手動開發建置只更新 `dev`。同一份映像也同步發布在 GitHub Container Registry：把映像名稱換成 `ghcr.io/aimod-cc/agent2api` 即可，標籤規則完全相同。

```bash
docker run -d --name agent2api --restart unless-stopped \
  -p 3065:3065 -v ./data:/data \
  aimodcc/agent2api:latest
```

瀏覽器開啟 `http://<主機>:3065`，首次進入會引導**註冊管理員帳號**；登入後在「閘道 Key」頁建立一把 API Key 給客戶端用 —— `http://<主機>:3065/v1` 即 OpenAI 相容端點（未建立 Key 前拒絕轉發）。所有狀態（SQLite 資料庫 / 設定 / 日誌）都落在 `./data` 一個卷裡。

compose 使用者（amd64 / arm64 都有映像）：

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

環境變數（都可選）：

| 變數 | 說明 |
| --- | --- |
| `AGENT2API_ADMIN_USER` + `AGENT2API_ADMIN_PASSWORD` | 預置管理員帳號密碼（密碼明文填，啟動時自動轉雜湊）；不填走面板註冊 |
| `AGENT2API_PANEL_PORT` | 面板分連接埠：設定後面板（介面 + `/api/*`）單獨監聽該連接埠，公網只映射主連接埠即可把管理面留在內網（面板連接埠綁定迴環位址，寫 `127.0.0.1:3066:3066`） |
| `AGENT2API_HOST` / `AGENT2API_PROXY_PORT` | 監聽位址（預設 `0.0.0.0`）/ 連接埠（預設 `3065`） |
| `AGENT2API_TLS_CERT` / `AGENT2API_TLS_KEY` | PEM 憑證鏈和未加密私密金鑰路徑。同時設定後，閘道和面板都使用 HTTPS，連接埠不變。兩者皆空時使用 HTTP，缺一項或載入失敗時拒絕啟動。 |
| `AGENT2API_TRUSTED_PROXIES` | 可信反向代理 IP/CIDR 白名單（逗號分隔，如 Docker 預設橋接 `172.17.0.1/32` 或內網段 `172.16.0.0/12`）。預設留空不信任轉發標頭；僅直連對端命中白名單時從 `X-Forwarded-For` 由右向左解析真實用戶端 IP。經 Nginx 等反向代理存取時務必設定，避免登入防爆破將橋接 IP 一併封鎖 |
| `AGENT2API_IP_WHITELIST` | 全域 IP 白名單唯讀補充規則（逗號分隔 IP/CIDR，如 `10.0.0.0/8,203.0.113.5`）。與資料庫規則合併生效，介面唯讀顯示 |
| `AGENT2API_IP_WHITELIST_DISABLE` | 設為 `1` / `true` / `on` 臨時旁路全域 IP 白名單（誤鎖應急解鎖用；排障後請移除並重啟） |
| `AGENT2API_PANEL_ENTRY` | 指定管理面板登入安全入口路徑（6～64 位字母、數字、`-`、`_`，如 `my-panel-8a3f`）。設定後未透過 `/<入口>` 存取面板或登入介面將回傳 404，介面唯讀顯示 |
| `AGENT2API_PANEL_ENTRY_DISABLE` | 設為 `1` / `true` / `on` 臨時旁路登入安全入口（忘記入口應急解鎖用；恢復後請移除並重啟） |
| `AGENT2API_ALLOW_API_KEY_MANAGEMENT` | 覆寫「管理員登入開啟後是否允許不受限 API Key 存取一般管理介面」（`1`/`true`/`0`/`false`）。未設定時跟隨面板設定（預設關閉）；高危安全設定仍硬性要求管理員工作階段 |
| `AGENT2API_GATEWAY_MAX_BODY_BYTES` | 推論請求本文上限（正整數位元組數，預設無限制）。超限時回傳 HTTP 413。 |
| `AGENT2API_ALLOW_NO_KEY` | 設 `1` 關閉 fail-closed（未設 Key 也放行 `/v1`，僅限純內網） |
| `AGENT2API_CAPTCHA_ENABLED` | 登入頁人機驗證元件：預設 `1` 開啟，`0` 關閉 |
| `TZ` | 容器进程時區（預設 `Asia/Shanghai`）：報表／請求日誌按天切分、帳號預熱、積分日報、Key 用量與限速視窗、日誌保留都跟隨它。非中國區請明確設為 `UTC` 等；改動會平移這些按天邊界（升級時屬行為變更） |
| `AGENT2API_SELF_UPDATE` | 容器內的更新入口：預設 `1` 開啟（面板可「下載並更新」）；設 `0` 關閉，只走手動升級 |
| `AGENT2API_IMAGE_CACHE_MB` | 生成圖片的下載記憶體快取上限（MiB，預設 `128`，範圍 8~4096）。寫壞 / 越界回落預設值 |
| `AGENT2API_IMAGE_COMPRESS_CACHE_MB` | 工作階段圖片壓縮結果的記憶體快取上限（MiB，預設 `128`，範圍 8~4096，口徑同上） |
| `AGENT2API_AGY_MAX_POOLED_PROCS` | Antigravity `agy acp` 閒置行程池上限（預設 `4`，範圍 0~64；設為 `0` 時閒置行程用完即關） |
| `AGENT2API_AGY_IDLE_TTL_SECS` | Antigravity `agy acp` 閒置行程逾時回收時間（秒，預設 `180`，範圍 10~3600） |
| `AGENT2API_SAFEGUARDS_ENABLED` | 開啟 Claude Code Auto mode 伺服器端安全檢查：預設 `0` 關閉，設為 `1` 開啟（面板「設定 → 閘道 → Claude Code 自動模式安全檢查」儲存的設定優先於環境變數） |
| `AGENT2API_SAFEGUARDS_CLASSIFIER_MODEL` | Claude Code Auto mode 安全審核模型（填寫閘道內任意已啟用模型、別名或路由組，建議使用輕量模型；面板儲存的設定優先於環境變數） |
| `AGENT2API_SAFEGUARDS_TIMEOUT_SECS` | Claude Code Auto mode 單次安全審核逾時（秒，預設 `20`，範圍 5~120；面板儲存的設定優先於環境變數） |

軟體與外掛更新只透過 [Agent2API 官網](https://agent2api.dev/downloads) 檢查版本和下載安裝套件，不再支援自訂更新來源或 GitHub 加速來源，也不需要 GitHub 權杖。連線官網的對外代理仍可在「更新設定」中選擇。

從原始碼建置：複製本專案後 `docker compose up -d --build`（映像裡只有閘道與面板，不含 Rust 工具鏈）。

### 記憶體佔用

映像裡的閘道（Linux 目標）已內建 jemalloc 記憶體配置器。長時間執行、多帳號並行轉發時，它比系統內建的配置器更不容易產生記憶體碎片、RSS 也不容易緩慢成長 —— 這正是小記憶體機器最常被拖垮或 OOM 的一環。

小記憶體機器建議給容器設一個記憶體上限：超限時核心會終止行程，再由 `restart: unless-stopped` 拉起，表現為「重啟一次」，而不是把主機（或同機其它服務）拖垮。

```bash
# docker run
docker run -d --name agent2api --restart unless-stopped --memory=1g \
  -p 3065:3065 -v ./data:/data \
  aimodcc/agent2api:latest
```

compose 使用者在服務裡加一行 `mem_limit: 1g`（`docker-compose.yml` 已附註解示例）；swarm 或 `docker compose --compatibility` 用 `deploy.resources.limits.memory`。1g 只是起點，依實際併發量調整。

兩處常駐記憶體的圖片快取上限都能用環境變數調小（預設各 `128` MiB）：`AGENT2API_IMAGE_CACHE_MB`（生成圖片的下載快取）、`AGENT2API_IMAGE_COMPRESS_CACHE_MB`（工作階段圖片壓縮結果快取）。寫壞或越界會回落預設值，不會讓服務起不來。

`MALLOC_ARENA_MAX=2` 這類 glibc 配置器調校，只對**沒有內建 jemalloc 的形態**有意義（舊版映像、自行編譯的伺服器端、桌面端）；本映像已不需要設定它。

**網頁面板的功能差異**（源於「沒有本機桌面客戶端」）：網頁登入（WorkBuddy / Qoder / Cline）、手機驗證碼、貼上憑證完全可用；需要本機回呼的網頁登入（AutoClaw / CatPaw / Accio / CodeArts / Trae）與「匯入本機登入狀態」不可用，請改用貼上憑證。桌面端開著「同時開放網頁管理面板」時，用瀏覽器存取該面板也是這一套差異 —— 同一份介面、同一套判定。

### 容器內更新（選用）

面板的「軟體更新」頁在容器裡能直接「下載並更新」：從官網取得 `agent2api-server-linux-<arch>.tar.gz`，核對官網公布的 SHA-256 校驗值後替換執行檔與 `ui/`，再讓行程正常結束，由 `restart` 策略啟動同一個容器。由 `AGENT2API_SELF_UPDATE` 控制（Dockerfile 預設 `1`），設為 `0` 則只走手動升級。

同一個 `agent2api-server-linux-<arch>.tar.gz` 也是 [Linux 伺服器端](#linuxsystemd) 的安裝包：包內的 `agent2api-server` 與 `ui/` 是這條更新鏈按名取得的項目，另外還帶著 `install.sh` / `agent2api.service` / `agent2api.env.example`。容器更新鏈只認前兩個項目（其餘讀完即丟，見 `selfupdate::extract_bundle`），所以一份產物同時服務兩種用途 —— 容器裡解包替換，裸機上解包跑 `install.sh`。

代價要清楚：更新後容器標籤與**實際執行的版本會漂移**（`docker inspect` 顯示的仍是舊 tag），執行 `docker compose pull && up -d` 重建容器會回到映像裡的版本。想固定版本就別開這個入口。

## 驗證與客戶端接入

閘道起來後，用 curl 確認連線性（`model` 填 `GET /v1/models` 裡任一實際存在的名字）：

```bash
curl http://127.0.0.1:3065/health
curl http://127.0.0.1:3065/v1/models

curl http://127.0.0.1:3065/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"你好"}],"stream":true}'
```

客戶端接入範例（Python SDK）：

```python
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:3065/v1", api_key="sk-local")
resp = client.chat.completions.create(
    model="deepseek-v4.1-flash",     # 清單裡有哪家就是哪家，見 GET /v1/models
    messages=[{"role": "user", "content": "你好"}],
)
print(resp.choices[0].message.content)
```

**瀏覽器裡的頁面**（自建 Web UI 等）用 `fetch` 直連會被跨來源預檢拒絕——閘道預設不回應 CORS，預檢落到 API Key 校驗上得 401。兩種解法：① 設定頁「安全 → 閘道跨來源存取」開啟（來源 `*`；此時任何網頁都能借本機閘道打上游，建議同時設定「閘道 Key」）；② 頁面與閘道同來源——本地靜態服務託管頁面並把 `/v1` 反向代理到 `127.0.0.1:3065`。

<a id="區域網路存取"></a>

## 網路存取

桌面端預設只監聽 `127.0.0.1`。在「設定 → 閘道 → 網路存取」開啟「允許其他裝置存取閘道」後，改為監聽所有 IPv4 網路介面卡（`0.0.0.0`）。**這不是僅限區域網路的限制，也不會自動開放到公網**；實際存取範圍取決於網路路由、連接埠轉送與防火牆。介面分開顯示本機 API 位址和網頁管理位址，連線時使用目標裝置可達的位址，顯示本機位址不代表公網可達。開啟前必須註冊面板管理員：管理介面要求管理員工作階段或閘道 Key，API 呼叫需要已啟用的閘道 Key，沒有時自動建立一把「預設」Key。「同時開放網頁管理面板」預設關閉。修改任一開關都需要重新啟動應用程式。

桌面安裝包含有網頁面板資源 `ui/`。開啟「同時開放網頁管理面板」後，能連線到閘道的裝置可用瀏覽器登入管理，存取範圍與閘道相同；關閉此項只停止提供網頁介面，不影響 API 轉發與本機桌面管理。**桌面視窗使用獨立的本機工作階段，不需要額外網頁登入**；瀏覽器存取面板時需要管理員帳號登入。

### 反向代理（Nginx）

若透過 Nginx 開放面板或閘道，除了調大 `proxy_read_timeout` 之外，還需注意：

- **面板即時推送（`/api/panel/events`）必須關閉緩衝與 gzip 壓縮**：伺服器每 15 秒發送一次心跳，並已附上 `X-Accel-Buffering: no` 與 `Cache-Control: no-cache, no-store, no-transform`，但若 Nginx 啟用了 `gzip on`（或前置 CDN / 反向代理啟用了回應緩衝與壓縮），小塊事件串流仍會被滯留在緩衝區中，導致前端逾時反覆重連。
- **保持 `/health` 原樣轉發**：面板會定期偵測 `/health` 回傳的 JSON 狀態；若反向代理攔截、改寫或未轉發 `/health`，頂部會反覆提示「未連上伺服器」。拆連接埠部署（設定 `AGENT2API_PANEL_PORT`）時，面板連接埠同樣提供 `/health`（`3.6.3` 及更早版本未在面板連接埠掛載此路徑，需在面板反向代理中將 `location = /health` 單獨轉發至閘道連接埠）。
- **透傳真實用戶端 IP（反向代理部署務必設定）**：閘道預設只讀取直連對端 IP，絕不預設信任 `X-Forwarded-For` 等請求標頭以防偽造；同時面板預設開啟連續登入失敗自動封鎖（僅豁免本機迴環 `127.0.0.1` / `::1`）。在 **Docker 橋接網路 + Nginx 反向代理** 下若未設定白名單，所有訪客流量都會落到容器橋接位址（如 `172.17.0.1`），一旦觸發連續失敗封鎖，會將包含管理員在內的所有經反代存取者一併攔下。請為閘道設定 `AGENT2API_TRUSTED_PROXIES`（同機反代填 `127.0.0.1/32`，Docker 預設橋接填 `172.17.0.1/32`，自訂容器網路依實際代理 IP/CIDR 填寫；多層代理依白名單由右向左剝離，不單獨讀取 `X-Real-IP`），並確保 Nginx 透傳 `X-Forwarded-For`。僅將確認受控的反向代理位址加入白名單，切勿填寫 `0.0.0.0/0`。

參考設定：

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

# 面板 SSE 即時推送：關閉緩衝與 gzip，避免心跳被滯留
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

> 若 Nginx 前方還有 CDN、WAF 或多層反向代理，同樣需要為 `/api/panel/events`（以及 `/v1/` 串流介面）關閉緩衝與壓縮。
>
> **Docker 反向代理下橋接 IP 已被誤封怎麼自救解封？**
>
> 1. **推薦（無需動資料庫）**：依上文為容器補上 `AGENT2API_TRUSTED_PROXIES`（例如 `172.17.0.1/32`）並確認 Nginx 已透傳 `X-Forwarded-For`，重啟容器後閘道會識別到你的真實訪客 IP，即可直接登入並在「設定 → 安全 → IP 黑名單與防爆破」中手動解封舊的橋接 IP。
> 2. **應急清空黑名單**：IP 黑名單會持久化保存在 `agent2api.db` 的 `kv` 表（鍵名 `panelIpBlacklist`）中，單純重啟不會清空。若暫時無法調整反向代理，可先停止容器／服務，刪除該紀錄後再重啟（不影響帳號、閘道 Key 與日誌）：
>
>    ```bash
>    docker compose stop
>    sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelIpBlacklist';"
>    docker compose start
>    ```
>
>    應急解封後仍請儘快補齊 `AGENT2API_TRUSTED_PROXIES`，避免再次觸發誤封。
>
> **全域 IP 白名單誤鎖如何應急解除？**
>
> 1. **推薦（臨時旁路）**：為服務或容器加上環境變數 `AGENT2API_IP_WHITELIST_DISABLE=1` 並重啟，即可臨時跳過白名單檢查；登入面板前往「設定 → 安全 → 全域 IP 白名單」修正規則或關閉開關後，記得移除該環境變數並再次重啟。
> 2. **資料庫清除**：白名單持久化保存在 `agent2api.db` 的 `kv` 表（鍵名 `panelIpWhitelist`）中。也可先停止服務／容器，執行 `sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelIpWhitelist';"` 後重啟（不影響帳號、閘道 Key 與日誌）。
>
> **忘記登入安全入口如何應急解除？**
>
> 1. **推薦（臨時旁路）**：為服務或容器加上環境變數 `AGENT2API_PANEL_ENTRY_DISABLE=1` 並重啟，即可臨時跳過安全入口檢查直接開啟登入頁；進入「設定 → 安全 → 管理面板安全入口」檢視、修改或關閉後，記得移除該環境變數並再次重啟。
> 2. **資料庫清除**：安全入口持久化保存在 `agent2api.db` 的 `kv` 表（鍵名 `panelSafeEntry`）中。也可先停止服務／容器，執行 `sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelSafeEntry';"` 後重啟（不影響帳號、閘道 Key 與日誌）。

## 手機端

手機端有三種形態，按需要選：

| 形態 | 怎麼裝 | 適合 |
| --- | --- | --- |
| **瀏覽器 / PWA** | 手機瀏覽器開啟 `/m`，可「加入主畫面」 | 臨時看、不想裝東西、iPhone 首選 |
| **Android APK** | 從[官網下載頁](https://agent2api.dev/downloads)或 Release 裝 `Agent2API-<版本>.apk` | 要圖示、要全螢幕、要管多台伺服器 |
| **iOS IPA** | 從[官網下載頁](https://agent2api.dev/downloads)或 Release 裝 `Agent2API-<版本>.ipa`（未簽名，需自行重簽） | 要圖示、要全螢幕 |

三者的介面是同一份程式碼，差別在「誰提供頁面」：PWA 由閘道提供（所以必須開「同時開放網頁管理面板」），APK / IPA 把介面打進包裡（所以離線也能起介面，且不需要那個開關）。

### 前置條件（按形態）

**桌面端（Windows / macOS / Linux）**：先開啟網路存取；瀏覽器 / PWA 還需開啟網頁管理面板。

1. 「設定 → 閘道 → 網路存取 → 允許其他裝置存取閘道」—— 允許其他裝置連線到閘道，實際範圍取決於網路與防火牆。開啟前需註冊面板管理員，沒有已啟用的閘道 Key 時自動建立一把「預設」Key。
2. 「設定 → 閘道 → 網路存取 → 同時開放網頁管理面板」—— 託管 `ui/` 靜態目錄。**瀏覽器 / PWA 形態需要它**（`/m` 由閘道提供，開關關著時 404）；**APK / IPA 不需要**（介面在包裡），但仍然要第 1 項，否則閘道只監聽 `127.0.0.1`，手機連不上。

兩項都要重新啟動後生效。

**伺服器端 / Docker**：不用額外開開關 —— 這兩種形態預設就監聽所有網路介面卡、預設託管 `ui/`（Dockerfile 裡 `AGENT2API_UI_DIR=/app/ui` 是寫死的）。只要容器或服務的埠對區域網路可達即可。若你手動設過 `AGENT2API_HOST=127.0.0.1`，改成 `0.0.0.0`；若 `AGENT2API_UI_DIR` 指向的目錄不存在，面板會 404 而 API 照常工作。

### 在手機上開啟（瀏覽器 / PWA）

`http://<閘道所在機器的區域網路 IP>:3065/m`

桌面端就是上一步介面給出的那個位址（形如 `192.168.1.23`），把埠後面的 `/v1` 換成 `/m`。Docker / 伺服器端用主機的區域網路 IP 與對應的埠。

首次開啟會跳到登入頁，用面板管理員帳號登入後自動回到手機端。沒註冊過管理員時，登入頁會先讓你建立一個。

### 安裝 APK（Android）

裝包後首次開啟是一個「伺服器」頁，流程只有三步：

1. 點「新增」，填閘道的 `IP 或網域:埠`（如 `192.168.1.23:3065`）。協定可寫 `http://` 或 `https://`，不寫預設 http；不寫埠時 http 補 3065、https 走標準 443；
2. 點「連線並儲存」—— 會先探活，連不上會當場說清楚是位址錯還是閘道沒開網路存取；
3. 彈出登入頁，輸入這台閘道的管理員帳號密碼（沒註冊過管理員的會變成「建立管理員」）。

**多台伺服器**：再點一次「新增」即可。每台的登入狀態各自獨立儲存 —— 切過去不用重新登入，切回來也一樣。入口在「設定 → 伺服器」，清單裡點哪台就切到哪台；**登入頁底部也有「換一臺伺服器」**，登出或被登出後不必先登入再找入口。

**APK 的已知限制**：

- 不寫協定時預設走 `http://` 區域網路位址，明文。風險面是「同一區域網路內可嗅探」，閘道本身仍然要管理員登入。想消除的話給閘道配 TLS（可用原生 HTTPS、反向代理或通道），在 App 裡填 `https://` 位址即可 —— 協定會原樣保留，憑證無效時探活會直接失敗。
- 介面隨 APK 版本走，不隨閘道升級。閘道升級後如果新增了頁面，要裝新版 APK 才看得到；純資料變化不受影響。

### 安裝 IPA（iOS）

Release 裡的 `Agent2API-<版本>.ipa` **預設是未簽名包** —— 蘋果不允許開發者隨意散佈可安裝的 App，未簽名包需要使用者用自己的 Apple ID 重簽一次。三條路：

| 方式 | 需要 | 有效期 |
| --- | --- | --- |
| **AltStore / SideStore / Sideloadly** | 一台電腦（首次）+ 免費 Apple ID | 7 天，到期重簽 |
| **Apple Developer Program** | $99/年，自己配憑證與描述檔 | 1 年 |
| **App Store / TestFlight** | $99/年 + 審核 | 長期 |

側載的具體步驟：把 `.ipa` 拖進 AltStore（或 SideStore），用 Apple ID 重簽後安裝。免費帳號限制：同時最多 3 個 App、每 7 天要重簽一次。

**iPhone 使用者如果只是想在手機上看閘道，直接用 Safari 開啟 `/m` 並「加入主畫面」即可**，不需要裝 IPA —— 觀感與原生應用幾乎一致，也省掉重簽的麻煩。

**IPA 的已知限制**：

- **應用內更新只能跳轉下載**：iOS 不允許 App 自己下載並安裝可執行程式碼，所以設定頁的「檢查更新」在 iOS 上提供「下載 IPA」（直連官方 CDN 下載 `.ipa` 供 AltStore / SideStore 或自簽安裝）與「官網下載頁」入口，不會像 Android 那樣直接在應用內下載覆蓋安裝。PWA 形態則走 Service Worker，重新整理即可。
- 區域網路 `http://` 閘道：`Info.plist` 已放開 ATS 明文限制並宣告了本機網路用途；首次連線時系統會跳「允許存取本機網路」，必須點允許，否則所有請求都會失敗且沒有提示。
- 其餘與 APK 相同：介面隨包版本走、協定預設 http。

### 安裝到主畫面（瀏覽器 / PWA）

可選，裝完就是全螢幕、無網址列。手機端「設定 → 安裝到桌面」裡直接給了入口：

- **Android / Chrome**：設定頁點「安裝到主畫面」（彈系統安裝框）；也可以走右上角選單 →「加入主畫面」/「安裝應用程式」
- **iOS / Safari**：Safari 沒有安裝介面，設定頁會寫明步驟 —— 分享 →「加入主畫面」

裝完從桌面圖示進入，直接落到手機端首頁。已在獨立視窗裡執行時，設定頁會顯示「已安裝」。

有新版本時頁面底部會浮出一條「重新啟動更新」：閘道升級後新版本的介面已經下好，點一下切過去（不點也不影響目前使用，下次開啟自然生效）。

> **為什麼沒有原生 App / 應用程式商店包**：手機端連的必然是**另一台機器上跑的閘道**（閘道要讀那台機器的登入態、寫它的設定檔，手機上跑不了）。它的本質是「遠端存取一個 HTTP 服務」，瀏覽器已經是最合適的載體 —— 同源認證、免安裝、跟著閘道一起升級。PWA 形態額外給了全螢幕與主畫面圖示，觀感與原生應用程式一致。
>
> **Service Worker（離線外殼）只在 `https` 或 `localhost` 下生效**：區域網路走的是 `http://<IP>`，瀏覽器不提供 SW，所以斷網時手機端打不開。這是瀏覽器的安全限制，不是功能缺失 —— 正常使用時閘道在線，不受影響。

### 能做什麼、不能做什麼

| 能做 | 不能做（請回桌面端） |
| --- | --- |
| 看報表、帳號狀態、餘額、請求日誌、執行日誌 | 新增帳號（掃碼 / 貼上權杖 / 匯入登入態） |
| 啟停帳號、重新整理憑證、刪除帳號 | 編輯帳號的憑證、代理、限流規則 |
| 一鍵簽到、看簽到記錄 | 逐項領取新手福利與套餐 |
| 啟停模型、按提供商篩選 | 改模型對應、思考等級、能力位 |
| 複製閘道 Key、啟停 Key | 新建 Key、設定可用範圍白名單 |
| 新增、編輯、刪除手動 HTTP / SOCKS5 代理，同步 EasyClash 端點，啟停與測試連通性 | —（代理訂閱與內建核心已下線） |
| 啟停定時任務、改間隔 | 改連接埠、路由、重試、逾時、資料保留 |
| 助手快捷查詢（餘額 / 重複模型 / 今日用量 / 限流帳號） | 助手的自由對話與工具呼叫 |
| 檢視 Agent 接管狀態、還原 | 改寫用戶端設定（手機讀不到本機檔案） |

桌面端側欄底部有「手機端開啟」入口，點開即是同一個頁面。
