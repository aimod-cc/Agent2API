<div align="center">

<a href="https://github.com/aimod-cc/Agent2API">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/hero-zh-CN-dark.svg" />
    <img src="../assets/readme/hero-zh-CN-light.svg" width="100%" alt="Agent2API — AI 路由网关与 Agent 客户端接管" />
  </picture>
</a>

<br />

<a href="#-快速开始">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-desktop-zh-CN-dark.svg" />
    <img src="../assets/readme/entry-desktop-zh-CN-light.svg" width="32.5%" alt="桌面客户端" />
  </picture>
</a>
<a href="#-快速开始">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-server-zh-CN-dark.svg" />
    <img src="../assets/readme/entry-server-zh-CN-light.svg" width="32.5%" alt="服务端与 Docker" />
  </picture>
</a>
<a href="https://agent2api.dev/docs">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/entry-plugins-zh-CN-dark.svg" />
    <img src="../assets/readme/entry-plugins-zh-CN-light.svg" width="32.5%" alt="插件生态与官网文档" />
  </picture>
</a>

<br /><br />

[![license](https://img.shields.io/badge/license-AGPL--3.0-007AFF?style=flat-square)](../LICENSE)
[![release](https://img.shields.io/github/v/release/aimod-cc/Agent2API?include_prereleases&style=flat-square&color=10B981)](https://github.com/aimod-cc/Agent2API/releases/latest)
[![docker pulls](https://img.shields.io/docker/pulls/aimodcc/agent2api?style=flat-square&color=0891B2)](https://hub.docker.com/r/aimodcc/agent2api)
[![stars](https://img.shields.io/github/stars/aimod-cc/Agent2API?style=flat-square&color=F59E0B)](https://github.com/aimod-cc/Agent2API/stargazers)
[![website](https://img.shields.io/badge/website-agent2api.dev-8B5CF6?style=flat-square)](https://agent2api.dev)

[English](../README.md) · **简体中文** · [繁體中文](./README.zh-Hant.md) · [日本語](./README.ja.md) · [한국어](./README.ko.md) · [Português (BR)](./README.pt-BR.md)

[核心能力](#-核心能力) · [快速开始](#-快速开始) · [界面预览](#-界面预览与操作手册) · [赞助商](#-赞助商) · [社区与贡献者](#-社区与贡献者) · [安装文档](./install.md) · [插件开发](./plugin-development.md)

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## ✨ 核心能力

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/pillars-zh-CN-dark.svg" />
  <img src="../assets/readme/pillars-zh-CN-light.svg" width="100%" alt="Agent2API 六大核心能力" />
</picture>

<details>
<summary><strong>查看完整能力明细与支持协议说明</strong></summary>

<br />

- 🔌 **统一模型接口** —— 支持 OpenAI Chat / Responses / Images 与 Anthropic Messages 协议，以及统一的模型列表；小浣熊、Loomy、ModelScope、WorkBuddy、豆包工作 提供文生图，小浣熊、Loomy、ModelScope 与 WorkBuddy 还支持参考图编辑；生图与编辑也可由 AI 助手工具调用
- 🧭 **AI 路由** —— 模型映射、账号优先级、负载均衡、会话粘性与失败切换集中配置
- 🤖 **Agent 客户端接管** —— 管理本机客户端的多套连接配置，导入现有配置、预览写入内容并切换网关或自定义服务
- 🧩 **插件扩展** —— 额外提供商、定时任务与用量采集通过独立插件按需安装与更新，不同地区与额度池彼此隔离；涉及本机凭据读取或自动化任务等敏感操作需经明确授权
- 🧰 **网页工具模拟** —— 网关内置统一的网页工具适配层，为支持的网页端模型提供标准协议兼容的工具调用与结果回传，默认开启并可按需关闭
- 🛡️ **出网代理** —— 账号与更新任务可选择代理池中的出口
- 🔑 **网关安全** —— 网关 Key 可分权、面板登录支持人机验证，未配置 Key 时默认拒绝模型请求
- 📊 **请求报表** —— 请求量、成功率、Token 消耗、缓存命中率与 365 天热力图
- ⏰ **后台维护** —— 管理模型目录刷新、凭证维护与软件更新检查；每日签到按各家自己的窗口时刻执行（Qoder 10:01、ZCode 19:01，其余跟随条目时刻），另有一轮补签只处理当天还没签上的账号；额外提供商专属任务由插件扩展
- 🖥️ **三种形态** —— 桌面端（Windows / macOS / Linux，托盘常驻）、服务端（Windows / Linux，无界面）、Docker（amd64 / arm64）；无需 Node 运行时，界面支持六种语言

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 🚀 快速开始

三种形态，按你的环境选一个；**完整的安装、升级、卸载与排错见 [安装与部署](./install.md)**。

| 形态 | 产物 | 界面 | 适合场景 |
| :--- | :--- | :--- | :--- |
| **桌面端**（Windows / macOS / Linux） | `Agent2API_<版本>_x64-setup.exe`、`_universal.dmg`、`_amd64.deb`、`_amd64.AppImage` | 应用窗口 | 个人电脑日常使用，托盘常驻 |
| **服务端**（Windows Server / Linux，无 GUI） | `agent2api-server-windows-amd64.zip`、`agent2api-server-linux-<arch>.tar.gz` | 浏览器面板 | 云服务器、软路由、开机自启 |
| **Docker** | `aimodcc/agent2api:latest`（amd64 / arm64） | 浏览器面板 | NAS、容器环境快速部署 |

**桌面端**：启动后添加自定义提供商与账号，创建网关 Key，再在「Agent」页应用连接配置，或在客户端填入 `http://127.0.0.1:3065/v1` 和该 Key。额外提供商能力需先安装对应插件。

```bash
# Docker 一键启动
docker run -d --name agent2api --restart unless-stopped -p 3065:3065 -v ./data:/data aimodcc/agent2api:latest
```

```bash
# Linux 服务端（注册系统服务、开机自启）
tar -xzf agent2api-server-linux-amd64.tar.gz && cd agent2api-server-linux-amd64 && sudo bash install.sh
```

```powershell
# Windows Server（管理员 PowerShell）
Expand-Archive agent2api-server-windows-amd64.zip -DestinationPath C:\agent2api-pkg
cd C:\agent2api-pkg; .\install-service.ps1
```

> 三种形态装完后都打开面板（`http://127.0.0.1:3065/`，服务端与 Docker 换成主机 IP）注册管理员账号，再在「网关 Key」页建一把 Key。连通性自测：`curl http://127.0.0.1:3065/health`。手机端可直接访问 `http://<网关IP>:3065/m` 或安装 Release 里的 APK / IPA，详情见 [安装与部署 → 手机端](./install.md#手机端)。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 📸 界面预览与操作手册

> 所有截图自动适配 GitHub 深浅色主题；完整图文手册也内置在软件 **「文档」** 页与官网 [agent2api.dev/docs](https://agent2api.dev/docs)。

### 1. 安装插件

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/plugins-catalog-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/plugins-catalog-light.webp" width="100%" alt="插件目录：按分类浏览、搜索服务并一键安装启用" />
</picture>

### 2. 一键接入本机 Agent 客户端

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/clients-agent-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/clients-agent-light.webp" width="100%" alt="Agent 配置页：自动检测本机客户端、绑定网关 Key、预览应用并支持一键撤销" />
</picture>

<details>
<summary><strong>展开其余 6 张功能截图（账号管理 / 模型列表 / 路由与回放 / 网关密钥 / 报表）</strong></summary>

<br />

#### 添加与管理账号

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/accounts-add-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/accounts-add-light.webp" width="100%" alt="添加账号：切换插件提供商、预置 API 模板与自定义接口" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/accounts-list-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/accounts-list-light.webp" width="100%" alt="账号管理页：多账号池、独立代理、限流冷却、有效期与余额" />
</picture>

#### 获取与配置模型

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/models-list-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/models-list-light.webp" width="100%" alt="模型管理页：按提供商筛选、刷新模型、启停控制与对外别名映射" />
</picture>

#### 路由与分组配置

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/routing-config-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/routing-config-light.webp" width="100%" alt="路由配置：新建虚拟模型分组、拖动调整提供商优先级与会话粘滞" />
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/routing-replay-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/routing-replay-light.webp" width="100%" alt="请求回放：查看命中的路由规则、429 切号过程与最终承载账号" />
</picture>

#### 创建网关 API Key

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../desktop-tauri/ui/assets/docs/zh-CN/keys-create-dark.webp" />
  <img src="../desktop-tauri/ui/assets/docs/zh-CN/keys-create-light.webp" width="100%" alt="网关 API Key 配置：设置允许访问的提供商与模型范围、并发与用量上限" />
</picture>

#### 报表

概览：请求数 / 成功率 / Token 总量 / Top 模型与账号、提供商排名，附用量环图与 365 天活跃热力图：

![报表概览：统计卡片、Top 账号 / 提供商、模型与提供商用量环形图](../assets/screenshots/report-overview.png)

趋势：24 小时**缓存命中率**（折线）与 **Token 消耗**（面积）双轴同图，底部按天 Token 柱状图：

![报表趋势：缓存命中率与 Token 消耗双轴趋势、按天 Token 柱状图](../assets/screenshots/report-trends.png)

</details>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## ❤️ 赞助商

感谢 **北辰 API** 与 **IPWO** 对本项目的支持。

<table>
<tr>
<td width="190" align="center" valign="middle"><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><img src="../desktop-tauri/ui/assets/providers/beichen.png" alt="北辰 API" width="60" /><br /><br /><strong>北辰 API 中转站</strong></a></td>
<td valign="middle"><strong>一个接口，连接多家主流模型。</strong><br />北辰提供兼容 OpenAI 协议的 AI 接口中转服务，支持流式响应与长思考模型连接。可在 Agent2API「添加账号 → API 模板」首张卡片中选用，预填接入地址后填写自己的 API Key。<br /><br /><a href="https://beichenapi.com/register?aff=QWJJYF7PT8SY"><strong>注册 / 获取 API Key ↗</strong></a></td>
</tr>
<tr>
<td width="190" align="center" valign="middle"><a href="https://www.ipwo.net/?code=LQW28BAYK"><img src="../desktop-tauri/ui/assets/sponsors/ipwo.png" alt="IPWO" width="136" /><br /><br /><strong>IPWO 家庭住宅 IP</strong></a></td>
<td valign="middle"><strong>动态、静态与不限量住宅代理，按需选择网络出口。</strong><br />IPWO 提供多地区住宅 IP，支持国家及城市级定位，以及 HTTP(S) / SOCKS5 协议。获取代理地址后，可在 Agent2API「网络代理」中添加，供账号与服务线路使用。<br /><br /><a href="https://www.ipwo.net/?code=LQW28BAYK"><strong>了解套餐 / 获取住宅 IP ↗</strong></a></td>
</tr>
</table>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 💬 社区与贡献者

| 交流渠道 | 入口 |
| :--- | :--- |
| **QQ 交流群** | 群 1：`1127656296` · 群 2：`1130894674` · 群 3：`1108276647` |
| **Telegram** | <https://t.me/+9gM8YPvgRL02NGRl> |
| **反馈与贡献** | [Issues](https://github.com/aimod-cc/Agent2API/issues) · [提 PR 指南](../.agents/skills/pr-guide/SKILL.md)（目标分支选 `main`） |
| **赞赏与合作** | [请作者喝杯咖啡](./SPONSOR.md)（完全自愿）· 商务邮件 [541675139@qq.com](mailto:541675139@qq.com) |

<div align="center">

<br />

**感谢每一位参与贡献的开发者（共 28 位贡献者）**

<br />

<a href="https://github.com/aimod-cc" title="aimod-cc · 695 次提交"><img src="https://avatars.githubusercontent.com/u/57995614?v=4" width="44" height="44" alt="aimod-cc" /></a>&nbsp;<a href="https://github.com/shadyrispy" title="shadyrispy · 53 次提交"><img src="https://avatars.githubusercontent.com/u/144605632?v=4" width="44" height="44" alt="shadyrispy" /></a>&nbsp;<a href="https://github.com/noobxiaomeng" title="noobxiaomeng · 46 次提交"><img src="https://avatars.githubusercontent.com/u/162561395?v=4" width="44" height="44" alt="noobxiaomeng" /></a>&nbsp;<a href="https://github.com/coulsontl" title="coulsontl · 19 次提交"><img src="https://avatars.githubusercontent.com/u/149155411?v=4" width="44" height="44" alt="coulsontl" /></a>&nbsp;<a href="https://github.com/Agent2Bot" title="Agent2Bot · 19 次提交"><img src="https://avatars.githubusercontent.com/u/256854488?v=4" width="44" height="44" alt="Agent2Bot" /></a>&nbsp;<a href="https://github.com/xb0or" title="xb0or · 9 次提交"><img src="https://avatars.githubusercontent.com/u/57210034?v=4" width="44" height="44" alt="xb0or" /></a>&nbsp;<a href="https://github.com/Alexander4731" title="Alexander4731 · 7 次提交"><img src="https://avatars.githubusercontent.com/u/50546208?v=4" width="44" height="44" alt="Alexander4731" /></a>&nbsp;<a href="https://github.com/Rat0323" title="Rat0323 · 6 次提交"><img src="https://avatars.githubusercontent.com/u/261020116?v=4" width="44" height="44" alt="Rat0323" /></a>&nbsp;<a href="https://github.com/mvanhorn" title="mvanhorn · 5 次提交"><img src="https://avatars.githubusercontent.com/u/455140?v=4" width="44" height="44" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/mojie126" title="mojie126 · 4 次提交"><img src="https://avatars.githubusercontent.com/u/7426101?v=4" width="44" height="44" alt="mojie126" /></a><br /><a href="https://github.com/Tyron-G" title="Tyron-G · 3 次提交"><img src="https://avatars.githubusercontent.com/u/215849201?v=4" width="44" height="44" alt="Tyron-G" /></a>&nbsp;<a href="https://github.com/rulanup" title="rulanup · 3 次提交"><img src="https://avatars.githubusercontent.com/u/260456835?v=4" width="44" height="44" alt="rulanup" /></a>&nbsp;<a href="https://github.com/wangzheuser" title="wangzheuser · 3 次提交"><img src="https://avatars.githubusercontent.com/u/272714168?v=4" width="44" height="44" alt="wangzheuser" /></a>&nbsp;<a href="https://github.com/windfsy" title="windfsy · 3 次提交"><img src="https://avatars.githubusercontent.com/u/86504603?v=4" width="44" height="44" alt="windfsy" /></a>&nbsp;<a href="https://github.com/Tan-yi-xiong" title="Tan-yi-xiong · 2 次提交"><img src="https://avatars.githubusercontent.com/u/44261104?v=4" width="44" height="44" alt="Tan-yi-xiong" /></a>&nbsp;<a href="https://github.com/larkspur8506" title="larkspur8506 · 2 次提交"><img src="https://avatars.githubusercontent.com/u/229295585?v=4" width="44" height="44" alt="larkspur8506" /></a>&nbsp;<a href="https://github.com/isee22" title="isee22 · 2 次提交"><img src="https://avatars.githubusercontent.com/u/248199397?v=4" width="44" height="44" alt="isee22" /></a>&nbsp;<a href="https://github.com/BandieraRosa" title="BandieraRosa · 1 次提交"><img src="https://avatars.githubusercontent.com/u/189198914?v=4" width="44" height="44" alt="BandieraRosa" /></a>&nbsp;<a href="https://github.com/Flyneen" title="Flyneen · 1 次提交"><img src="https://avatars.githubusercontent.com/u/48707833?v=4" width="44" height="44" alt="Flyneen" /></a>&nbsp;<a href="https://github.com/Lux12138" title="Lux12138 · 1 次提交"><img src="https://avatars.githubusercontent.com/u/65526870?v=4" width="44" height="44" alt="Lux12138" /></a><br /><a href="https://github.com/glieen" title="glieen · 1 次提交"><img src="https://avatars.githubusercontent.com/u/40432187?v=4" width="44" height="44" alt="glieen" /></a>&nbsp;<a href="https://github.com/karleytplaurion569" title="karleytplaurion569 · 1 次提交"><img src="https://avatars.githubusercontent.com/u/270261503?v=4" width="44" height="44" alt="karleytplaurion569" /></a>&nbsp;<a href="https://github.com/msyouq" title="msyouq · 1 次提交"><img src="https://avatars.githubusercontent.com/u/163698566?v=4" width="44" height="44" alt="msyouq" /></a>&nbsp;<a href="https://github.com/olaycc37-cyber" title="olaycc37-cyber · 1 次提交"><img src="https://avatars.githubusercontent.com/u/305779683?v=4" width="44" height="44" alt="olaycc37-cyber" /></a>&nbsp;<a href="https://github.com/pigagony" title="pigagony · 1 次提交"><img src="https://avatars.githubusercontent.com/u/92883215?v=4" width="44" height="44" alt="pigagony" /></a>&nbsp;<a href="https://github.com/youki258" title="youki258 · 1 次提交"><img src="https://avatars.githubusercontent.com/u/177468176?v=4" width="44" height="44" alt="youki258" /></a>&nbsp;<a href="https://github.com/zhangsheng377" title="zhangsheng377 · 1 次提交"><img src="https://avatars.githubusercontent.com/u/3692247?v=4" width="44" height="44" alt="zhangsheng377" /></a>&nbsp;<a href="https://github.com/niuda-kok" title="niuda-kok · 1 次提交"><img src="https://avatars.githubusercontent.com/u/260590112?v=4" width="44" height="44" alt="niuda-kok" /></a>

<sub>[查看完整贡献者名单 →](https://github.com/aimod-cc/Agent2API/graphs/contributors)</sub>

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/divider-dark.svg" />
  <img src="../assets/readme/divider-light.svg" width="100%" alt="" />
</picture>

## 🔧 开发与构建

<details>
<summary><strong>展开环境要求与常用构建脚本</strong></summary>

<br />

- Rust >= 1.77 与 Tauri 2 工具链（编译桌面端本体；Windows 上还需 WebView2 运行时）
- Node.js >= 18.17（只用于 `npm run tauri:*` 与前端构建脚本，桌面端运行时不依赖 Node）
- 目标平台：Windows / macOS / Linux 桌面端、Windows / Linux 服务端（无 GUI）、Docker 服务端

```bash
npm run tauri:install      # 安装桌面端依赖（等价 npm --prefix desktop-tauri install）
npm run tauri:dev          # 开发模式调起桌面端（自动热重载）
npm run tauri:build        # 构建桌面端安装包

npm run build:icon         # 生成图标源图（改图标设计后执行，再跑 tauri icon）
```

打包产物为 `target/release/bundle/nsis/Agent2API_<版本>_x64-setup.exe`（3.0 版约 8.6 MB；`src-tauri/.cargo/config.toml` 把 cargo 的 `target-dir` 指到了项目根的 `target/`）。

macOS 的 `.dmg` **只能在 macOS 上构建**（`npm --prefix desktop-tauri run build -- --target universal-apple-darwin`），无法从 Windows 交叉编译，所以正式产物由 CI 的 `build` 工作流产（`macos-latest` + 双目标合并）；Docker 镜像与容器内更新用的服务端包由同一工作流的 `linux-server` job 出（复用 Dockerfile 的编译路径，包内可执行文件与镜像同源同工具链）。

</details>

## 📜 使用声明与许可

- **凭证与数据安全**：账号凭证在本地数据库中加密保存，但导出文件、备份及密钥文件仍可能包含敏感数据。请妥善保管，不要上传到公开仓库、网盘或分享给他人。
- **无担保**：本项目按「现状」提供，不保证可用性、稳定性、安全性或特定用途适用性。相关商标与服务的权利归各自所有者。
- **开源许可**：采用 [GNU Affero General Public License v3.0（AGPL-3.0）](../LICENSE)。可依许可使用、修改与分发（包括商业用途），须保留版权及许可声明并履行相应源码提供义务；通过网络向用户提供修改版服务时，须向这些用户提供该版本的对应源码。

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
    <source media="(prefers-color-scheme: dark)" srcset="../assets/readme/footer-zh-CN-dark.svg" />
    <img src="../assets/readme/footer-zh-CN-light.svg" width="100%" alt="Agent2API — 一个本地网关，连通你的全部 AI 客户端与模型额度" />
  </picture>
</a>
