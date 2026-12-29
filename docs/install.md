# 安装与部署

本页是三种交付形态的**完整安装与运维说明**：桌面端（Windows / macOS / Linux）、服务端（Windows / Linux，无界面）、Docker。不确定该选哪个，先看下面的对照表。

各形态装完之后**都在浏览器面板里管理**（加账号、建网关 Key、看报表）—— 面板与网关同端口，桌面端则额外有应用窗口。

**简体中文** | [English](./install.en.md) | [繁體中文](./install.zh-Hant.md) | [日本語](./install.ja.md) | [한국어](./install.ko.md) | [Português (BR)](./install.pt-BR.md)

## 目录

- [选哪种形态](#选哪种形态)
- [桌面端（Windows / macOS / Linux）](#桌面端windows--macos--linux)
- [服务端（Windows / Linux，无界面）](#服务端windows--linux无界面)
- [Docker](#docker)
- [验证与客户端接入](#验证与客户端接入)
- [网络访问](#网络访问)
- [手机端](#手机端)

## 选哪种形态

| 形态 | 产物 | 界面 | 说明 |
| --- | --- | --- | --- |
| **Windows 桌面端** | `Agent2API_<版本>_x64-setup.exe` | 应用窗口 | NSIS 安装包，默认装到 `C:\Program Files\Agent2API`，安装时需要管理员授权 |
| **macOS 桌面端** | `Agent2API_<版本>_universal.dmg` | 应用窗口 | 通用二进制（Apple Silicon 与 Intel 各编一遍再合并），最低 macOS 10.15 |
| **Linux 桌面端** | `Agent2API_<版本>_amd64.deb` 或 `Agent2API_<版本>_amd64.AppImage` | 应用窗口 | deb 装进系统（依赖 webkit2gtk-4.1 / gtk3）；AppImage 免安装单文件，任意发行版可用 |
| **Windows 服务端**（无 GUI） | `agent2api-server-windows-amd64.zip` | **浏览器面板** | 命令行安装、注册成 Windows 服务，见 [服务端](#服务端windows--linux无界面) |
| **Linux 服务端**（无 GUI） | `agent2api-server-linux-<arch>.tar.gz` | **浏览器面板** | 命令行安装、systemd 托管，同一个包也是容器内更新载荷 |
| **Docker** | `aimodcc/agent2api:latest` | **浏览器面板** | amd64 / arm64 双架构，见 [Docker](#docker) |

> 选哪个：**自己有桌面**（要托盘、开机自启、本机登录态导入）→ 桌面端；
> **服务器上没有图形界面**（Windows Server / Linux 服务器）→ 服务端包；
> **已经跑 Docker** → 镜像。
>
> 桌面端需要图形界面，**装不到无 GUI 的服务器上**。服务端包不链接任何
> WebView / GTK 依赖，一个可执行文件加一个 `ui/` 目录就能跑。

## 桌面端（Windows / macOS / Linux）

**桌面端**（Windows / macOS / Linux）安装后启动即可，**无需安装 Node 或任何其它运行时**；网关跑在应用进程内，托盘常驻。

1. 首次启动即在应用进程内启动本机网关（端口 3065）并打开主窗口；若检测到旧版本的数据目录或数据文件，会弹窗提示迁移，按指引操作即可。
2. 点「账号」页的「添加账号」，选提供商后按弹窗提示完成登录或填写凭证即可（方式以弹窗为准：网页登录 / 手机验证码 / 粘贴凭证 / 导入本机登录态）。
3. 把 OpenAI 客户端的 `base_url` 填成 `http://127.0.0.1:3065/v1`，`api_key` 随便填（例如 `sk-local`，未启用鉴权时服务端不校验）。

关闭窗口默认最小化到托盘，网关继续在后台转发；彻底退出请在托盘图标右键选「退出」。

> **macOS 首次打开与局域网权限**：dmg 里的应用默认采用临时签名（ad-hoc），未做付费 Apple Developer ID 签名与公证，Gatekeeper 会拦下首次启动 —— 到「系统设置 → 隐私与安全性」里手动放行一次即可。macOS 15+ 首次连接局域网服务时会弹出本地网络权限提示，允许即可；由于临时签名指纹随版本变化，覆盖升级后若局域网连接被拦截，可在「系统设置 → 隐私与安全性 → 本地网络」把 Agent2API 开关先关闭再重新打开。
>
> **Linux 桌面端**：托盘依赖 `libayatana-appindicator3`（多数桌面环境已自带）；若桌面环境下托盘图标不显示，装 `libayatana-appindicator3-1` 后重开即可。AppImage 首次运行前需要可执行位（`chmod +x`，程序在「打开安装包」时会自动补）。更新方式：deb 走系统安装器（装的时候会问一次密码），AppImage 是换文件即升级。
>
> **桌面端的差异**：AutoClaw 与智谱清言的「导入本机登录态」只在 Windows 可用（读的是 Windows 的 DPAPI 密文，macOS / Linux 上整段收起）；其余家（小浣熊 / CatPaw / Cline）读的是 `HOME` 下的明文文件，三个平台都可用。托盘、开机自启、网络访问与网页面板托管在 macOS / Linux 上同样支持。

## 服务端（Windows / Linux，无界面）

给**没有图形界面的服务器**用（Windows Server、Linux 服务器、云主机）。产物是同一份
`agent2api-server` 二进制：无窗口、无托盘、不链接 WebView / GTK，运行时不依赖
Node 或任何其它运行时。命令只负责**安装**，装完之后的管理（加账号、建 Key、
看报表）都在浏览器面板里做。

服务以系统服务方式常驻：开机自启、崩溃自动拉起、无控制台后台运行。

### Windows Server

下载 `agent2api-server-windows-amd64.zip`，解压后**以管理员身份**打开 PowerShell：

```powershell
Expand-Archive agent2api-server-windows-amd64.zip -DestinationPath C:\agent2api-pkg
cd C:\agent2api-pkg
.\install-service.ps1
```

脚本会：装程序到 `C:\Agent2API`、数据落到 `C:\ProgramData\Agent2API`、注册名为
`Agent2API` 的 Windows 服务（`LocalSystem`，开机自启）、加防火墙入站规则，然后启动。

```powershell
# 自定义位置与端口
.\install-service.ps1 -InstallDir D:\apps\agent2api -DataDir D:\data\agent2api -Port 8080

# 日常管理
Get-Service Agent2API
Restart-Service Agent2API
Stop-Service Agent2API

# 卸载（保留数据）；加 -Purge 连程序与数据一起删
.\install-service.ps1 -Uninstall
```

**一键更新**：标准 Windows 服务安装可在「设置 → 更新」点击「一键更新」。确认后自动下载 Windows x64 服务端包，独立校验官方摘要，由临时升级进程停止服务、等待文件占用释放、备份替换并重新启动。确认新版服务运行后页面自动刷新；账号、配置和数据不删除。

**旧安装接入 / 手动升级**：把新版服务端包解压到新的目录，以管理员身份运行一次 `install-service.ps1`。脚本默认保留已登记的安装目录、数据目录、端口、环境配置和服务账号；只有显式传入的端口等选项才覆盖原值，目录迁移需单独进行。此次接入完成后可使用面板一键更新。

程序目录仅系统和管理员可写，升级工作目录为 `<安装目录>\.service-update`，不新增常驻服务。`AGENT2API_WINDOWS_UPDATE=0` 可在服务环境变量中关闭入口。自定义服务账号、目录链接、网络路径及受外部进程组托管的部署保留手动升级，不自动提权。替换失败会恢复旧文件；新版启动未确认时保留升级日志与备份，不自动回退数据库。

> **两个 Windows 特有的坑，脚本已经处理好了**：
> 服务进程的工作目录是 `C:\Windows\system32` 而不是 exe 所在目录 —— 界面目录靠
> exe 路径定位，不受影响；数据目录则由脚本显式写入服务注册表的
> `AGENT2API_PROXY_HOME`（不设的话会落到 LocalSystem 的
> `C:\Windows\system32\config\systemprofile` 下，几乎不可能找到）。
> 服务没有控制台，所以日志同时落文件 `C:\ProgramData\Agent2API\logs\server.log`。

### Linux（systemd）

```bash
tar -xzf agent2api-server-linux-amd64.tar.gz
cd agent2api-server-linux-amd64      # 或解包后的目录名
sudo bash install.sh
```

脚本会：默认以**当前登录账号**运行（不新建无登录系统账号；通过 `sudo` 运行自动取当前登录用户，直接 `root` 登录则取 `root`；也可用 `sudo bash install.sh --user <用户名>` 指定其他已有登录账号），装程序到 `/opt/agent2api`、数据落 `/var/lib/agent2api`、配置写到 `/etc/agent2api/agent2api.env`、装 systemd 单元并 `enable + start`。

服务仅放行数据目录与该用户主目录的读写权限（程序目录、系统目录与其他用户主目录仍保持只读保护），装完即支持**远程切换客户端账号、远程配置服务器客户端、安装 MCP/Skill 与服务器直连用量采集**。如需完全隔离部署，建议使用 Docker。

```bash
# 升级（保留数据与配置，旧二进制备份为 .bak；旧版隔离模式安装会自动无损迁移至当前登录账号）
sudo bash install.sh --upgrade

# 卸载（保留数据）；加 --purge 连数据与配置一起删（绝不删除个人登录账号）
sudo bash install.sh --uninstall

# 日常管理
systemctl status agent2api
systemctl restart agent2api
journalctl -u agent2api -f
```

开机自启、崩溃自动拉起（`Restart=always`）、SIGTERM 优雅停机（等在途请求跑完
再退出，SSE 长连接不会被打断）都已配好。配置改 `/etc/agent2api/agent2api.env`
后 `systemctl restart agent2api` 生效。

> **systemd 一键更新**：标准安装均包含受限升级程序，面板点击「一键更新」并确认后，会下载、独立核验官方校验值、备份替换、重启并确认新版服务。服务运行账号、账号数据与配置均保持不变，程序目录始终由 root 保护。
>
> 早期以隔离账号 `agent2api` 安装的机器，面板仍可正常一键更新；若需自动迁移到当前登录账号以解锁远程客户端功能，下载新版服务端包后在解压目录执行一次 `sudo bash install.sh --upgrade` 即可（保留全部账号与配置）。非官方受管的自定义服务账号或安装路径不会被脚本强行改写，继续使用原部署方式升级。`AGENT2API_SYSTEMD_UPDATE=0` 可关闭面板入口；停用 `agent2api-updater.socket` 可停用升级组件。`AGENT2API_SELF_UPDATE` 仍为 Docker 专用，不要在裸机开启。
>
> 更新组件通过本机 socket 工作，不开放网络端口。发布策略与校验信息只从官网取得；独立校验需要代理时，可在 `/etc/agent2api/updater.env` 设置 `HTTPS_PROXY`。替换失败会还原；新版启动未确认成功时保留 `/opt/agent2api/.before-update-*` 恢复文件并报告失败，不自动回退数据库。

### 装完之后

两个平台都一样 —— 打开浏览器：

```
http://<服务器IP>:3065/
```

1. 首次进入会引导**注册管理员账号**（也可以用环境变量预置，见下）
2. 登录后在「网关 Key」页创建一把 API Key
3. 客户端 `base_url` 填 `http://<服务器IP>:3065/v1`，`api_key` 填刚建的那把

> ⚠️ **建 Key 之前 `/v1/*` 会拒绝服务**（fail-closed）。这是刻意的：服务端形态
> 绑 `0.0.0.0`，没配 Key 就把上游额度对全网开放是不可接受的。

### 无人值守部署

管理员和网关 Key 都能用环境变量预置，跳过浏览器里的手动步骤：

| 变量 | 说明 |
| --- | --- |
| `AGENT2API_ADMIN_USER` + `AGENT2API_ADMIN_PASSWORD` | 预置管理员（密码明文填，启动时自动转 bcrypt）；也可用 `AGENT2API_ADMIN_PASSWORD_HASH` 直接给哈希 |
| `AGENT2API_PROXY_API_KEY` | 预置一把网关 Key，跳过「面板里建第一把」 |
| `AGENT2API_PROXY_HOME` | 数据目录 |
| `AGENT2API_HOST` / `AGENT2API_PROXY_PORT` | 监听地址（默认 `0.0.0.0`）/ 端口（默认 `3065`） |
| `AGENT2API_TLS_CERT` / `AGENT2API_TLS_KEY` | PEM 证书链和未加密私钥路径。同时设置后网关和面板都用 HTTPS，端口不变。两项均留空时仍用 HTTP，缺一项或加载失败时拒绝启动。 |
| `AGENT2API_TRUSTED_PROXIES` | 可信反代 IP/CIDR 白名单（逗号分隔，如 `127.0.0.1/32,10.0.0.0/8`）。默认留空不信任转发头；仅直连对端命中白名单时从 `X-Forwarded-For` 自右向左解析真实客户端 IP |
| `AGENT2API_IP_WHITELIST` | 全局 IP 白名单只读补充规则（逗号分隔 IP/CIDR，如 `10.0.0.0/8,203.0.113.5`）。与数据库规则合并生效，界面只读展示 |
| `AGENT2API_IP_WHITELIST_DISABLE` | 置 `1` / `true` / `on` 临时旁路全局 IP 白名单（误锁应急解锁用；排障后请移除并重启） |
| `AGENT2API_PANEL_ENTRY` | 指定管理面板登录安全入口路径（6～64 位字母、数字、`-`、`_`，如 `my-panel-8a3f`）。设置后未通过 `/<入口>` 访问面板或登录接口将返回 404，界面只读展示 |
| `AGENT2API_PANEL_ENTRY_DISABLE` | 置 `1` / `true` / `on` 临时旁路登录安全入口（忘记入口应急解锁用；恢复后请移除并重启） |
| `AGENT2API_ALLOW_API_KEY_MANAGEMENT` | 覆写「管理员登录开启后是否允许不受限 API Key 访问普通管理接口」（`1`/`true`/`0`/`false`）。未设置时跟随面板配置（默认关闭）；高危安全设置仍硬性要求管理员会话 |
| `AGENT2API_GATEWAY_MAX_BODY_BYTES` | 推理请求体上限（正整数字节数，默认不限）。超限返回 413。 |
| `AGENT2API_PANEL_PORT` | 面板分端口：管理面单独监听该端口，主端口只留 `/v1/*` |
| `AGENT2API_ALLOW_NO_KEY` | 置 `1` 关闭 fail-closed（仅纯内网） |
| `AGENT2API_LOG_FILE` | 日志文件路径，默认 `{数据目录}/logs/server.log` |
| `AGENT2API_VERBOSE` | 置 `1` 打开 debug 日志 |
| `AGENT2API_BUN_PATH` | 指定本机 Bun 可执行文件绝对路径（需 1.2.0+），用于运行第三方兼容脚本插件，优先级高于界面配置 |
| `AGENT2API_AGY_MAX_POOLED_PROCS` | Antigravity `agy acp` 空闲进程池上限（默认 `4`，范围 0~64；设为 `0` 时空闲进程用完即关） |
| `AGENT2API_AGY_IDLE_TTL_SECS` | Antigravity `agy acp` 空闲进程超时回收时间（秒，默认 `180`，范围 10~3600） |
| `AGENT2API_SAFEGUARDS_ENABLED` | 开启 Claude Code Auto mode 服务器端安全检查：默认 `0` 关闭，置 `1` 开启（面板「设置 → 网关 → Claude Code 自动模式安全检查」保存的配置优先于环境变量） |
| `AGENT2API_SAFEGUARDS_CLASSIFIER_MODEL` | Claude Code Auto mode 安全审核模型（填网关内任意已启用模型、别名或路由组，建议轻量模型；面板保存的配置优先于环境变量） |
| `AGENT2API_SAFEGUARDS_TIMEOUT_SECS` | Claude Code Auto mode 单次安全审核超时（秒，默认 `20`，范围 5~120；面板保存的配置优先于环境变量） |

**HTTPS**

- 启用后原端口只接受 HTTPS，HTTP 请求会断开，不会自动跳转。请把浏览器书签、AI 客户端和手机 App 里的地址从 `http://` 改成 `https://`。本机 Agent 使用 `https://127.0.0.1` 时，客户端必须信任证书，且证书需覆盖该 IP。
- 服务端每 30 秒检查一次文件，Unix 下也可发送 `SIGHUP` 立即检查。新证书与私钥匹配后才用于新连接。换证失败时保留旧证书并重试，已有连接不受影响。Docker 请只读挂载整个证书目录（如 `./certs:/tls:ro`），让容器能看到续签时替换的文件。
- Linux 上，`install.sh` 默认用当前登录账号运行 systemd 服务。若该账号无法读取 Certbot 的 `/etc/letsencrypt/live` 或 `archive` 目录，请在续签后将证书链和私钥部署到服务账号可读的专用目录（如 `/etc/agent2api/tls`），限制私钥读取权限。只有启用 HTTPS 后服务才处理 `SIGHUP`，HTTP 模式下发送该信号默认会终止进程。

Linux 写在 `/etc/agent2api/agent2api.env`；Windows 改服务注册表的
`HKLM\SYSTEM\CurrentControlSet\Services\Agent2API\Environment`（`install-service.ps1`
已经写好基础项，重跑时保留已有配置，只按显式参数修改对应项）。

> **账号无法预置**：账号需要扫码 / 验证码 / 粘贴凭证，这一步由上游协议决定，
> 绕不过去。批量部署可以把已经配好的**数据目录整个拷过去**（SQLite 库 +
> `account.key` 在同一个目录里），账号随之迁移。

**Trae 回答完整性检查（桌面端 / 服务端 / Docker）**：默认开启。只有排查兼容性误判时，才给网关进程设置 `AGENT2API_TRAE_NO_REQUIRE_TERMINAL=1`（也接受 `true` / `yes` / `on`），再重启网关让插件继承新环境。关闭后可能重新把缺少上游结束信号的半截回答当成成功；移除该变量并重启可恢复检查。此开关需要包含该修复的「提供商增强」插件。

## Docker

镜像标签：`latest` 跟随最新正式版，`beta` 跟随最新 beta 预发布版；也可用完整版本号（例如 `3.3.0-beta.3`）固定版本。要使用 beta，把下方命令或 Compose 配置中的 `aimodcc/agent2api:latest` 改为 `aimodcc/agent2api:beta`；更新时运行 `docker compose pull && docker compose up -d`。beta 发布不会改动 `latest`，手动开发构建只更新 `dev`。同一份镜像也同步发布在 GitHub 容器镜像库：把镜像名换成 `ghcr.io/aimod-cc/agent2api` 即可，标签规则完全相同。

```bash
docker run -d --name agent2api --restart unless-stopped \
  -p 3065:3065 -v ./data:/data \
  aimodcc/agent2api:latest
```

浏览器打开 `http://<主机>:3065`，首次进入会引导**注册管理员账号**；登录后在「网关 Key」页建一把 API Key 给客户端用 —— `http://<主机>:3065/v1` 即 OpenAI 兼容端点（未建 Key 前拒绝转发）。状态（SQLite 库 / 配置 / 日志）都在 `./data` 一个卷里。

compose 用户（amd64 / arm64 都有镜像）：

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

环境变量（都可选）：

| 变量 | 说明 |
| --- | --- |
| `AGENT2API_ADMIN_USER` + `AGENT2API_ADMIN_PASSWORD` | 预置管理员账号密码（密码明文填，启动时自动转哈希）；不填走面板注册 |
| `AGENT2API_PANEL_PORT` | 面板分端口：设后面板（界面 + `/api/*`）单独监听该端口，公网只映射主端口即可把管理面留在内网（面板端口绑回环，写 `127.0.0.1:3066:3066`） |
| `AGENT2API_HOST` / `AGENT2API_PROXY_PORT` | 监听地址（默认 `0.0.0.0`）/ 端口（默认 `3065`） |
| `AGENT2API_TLS_CERT` / `AGENT2API_TLS_KEY` | PEM 证书链和未加密私钥路径。同时设置后网关和面板都用 HTTPS，端口不变。两项均留空时仍用 HTTP，缺一项或加载失败时拒绝启动。 |
| `AGENT2API_TRUSTED_PROXIES` | 可信反代 IP/CIDR 白名单（逗号分隔，如 Docker 默认网桥 `172.17.0.1/32` 或内网段 `172.16.0.0/12`）。默认留空不信任转发头；仅直连对端命中白名单时从 `X-Forwarded-For` 自右向左解析真实客户端 IP。经 Nginx 等反代访问时务必配置，避免登录防爆破将网桥 IP 一并封禁 |
| `AGENT2API_IP_WHITELIST` | 全局 IP 白名单只读补充规则（逗号分隔 IP/CIDR，如 `10.0.0.0/8,203.0.113.5`）。与数据库规则合并生效，界面只读展示 |
| `AGENT2API_IP_WHITELIST_DISABLE` | 置 `1` / `true` / `on` 临时旁路全局 IP 白名单（误锁应急解锁用；排障后请移除并重启） |
| `AGENT2API_PANEL_ENTRY` | 指定管理面板登录安全入口路径（6～64 位字母、数字、`-`、`_`，如 `my-panel-8a3f`）。设置后未通过 `/<入口>` 访问面板或登录接口将返回 404，界面只读展示 |
| `AGENT2API_PANEL_ENTRY_DISABLE` | 置 `1` / `true` / `on` 临时旁路登录安全入口（忘记入口应急解锁用；恢复后请移除并重启） |
| `AGENT2API_ALLOW_API_KEY_MANAGEMENT` | 覆写「管理员登录开启后是否允许不受限 API Key 访问普通管理接口」（`1`/`true`/`0`/`false`）。未设置时跟随面板配置（默认关闭）；高危安全设置仍硬性要求管理员会话 |
| `AGENT2API_GATEWAY_MAX_BODY_BYTES` | 推理请求体上限（正整数字节数，默认不限）。超限返回 413。 |
| `AGENT2API_ALLOW_NO_KEY` | 置 `1` 关闭 fail-closed（未配 Key 也放行 `/v1`，仅限纯内网） |
| `AGENT2API_CAPTCHA_ENABLED` | 登录页人机验证：默认 `1` 开启，`0` 关闭 |
| `TZ` | 容器进程时区（默认 `Asia/Shanghai`）：报表/请求日志按天切分、账号预热、积分日报、Key 用量与限速窗口、日志保留都跟随它。非中国区请显式设为 `UTC` 等；改动会平移这些按天边界（升级时属行为变更） |
| `AGENT2API_SELF_UPDATE` | 容器内的更新入口：默认 `1` 开启（面板可「下载并更新」）；置 `0` 关闭，只走手动升级 |
| `AGENT2API_IMAGE_CACHE_MB` | 生成图片的内存下载缓存上限（MiB，默认 `128`，范围 8~4096）。写坏 / 越界回落默认值 |
| `AGENT2API_IMAGE_COMPRESS_CACHE_MB` | 会话图片压缩结果的内存缓存上限（MiB，默认 `128`，范围 8~4096，口径同上） |
| `AGENT2API_AGY_MAX_POOLED_PROCS` | Antigravity `agy acp` 空闲进程池上限（默认 `4`，范围 0~64；设为 `0` 时空闲进程用完即关） |
| `AGENT2API_AGY_IDLE_TTL_SECS` | Antigravity `agy acp` 空闲进程超时回收时间（秒，默认 `180`，范围 10~3600） |
| `AGENT2API_SAFEGUARDS_ENABLED` | 开启 Claude Code Auto mode 服务器端安全检查：默认 `0` 关闭，置 `1` 开启（面板「设置 → 网关 → Claude Code 自动模式安全检查」保存的配置优先于环境变量） |
| `AGENT2API_SAFEGUARDS_CLASSIFIER_MODEL` | Claude Code Auto mode 安全审核模型（填网关内任意已启用模型、别名或路由组，建议轻量模型；面板保存的配置优先于环境变量） |
| `AGENT2API_SAFEGUARDS_TIMEOUT_SECS` | Claude Code Auto mode 单次安全审核超时（秒，默认 `20`，范围 5~120；面板保存的配置优先于环境变量） |

软件与插件更新只通过 [Agent2API 官网](https://agent2api.dev/downloads) 检查版本和下载安装包，不再支持自定义更新源或 GitHub 加速源，也不需要 GitHub 令牌。连接官网的出网代理仍可在「更新设置」中选择。

从源码构建：克隆本仓库后 `docker compose up -d --build`（镜像里只有网关与面板，不含 Rust 工具链）。

### 内存占用

镜像里的网关（Linux 目标）已内置 jemalloc 内存分配器。长时间运行、多账号并发转发时，它比系统自带的分配器更不容易产生内存碎片、RSS 也不容易缓慢增长 —— 这正是小内存机器最常被拖垮或 OOM 的一环。

小内存机器建议给容器设一个内存上限：超限时内核杀掉进程，再由 `restart: unless-stopped` 拉起，表现为「重启一次」，而不是把宿主机（或同机其它服务）拖垮。

```bash
# docker run
docker run -d --name agent2api --restart unless-stopped --memory=1g \
  -p 3065:3065 -v ./data:/data \
  aimodcc/agent2api:latest
```

compose 用户在服务里加一行 `mem_limit: 1g`（`docker-compose.yml` 里已附注释示例）；swarm 或 `docker compose --compatibility` 用 `deploy.resources.limits.memory`。1g 只是起点，按实际并发量调。

两处常驻内存的图片缓存上限都能用环境变量调小（默认各 `128` MiB）：`AGENT2API_IMAGE_CACHE_MB`（生成图片的下载缓存）、`AGENT2API_IMAGE_COMPRESS_CACHE_MB`（会话图片压缩结果缓存）。写坏或越界会回落默认值，不会让服务起不来。

`MALLOC_ARENA_MAX=2` 这类 glibc 分配器调优，只对**没有内置 jemalloc 的形态**有意义（旧版镜像、自行编译的服务端、桌面端）；本镜像已不需要设它。

**网页面板的功能差异**（源于「没有本机桌面客户端」）：网页登录（WorkBuddy / Qoder / Cline）、手机验证码、粘贴凭证完全可用；需要本机回调的网页登录（AutoClaw / CatPaw / Accio / CodeArts / Trae）与「导入本机登录态」不可用，请改用粘贴凭证。桌面端开着「同时开放网页管理面板」时，用浏览器访问该面板也是这一套差异 —— 同一份界面、同一套判定。

### 容器内更新（可选）

面板的「软件更新」页在容器里能直接「下载并更新」：从官网获取 `agent2api-server-linux-<arch>.tar.gz`，核对官网发布的 SHA-256 校验值后替换可执行文件与 `ui/`，再让进程优雅退出，由 `restart` 策略拉起同一个容器。由 `AGENT2API_SELF_UPDATE` 控制（Dockerfile 默认 `1`），置 `0` 则只走手动升级。

同一个 `agent2api-server-linux-<arch>.tar.gz` 也是 [Linux 服务端](#linuxsystemd) 的安装包：包内的 `agent2api-server` 与 `ui/` 是这条更新链按名取的条目，另外还带着 `install.sh` / `agent2api.service` / `agent2api.env.example`。容器更新链只认前两个条目（其余读完即丢，见 `selfupdate::extract_bundle`），所以一份产物同时服务两种用途 —— 容器里解包替换，裸机上解包跑 `install.sh`。

代价要清楚：更新后容器标签与**实际运行的版本会漂移**（`docker inspect` 显示的仍是旧 tag），执行 `docker compose pull && up -d` 重建容器会回到镜像里的版本。想固定版本就别开这个入口。

## 验证与客户端接入

网关起来后，用 curl 确认联通性（`model` 填 `GET /v1/models` 里任一实际存在的名字）：

```bash
curl http://127.0.0.1:3065/health
curl http://127.0.0.1:3065/v1/models

curl http://127.0.0.1:3065/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"你好"}],"stream":true}'
```

客户端接入示例（Python SDK）：

```python
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:3065/v1", api_key="sk-local")
resp = client.chat.completions.create(
    model="deepseek-v4.1-flash",     # 名单里有哪家就是哪家，见 GET /v1/models
    messages=[{"role": "user", "content": "你好"}],
)
print(resp.choices[0].message.content)
```

**浏览器页面**（自建 Web UI 等）用 `fetch` 直连会被跨源预检拒绝——网关默认不应答 CORS，预检落到 API Key 校验上得 401。两种解法：① 设置页「安全 → 网关跨域访问」打开（来源 `*`；此时任何网页都能借本机网关打上游，建议同时配「网关 Key」）；② 页面与网关同源——本地静态服务托管页面并把 `/v1` 反代到 `127.0.0.1:3065`。

<a id="局域网访问"></a>

## 网络访问

桌面端默认只监听 `127.0.0.1`。在「设置 → 网关 → 网络访问」开启「允许其他设备访问网关」后，改为监听所有 IPv4 网卡（`0.0.0.0`）。**这不是仅限局域网的限制，也不会自动开放到公网**；实际可访问范围取决于网络路由、端口映射与防火墙。界面分开显示本机 API 地址和网页管理地址，连接时使用目标设备可达的地址，显示本机地址不代表公网可达。开启前必须注册面板管理员：管理接口要求管理员会话或网关 Key，API 调用需要启用的网关 Key，没有时自动创建一把「默认」Key。「同时开放网页管理面板」默认关闭。修改任一开关都需要重启应用。

桌面安装包带有网页面板资源 `ui/`。开启「同时开放网页管理面板」后，能连接到网关的设备可用浏览器登录管理，访问范围与网关相同；关闭此项只停止提供网页界面，不影响 API 转发与本机桌面管理。**桌面窗口使用独立的本机会话，不需要额外网页登录**；浏览器访问面板时需要管理员账号登录。

### 反向代理（Nginx）

若通过 Nginx 暴露面板或网关，除调大 `proxy_read_timeout` 外，还需注意：

- **面板实时推送（`/api/panel/events`）必须关闭缓冲与 gzip 压缩**：服务端每 15 秒发送一次心跳并已下发 `X-Accel-Buffering: no` 与 `Cache-Control: no-cache, no-store, no-transform`，但若 Nginx 启用了 `gzip on`（或前置 CDN/反代启用了响应缓冲与压缩），小块事件流仍会被攒在缓冲区里，导致前端超时反复重连。
- **保持 `/health` 原样转发**：面板会定期探测 `/health` 返回的 JSON 状态；若反代拦截、改写或未转发 `/health`，顶部会反复提示「未连接上服务器」。拆端口部署（设置 `AGENT2API_PANEL_PORT`）时，面板端口同样提供 `/health`（`3.6.3` 及更早版本未在面板端口挂载该路径，需在面板反代中将 `location = /health` 单独转发至网关端口）。
- **透传真实客户端 IP（反代部署务必配置）**：网关默认只读取直连对端 IP，绝不默认信任 `X-Forwarded-For` 等请求头以防伪造；同时面板默认开启连续登录失败自动封禁（仅豁免本机回环 `127.0.0.1` / `::1`）。在 **Docker 桥接网络 + Nginx 反代** 下若未配置白名单，所有访客流量都会落到容器网桥地址（如 `172.17.0.1`），一旦触发连续失败封禁会把包括管理员在内的所有经反代访问者一并拦住。请为网关配置 `AGENT2API_TRUSTED_PROXIES`（同机反代填 `127.0.0.1/32`，Docker 默认桥接填 `172.17.0.1/32`，自定义容器网络按实际反代 IP/CIDR 填写；多跳代理按白名单自右向左剥离，不单独读取 `X-Real-IP`），并确保 Nginx 透传 `X-Forwarded-For`。仅将确认为受控反代的地址加入白名单，切勿填 `0.0.0.0/0`。

参考配置：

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

# 面板 SSE 实时推送：关闭缓冲与 gzip，避免心跳被攒住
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

> 若 Nginx 前面还有 CDN、WAF 或多层反代，同样需要为 `/api/panel/events`（以及 `/v1/` 流式接口）关闭缓冲和压缩。
>
> **Docker 反代下网桥 IP 已被误封怎么自救解封？**
>
> 1. **推荐（无需动库）**：按上文为容器补上 `AGENT2API_TRUSTED_PROXIES`（例如 `172.17.0.1/32`）并确认 Nginx 已透传 `X-Forwarded-For`，重启容器后网关会识别到你的真实访客 IP，即可直接登录并在「设置 → 安全 → IP 黑名单与防爆破」中手动解封旧的网桥 IP。
> 2. **应急清空黑名单**：IP 黑名单会持久化保存在 `agent2api.db` 的 `kv` 表（键名 `panelIpBlacklist`）中，单纯重启不会清空。若暂时无法调整反代，可先停止容器 / 服务，删掉该记录再重启（不影响账号、网关 Key 与日志）：
>
>    ```bash
>    docker compose stop
>    sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelIpBlacklist';"
>    docker compose start
>    ```
>
>    应急解封后仍请尽快补全 `AGENT2API_TRUSTED_PROXIES`，避免再次触发误封。
>
> **全局 IP 白名单误锁怎么应急解除？**
>
> 1. **推荐（临时旁路）**：给服务或容器加上环境变量 `AGENT2API_IP_WHITELIST_DISABLE=1` 并重启，即可临时跳过白名单检查；登录面板进入「设置 → 安全 → 全局 IP 白名单」修正规则或关闭开关后，记得移除该环境变量并再次重启。
> 2. **数据库清除**：白名单持久化保存在 `agent2api.db` 的 `kv` 表（键名 `panelIpWhitelist`）中。也可先停止服务 / 容器，执行 `sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelIpWhitelist';"` 后重启（不影响账号、网关 Key 与日志）。
>
> **忘记登录安全入口怎么应急解除？**
>
> 1. **推荐（临时旁路）**：给服务或容器加上环境变量 `AGENT2API_PANEL_ENTRY_DISABLE=1` 并重启，即可临时跳过安全入口检查直接打开登录页；进入「设置 → 安全 → 管理面板安全入口」查看、修改或关闭后，记得移除该环境变量并再次重启。
> 2. **数据库清除**：安全入口持久化保存在 `agent2api.db` 的 `kv` 表（键名 `panelSafeEntry`）中。也可先停止服务 / 容器，执行 `sqlite3 ./data/agent2api.db "DELETE FROM kv WHERE key='panelSafeEntry';"` 后重启（不影响账号、网关 Key 与日志）。

## 手机端

手机端有三种形态，按需要选：

| 形态 | 怎么装 | 适合 |
| --- | --- | --- |
| **浏览器 / PWA** | 手机浏览器打开 `/m`，可「添加到主屏幕」 | 临时看、不想装东西、iPhone 首选 |
| **Android APK** | 从[官网下载页](https://agent2api.dev/downloads)或 Release 装 `Agent2API-<版本>.apk` | 要图标、要全屏、要管多台服务器 |
| **iOS IPA** | 从[官网下载页](https://agent2api.dev/downloads)或 Release 装 `Agent2API-<版本>.ipa`（未签名，需自行重签） | 要图标、要全屏 |

三者的界面是同一份代码，区别在「谁提供页面」：PWA 由网关出（所以必须开「同时开放网页管理面板」），APK / IPA 把界面打进包里（所以离线也能起界面，且不需要那个开关）。

### 前置条件（按形态）

**桌面端（Windows / macOS / Linux）**：先开启网络访问；浏览器 / PWA 还需开启网页管理面板。

1. 「设置 → 网关 → 网络访问 → 允许其他设备访问网关」—— 允许其他设备连接网关，实际范围取决于网络与防火墙。开启前需注册面板管理员，没有启用的网关 Key 时自动创建一把「默认」Key。
2. 「设置 → 网关 → 网络访问 → 同时开放网页管理面板」—— 托管 `ui/` 静态目录。**浏览器 / PWA 形态需要它**（`/m` 由网关出，开关关着时 404）；**APK / IPA 不需要**（界面在包里），但仍然要第 1 项，否则网关只监听 `127.0.0.1`，手机连不上。

两项都要重启生效。

**服务端 / Docker**：不用额外开开关 —— 这两种形态默认就监听所有网卡、默认托管 `ui/`（Dockerfile 里 `AGENT2API_UI_DIR=/app/ui` 是写死的）。只要容器或服务的端口对局域网可达即可。若你手工设过 `AGENT2API_HOST=127.0.0.1`，改成 `0.0.0.0`；若 `AGENT2API_UI_DIR` 指向的目录不存在，面板会 404 而 API 照常工作。

### 在手机上打开（浏览器 / PWA）

`http://<网关所在机器的局域网IP>:3065/m`

桌面端就是上一步界面给出的那个地址（形如 `192.168.1.23`），把端口后面的 `/v1` 换成 `/m`。Docker / 服务端用宿主机的局域网 IP 与映射出去的端口。

首次打开会跳到登录页，用面板管理员账号登录后自动回到手机端。没注册过管理员时，登录页会先让你创建一个。

### 安装 APK（Android）

装包后首次打开是一个「服务器」页，流程只有三步：

1. 点「添加」，填网关的 `IP 或域名:端口`（如 `192.168.1.23:3065`）。协议可写 `http://` 或 `https://`，不写默认 http；不写端口时 http 补 3065、https 走标准 443；
2. 点「连接并保存」—— 会先探活，连不上会当场说清楚是地址错还是网关没开网络访问；
3. 弹出登录页，输入这台网关的管理员账号密码（没注册过管理员的会变成「创建管理员」）。

**多台服务器**：再点一次「添加」即可。每台的登录状态各自独立保存 —— 切过去不用重新登录，切回来也一样。入口在「设置 → 服务器」，列表里点哪台就切到哪台；**登录页底部也有「换一台服务器」**，退出登录或被登出后不用先登进去再找入口。

**APK 的已知限制**：

- 不写协议时默认走 `http://` 局域网地址，明文。风险面是「同一局域网内可嗅探」，网关本身仍然要管理员登录。想消除的话给网关配 TLS（可用原生 HTTPS、反代或隧道），在 App 里填 `https://` 地址即可 —— 协议会被原样保留，证书无效时探活会直接失败。
- 界面随 APK 版本走，不随网关升级。网关升级后如果新增了页面，要装新版 APK 才看得到；纯数据变化不受影响。

### 安装 IPA（iOS）

Release 里的 `Agent2API-<版本>.ipa` **默认是未签名包** —— 苹果不允许开发者随意分发可安装的 App，未签名包需要用户用自己的 Apple ID 重签一次。三条路：

| 方式 | 需要 | 有效期 |
| --- | --- | --- |
| **AltStore / SideStore / Sideloadly** | 一台电脑（首次）+ 免费 Apple ID | 7 天，到期重签 |
| **Apple Developer Program** | $99/年，自己配证书与描述文件 | 1 年 |
| **App Store / TestFlight** | $99/年 + 审核 | 长期 |

侧载的具体步骤：把 `.ipa` 拖进 AltStore（或 SideStore），用 Apple ID 重签后安装。免费账号限制：同时最多 3 个 App、每 7 天要重签一次。

**iPhone 用户如果只是想在手机上看网关，直接用 Safari 打开 `/m` 并「添加到主屏幕」即可**，不需要装 IPA —— 观感与原生应用几乎一致，也省掉重签的麻烦。

**IPA 的已知限制**：

- **应用内更新只能跳转下载**：iOS 不允许 App 自己下载并安装可执行代码，所以设置页「检查更新」在 iOS 上会提供「下载 IPA」（直连官方 CDN 下载 `.ipa` 包，再交给 AltStore / SideStore 或证书重签安装）和「官网下载页」入口，不会像 Android 那样自动静默覆盖安装。PWA 形态则走 Service Worker，刷新即可。
- 局域网 `http://` 网关：`Info.plist` 已放开 ATS 明文限制并声明了本地网络用途；首次连接时系统会弹「允许访问本地网络」，必须点允许，否则所有请求都会失败且没有提示。
- 其余与 APK 相同：界面随包版本走、协议默认 http。

### 安装到主屏幕（浏览器 / PWA）

可选，装完就是全屏、无地址栏。手机端「设置 → 安装到桌面」里直接给了入口：

- **Android / Chrome**：设置页点「安装到主屏幕」（弹系统安装框）；也可以走右上角菜单 →「添加到主屏幕」/「安装应用」
- **iOS / Safari**：Safari 没有安装接口，设置页会写明步骤 —— 分享 →「添加到主屏幕」

装完从桌面图标进入，直接落到手机端首页。已在独立窗口里运行时，设置页会显示「已安装」。

有新版本时页面底部会浮出一条「重启更新」：网关升级后新版本的界面已经下好，点一下切过去（不点也不影响当前使用，下次打开自然生效）。

> **为什么没有应用商店包**：手机端连的必然是**另一台机器上跑的网关**（网关要读那台机器的登录态、写它的配置文件，手机上跑不了）。它的本质是「远程访问一个 HTTP 服务」，浏览器已经是最合适的载体 —— 同源认证、免安装、跟着网关一起升级。PWA 形态额外给了全屏与主屏幕图标，观感与原生应用一致；APK / IPA 则是把同一份界面打进包里，换来独立图标与离线起界面。
>
> **Service Worker（离线外壳）只在 `https` 或 `localhost` 下生效**：局域网走的是 `http://<IP>`，浏览器不提供 SW，所以断网时手机端打不开。这是浏览器的安全限制，不是功能缺失 —— 正常使用时网关在线，不受影响。

### 能做什么、不能做什么

| 能做 | 不能做（请回桌面端） |
| --- | --- |
| 看报表、账号状态、余额、请求日志、运行日志 | 添加账号（扫码 / 粘贴令牌 / 导入登录态） |
| 启停账号、刷新凭证、删除账号 | 编辑账号的凭证、代理、限流规则 |
| 一键签到、看签到记录 | 逐项领取新手福利与套餐 |
| 启停模型、按提供商筛选 | 改模型映射、思考等级、能力位 |
| 复制网关 Key、启停 Key | 新建 Key、设置可用范围白名单 |
| 新增、编辑、删除手动 HTTP / SOCKS5 代理，同步 EasyClash 端点，启停与测试连通性 | —（代理订阅与内置内核已下线） |
| 启停定时任务、改间隔 | 改端口、路由、重试、超时、数据保留 |
| 助手快捷查询（余额 / 重复模型 / 今日用量 / 限流账号） | 助手的自由对话与工具调用 |
| 查看 Agent 接管状态、还原 | 改写客户端配置（手机读不到本机文件） |

桌面端侧栏底部有「手机端打开」入口，点开即是同一个页面。
