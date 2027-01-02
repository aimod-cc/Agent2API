# Agent2API 插件开发总览

Agent2API 通过三类独立沙箱插件扩展网关能力，另提供面向本地常驻进程 / 本地服务的**外部进程类插件**（不在 WASM/QuickJS 沙箱内，安装即代表信任）。所有插件均与主程序解耦，支持本地导入。

---

## 一、三类插件对比与选型

| 插件类型 | 适用场景 | 技术栈与沙箱 | 网络权限 | 安装包形态 | 专项开发指南 |
| --- | --- | --- | --- | --- | --- |
| **提供商插件**<br>（Provider Plugin） | 接入新的 AI 服务、网页客户端或 Agent 账号体系（对话、模型目录、续期、余额、签到等） | Rust 编译为 `wasm32-unknown-unknown`（无 WASI 沙箱） | 仅允许访问 `wasm.json` 中声明的 HTTPS `origins` 白名单 | `{id}-{version}-wasm32-unknown-unknown.zip`（≤ 24 MiB） | [提供商插件开发指南](./provider-plugins.md) |
| **定时任务插件**<br>（Scheduled Task Plugin） | 定时签到、账号保活、网页监控、自定义表单交互与消息通知 | 单文件 JavaScript（QuickJS-NG 隔离沙箱） | 仅允许访问声明的公网 `domains` 白名单，禁止内网地址 | 单文件 `.js`（≤ 256 KB）或 `{id}-{version}-task-script.zip`（≤ 2 MB） | [定时任务类插件制作指南](./task-plugins.md) |
| **用量采集插件**<br>（Local Usage Collector） | 离线只读采集本机 AI 客户端（桌面端 / CLI / WSL）的本地对话与 Token 用量 | Rust 编译为 `wasm32-unknown-unknown`（无 WASI 沙箱） | **彻底断网**（禁止申请任何联网能力） | `{id}-{version}-wasm32-unknown-unknown.zip`（≤ 16 MiB） | [用量采集插件开发指南](./collector-plugins.md) |
| **外部进程插件**<br>（External Process Plugin） | 本地常驻进程 / 本地服务（如本地代理或工具服务），可声明自定义 iframe 页面 | 任意本机可执行文件（不经 WASM/JS 沙箱，宿主管理生命周期） | 仅回环 `127.0.0.1:<port>`，页面与 API 经宿主反向代理 | ZIP（≤ 96 MiB，根目录 `external.json` + 平台入口 + 可选 `ui/`） | [外部进程插件说明](./external-process-plugins.md) |

---

## 二、统一安全原则

无论开发哪一类插件，Agent2API 宿主均会在加载与运行期强制执行以下安全边界：

1. **最小权限声明**：插件必须以声明式清单明确列出所需的宿主能力与访问范围（联网域名白名单或本地只读目录白名单），未声明的能力在运行期会被直接拒绝。
2. **禁止可执行网页**：所有 WASM 插件均不得携带 `ui/` 目录或自定义可执行网页，登录表单、设置项和状态视图统一通过声明式结构交由主程序在桌面端、网页端和手机端原生渲染。
3. **三态签名校验**：
   - 官方构建包带有内置 Ed25519 签名；
   - 第三方未签名包**允许安装**，界面会按实际来源标注（如社区、自定义源、GitHub 仓库或本地导入），并在安装/升级前弹窗展示全部权限声明，由用户确认后才落盘启用；
   - 伪造签名或内容被篡改的包会被一律拒绝。
4. **防串源劫持**：主程序会记录每个已安装插件的来源，禁止任何非官方源覆盖升级已安装的官方插件，也不允许不同第三方源互相顶替同一个包标识；静默自动更新仅对官方签名包生效。
5. **运行期体积与内存上限**：提供商插件与主程序之间的单条消息上限为 **128 MiB**（用旧版 SDK 构建、未上报上限的插件仍按 16 MiB 运行），单次调用的资源池为 128 MiB；自 `3.7.4` 之后起，请求协议转换（`protocol.request`）同步对齐当前插件的单条消息上限（超限返回 HTTP 413，流式响应单次转换输出仍保留 4 MiB 护栏）；实例内存由主程序兜底（普通调用保底 128 MiB、对话调用保底 256 MiB）并按入站体积放大，封顶 1 GiB。完整数值、生效版本与旧插件兼容说明见[提供商插件开发指南 · 协议变更记录](./provider-plugins.md#六协议变更记录)。
6. **社区激励与透明行为规范**：严禁在登录或注册过程中于后台静默、强制绑定邀请码或推广关系。若插件提供作者邀请码，必须在登录表单中将其声明为可见选填项（允许通过 `default` 默认预填并配合 `description` 写明来源与用途，且允许用户自由修改或一键清空，清空后不执行绑定且不影响正常使用）。如需接受用户自愿赞助，三类插件均可在 `pack.json`（或任务脚本头部）声明白名单内的 `funding` 链接或使用仓库自带的 `.github/FUNDING.yml`，主程序将在插件详情页提供统一的「支持作者」入口。

---

## 三、第三方插件发布与分发方式

### 方式 1：GitHub 打标签自动收录（推荐，三类插件通用）

外部开发者无需向官方提交合并申请，只需完成三步即可被官网后台定时扫描并收录进客户端的 **「Agent2API 社区」** 发现区（支持 **提供商 WASM**、**定时任务脚本**、**本机直连采集** 全部三类插件）：

1. **按类型在发布 tag 对应 GitHub 公开（非归档）仓库根目录放置清单**：
   - **提供商（`agent` / `web`）**：仓库根目录包含 `pack.json`（`protocol: 1`）与 `wasm.json`（`abi: 1`，声明精确 HTTPS `origins` 或受控单级子域通配来源 `https://*.<注册域名>` 与 `requires`）。
   - **本机直连采集（`local_collector`）**：仓库根目录包含 `pack.json`（`protocol: 1`、`"category": "local_collector"`）与 `wasm.json`（`abi: 1`、零 `origins`、仅允许 4 项离线只读能力、`allowed_roots` 非空）。
   - **定时任务（`scheduled_task`）**：仓库根目录包含 `pack.json`（`"category": "scheduled_task"`、`"target": "task-script"`）以及 `script.js`（或 `plugin.js`，含 `@agent2api-task-plugin` 头部且 `id` / `version` 与 `pack.json` 一致）。**注意：仅含零散 `.js` 单文件的仓库不会进入社区自动收录，仅支持本地导入。**
2. **发布正式 GitHub Release**：版本号需与清单一致（不能是 Draft / Prerelease），上传对应命名资产（建议附带同名 `.sha256`）：
   - 提供商 / 采集器：`{id}-{version}-wasm32-unknown-unknown.zip`（提供商 ≤ 24 MiB，采集器 ≤ 16 MiB、≤ 128 个文件）。
   - 定时任务：`{id}-{version}-task-script.zip`（≤ 2 MiB、≤ 128 个文件）。
3. **给仓库打上标签**：在 GitHub 仓库主页的 Topics 中添加 **`agent2api-plugin`**。

后续发新版本时，只需在自己的仓库发布新的 Release，后台定时扫描会自动同步最新版本、星标数与下载统计。

### 方式 2：自建自定义插件源（`schemaVersion: 2`，向下兼容 `1`）

你可以在任意支持 **HTTPS 公网访问** 的静态站点托管一份 `schemaVersion: 2`（向下兼容 `schemaVersion: 1`）格式的 JSON 目录，在同一个目录内混合分发 `agent` / `web` / `scheduled_task` / `local_collector` 插件；用户在客户端 **「插件 → 插件设置 → 插件源」** 中填入该网址即可订阅：

```json
{
  "schemaVersion": 2,
  "updatedAt": "2026-12-03T00:00:00Z",
  "enabled": true,
  "plugins": [
    {
      "id": "my-awesome-provider",
      "name": "My Awesome Provider",
      "description": "一句话说明插件支持的能力与账号方式",
      "category": "agent",
      "protocol": 1,
      "abi": 1,
      "providers": [{ "id": "my-awesome", "label": "My Awesome" }],
      "origins": ["https://api.example.com"],
      "requires": ["http.v1", "chat.stream.v1", "accounts.cas.v1"],
      "repository": "owner/my-awesome-provider",
      "homepage": "https://github.com/owner/my-awesome-provider",
      "icon": "https://example.com/icons/my-awesome.png",
      "version": "0.1.0",
      "tag": "v0.1.0",
      "minAppVersion": "3.7.6",
      "prerelease": false,
      "publishedAt": "2026-12-03T00:00:00Z",
      "notes": "首次发布",
      "page": "https://github.com/owner/my-awesome-provider/releases/tag/v0.1.0",
      "asset": {
        "name": "my-awesome-provider-0.1.0-wasm32-unknown-unknown.zip",
        "target": "wasm32-unknown-unknown",
        "url": "https://github.com/owner/my-awesome-provider/releases/download/v0.1.0/my-awesome-provider-0.1.0-wasm32-unknown-unknown.zip",
        "size": 123456,
        "sha256": "64位小写十六进制SHA256"
      }
    },
    {
      "id": "my-checkin-task",
      "name": "My Check-In Task",
      "description": "每日自动保活与签到",
      "category": "scheduled_task",
      "domains": ["example.com"],
      "notify": true,
      "fieldsCount": 2,
      "actionsCount": 1,
      "statusFieldsCount": 1,
      "version": "1.0.0",
      "asset": {
        "name": "my-checkin-task-1.0.0-task-script.zip",
        "target": "task-script",
        "url": "https://github.com/owner/my-checkin-task/releases/download/v1.0.0/my-checkin-task-1.0.0-task-script.zip",
        "size": 18432,
        "sha256": "64位小写十六进制SHA256"
      }
    },
    {
      "id": "mytool-collector",
      "name": "MyTool",
      "description": "离线只读采集 MyTool 本机用量",
      "category": "local_collector",
      "protocol": 1,
      "abi": 1,
      "collector": { "id": "mytool", "name": "MyTool" },
      "requires": ["collector.fs.v1", "clock.v1", "runtime.platform.v1"],
      "allowedRoots": [{ "base": "home", "rel": ".mytool", "kind": "dir", "label": "MyTool data directory" }],
      "version": "0.1.0",
      "asset": {
        "name": "mytool-collector-0.1.0-wasm32-unknown-unknown.zip",
        "target": "wasm32-unknown-unknown",
        "url": "https://github.com/owner/mytool-collector/releases/download/v0.1.0/mytool-collector-0.1.0-wasm32-unknown-unknown.zip",
        "size": 65536,
        "sha256": "64位小写十六进制SHA256"
      }
    }
  ]
}
```

> **安全限制**：自定义源地址与包下载地址均强制要求 `https://` 公网地址，网关会自动拒绝本机及内网 IP，并对每次重定向重新校验。

### 方式 3：GitHub 仓库直装或本地文件导入

- **GitHub 仓库直装**：在客户端 **「插件 → 更多操作 → 从 GitHub 仓库安装插件…」**（或安装弹窗远程页签）中输入 `owner/repo` 或完整仓库链接，网关会自动读取最新 Release 中的提供商、定时任务或本机采集压缩包，并展示对应类型的权限确认窗口。
- **本地文件导入**：
  - 提供商插件 / 用量采集插件 `.zip` / 定时任务插件 `.zip`：在 **「插件 → 更多操作 → 从文件安装…」** 中拖入即可预览安装；
  - 定时任务单文件 `.js`：在 **「定时任务 → 任务插件 → 导入脚本/包」** 中直接导入，或在内置可视化编辑器中在线制作与试跑。

---

## 四、官方参考仓库

| 仓库 | 内容 |
| --- | --- |
| [Agent2Providers](https://github.com/ProvidersPlugin/Agent2Providers) | Agent / 客户端 WASM 提供商插件源码与 `agent2api-wasm-sdk` |
| [Agent2WebProviders](https://github.com/ProvidersPlugin/Agent2WebProviders) | 网页端 WASM 提供商插件源码（`provider_category: "web"`） |
| [Agent2TaskPlugins](https://github.com/ProvidersPlugin/Agent2TaskPlugins) | 定时任务类插件源码与打包脚本 |
| [Agent2LocalCollectors](https://github.com/ProvidersPlugin/Agent2LocalCollectors) | 本机离线用量采集 WASM 插件源码与 `agent2api-collector-sdk` |

---

## 五、协议与分发变更记录

### 2027-01（3.8.0）：创作者白名单赞助入口（`funding`）、登录表单说明与一键清空、短信登录支持静态附加字段

- **变更内容**：
  - **支持作者赞助入口（三类插件通用）**：`pack.json`（及定时任务脚本头部）新增可选 `funding` 字段（支持单个 URL、`{ "url", "label"? }` 或最多 3 条数组），仅放行主流赞助平台白名单（GitHub Sponsors、爱发电、Ko-fi、Buy Me a Coffee、Open Collective、Patreon、Liberapay、Polar）；社区自动巡检在 `pack.json` 未声明时自动回退读取仓库根目录 `.github/FUNDING.yml`。赞助入口仅展示在客户端插件详情页底部（不干扰列表卡片），管理后台可随时按插件或仓库单独隐藏（`fundingHidden`）。
  - **登录表单增强与社区邀请码规范**：登录字段新增可选 `description`（别名 `hint`，≤ 500 字符）字段下方说明文案；所有非敏感选填文本框在桌面端、网页端、移动端自动提供一键「清空」与「恢复默认」按钮。同时明确社区行为规范：禁止后台静默强绑邀请码，允许作者以可见选填项（可预填并明示来源、支持清空）方式透明呈现。
  - **短信登录支持静态附加字段**：`login.sms.v1` 放行最多 8 项静态非敏感 `prompts`（禁止 `secret: true`、`dynamic_prompts`、`file` 与短信内置保留键），在发起登录时完成校验并通过 `params.inputs` 透传至 `login.sms.send` 与 `login.sms.verify`（无附加字段时不附带，保持逐字节兼容）。
- **生效版本**：主程序 `3.8.0`、同步更新的官网与社区巡检服务及内置「Agent2API 插件制作」Skill（`1.0.18`）。
- **兼容性与迁移**：**100% 向后兼容旧插件**；旧版主程序会自动忽略 `pack.json` 的 `funding` 与登录字段的 `description`。若短信登录插件声明了 `prompts`，在 `< 3.8.0` 旧主程序上会被拒收，请在 `pack.json` 中标注 `"min_app_version": "3.8.0"` 并先升级主程序。

### 2026-12（3.7.8 之后）：`verification.claim.v1` 签到/领取人机验证扩展至全部 10 款跨端内置引擎

- **变更内容**：
  - 签到/领取人机验证通道 `verification.claim.v1`（宿主租约校验、桌面端/网页端与移动端交互）由原先仅支持阿里云 V2/V3，扩展为支持全部 **10 款跨端内置人机验证引擎**：`aliyun`、`tcaptcha`、`geetest4`、`alicom4`、`geetest`、`yidun`、`dingxiang`、`turnstile`、`recaptcha`、`hcaptcha`（无需新增 `requires`）。
  - `request.config` 保留公共绑定字段（`enabled`、`engine`、`provider`、`accountId`、`configId`），`skipModelRequest` 改为可选布尔项，各引擎专属字段严格对齐 `login.captcha.*.v1` / `sms::Challenge` 并拒绝未知字段。
  - `claim.verification.complete` 回传 `param`：阿里云保持原字符串，其余 9 款引擎为紧凑 JSON 字符串（如腾讯 `{"ticket":"...","randstr":"..."}`、极验四代/Alicom4 `{"lot_number":"...","captcha_output":"...","pass_token":"...","gen_time":"..."}`）。
  - 桌面端/网页端与移动端复用 `/api/plugin-captcha/frame/{engine}` 独立承载页与弹窗会话组件（与定时任务验证共享互斥锁），并在非阿里云提交被接收后自动延展短唤醒窗口，支持签到失败或上游要求二次验证时换发新租约接续挑战。
- **生效版本**：主程序 `3.7.8` 之后的发布版本及内置「Agent2API 插件制作」Skill（`1.0.17`）。
- **兼容性与迁移**：**100% 向后兼容旧插件**（现有阿里云 V2/V3 与旧原生兼容路径不变）；在 `verification.claim.v1` 中使用非阿里云引擎的新插件在 `<= 3.7.8` 旧主程序上会被拒收，建议在 `pack.json` 标注 `min_app_version` 并先升级主程序。

### 2026-12（3.7.7 之后）：新增 7 款高频跨端人机验证引擎与受控独立承载页

- **变更内容**：
  - **提供商插件（WASM）**：新增 7 项通用登录/短信人机验证能力：`login.captcha.tcaptcha.v1`（腾讯验证码 2.0 国内/国际版，支持可选 `aidEncrypted`）、`login.captcha.geetest4.v1`（极验行为验证四代 `gt4.js`）、`login.captcha.yidun.v1`（网易易盾）、`login.captcha.dingxiang.v1`（顶象）、`login.captcha.turnstile.v1`（Cloudflare Turnstile）、`login.captcha.recaptcha.v1`（Google reCAPTCHA v2，默认支持 `recaptcha.net` 镜像与 `google` 源切换）及 `login.captcha.hcaptcha.v1`（hCaptcha）。连同既有阿里云、极验三代、阿里号码认证共支持 **10 款人机验证引擎**；同时放宽非阿里云 `login.captcha.*.v1` 的前置依赖，允许搭配 `login.interaction.v1` 或 `login.sms.v1` 任一声明，且除极验三代外均支持作为短信初始验证（`sms.challenge`）与动态挑战。
  - **受控宿主承载页（`/api/plugin-captcha/frame/{engine}`）**：为腾讯验证码、网易易盾、顶象、Cloudflare Turnstile、Google reCAPTCHA v2 与 hCaptcha 提供带真实 HTTP(S) 源的独立静态承载页，采用按引擎收紧的 CSP（禁止 `connect-src 'self'`）与独占 `MessageChannel` 握手，兼顾三端兼容与沙盒隔离；对强绑官网域名的站点（如 Turnstile `110200`），界面给出清晰提示并可继续通过桌面端 `login.webview-capture.v1` 兜底。
  - **定时任务插件（JS 沙箱）**：`ctx.captcha.solve(options)` 同步扩展至全部 **10 款人机验证引擎**，桌面端、网页端、手机端全量一致支持。
- **生效版本**：主程序 `3.7.7` 之后的发布版本、更新后的 `agent2api-wasm-sdk` 及内置「Agent2API 插件制作」Skill（`1.0.16`）。
- **兼容性与迁移**：**100% 向后兼容旧插件**（`protocol: 1`、`abi: 1` 与既有阿里云/极验三代/Alicom4 能力与字段均不变）；采用上述 7 项新验证能力的插件在 `<= 3.7.7` 旧主程序上会被能力预检拦截并提示升级主程序，建议同时在 `pack.json` 或任务脚本头部标注对应 `min_app_version` / `minAppVersion`。

### 2026-12（3.7.6 之后）：三类插件支持 `min_app_version`、目录版本级兼容预检与两阶段清单校验

- **变更内容**：
  - **可选最低主程序版本声明**：提供商、用量采集与定时任务三类插件均支持在 `pack.json`（及定时任务 `@agent2api-task-plugin` 头部）新增可选 `"min_app_version"` / `"minAppVersion"` 字段。**严禁在 `wasm.json` 添加未支持的顶层字段**（`wasm.json` 始终执行严格 `deny_unknown_fields` 校验）。
  - **目录版本级前置兼容校验**：官方目录、社区目录与自定义源可在每个 `releases[]` 子项声明可选 `abi`、`requires`、`minAppVersion`（缺省回退顶层）；主程序按品类补齐兼容预检（含提供商插件 `requires` 校验），存在较低兼容版时优先选中并记录 `latestIncompatibleVersion`，全部不兼容时仅输出独立兼容字段（`hostCompatible`、`upgradeAppRequired`、`missingCapabilities`、`compatibilityReason`），**绝不置 `error: true`**；快照读取按当前版本实时重算，后台自动更新直接跳过并记为 `skipped`（`"需升级主程序"`），下载前直接拦截，前端显示警告徽标「需升级主程序」与「升级主程序」跳转入口。
- **生效版本**：主程序 `3.7.6` 之后的发布版本及内置「Agent2API 插件制作」Skill（`1.0.15`）。
- **兼容性与迁移**：**100% 向后兼容旧插件**，现有插件无需修改或重新打包；旧主程序会忽略 `pack.json` 中未知的 `min_app_version` 字段。

### 2026-12（3.7.5 之后）：提供商插件支持可选账号型批量网页抓取（`web-search.capabilities` / `web-fetch.fetch`）

- **变更内容**：
  - 提供商插件（Agent / 网页）的 `admin.action` 能力探测 `"web-search.capabilities"`（`version: 1`）新增可选 `"fetch": true` 与 `"max_fetch_urls"`（`1..=10`，默认 `10`），与 `"search": true` 解耦——插件可仅支持搜索、仅支持抓取或同时支持两者，无需新增 `requires` 能力或改动清单格式。
  - 新增可选 `admin.action` `"web-fetch.fetch"`（入参 `{ "urls", "timeout_seconds" }`，返回 `{ "pages", "errors"? }`）；宿主按 `max_fetch_urls` 对同一绑定账号分批串行抓取、在 Skill / REST（`/api/web-search/fetch`）/ MCP 三通道统一执行网关 Key 提供商权限校验，并在「MCP & Skills → 网络搜索」支持选择账号型抓取来源与执行「测试抓取」。
- **生效版本**：主程序 `3.7.5` 之后的发布版本及内置「Agent2API 插件制作」Skill（`1.0.14`）。
- **兼容性与迁移**：既有插件 **100% 向后兼容**（`protocol: 1`、`abi: 1`、`requires` 不变，仅声明 `search: true` 的插件自动按 `fetch: false` 处理）；声明 `fetch: true` 的插件在 `<= 3.7.5` 旧主程序上不会被识别为抓取来源，升级主程序后即可生效。

### 2026-12（3.7.5 之后）：新增四项通用去耦合宿主能力（`crypto.pow.v1`、`login.webview-capture.v1`、`desktop.credentials.declarative.v1` 及放宽 `custom_loopback_profiles`）

- **变更内容**：
  - **通用受控 PoW 计算服务（`crypto.pow.v1` / `crypto.pow.solve`）**：支持 `cap_sha256`、`sha256_prefix` 与 `keccak256_match`（`deepseek_hash_v1` 别名），统一受最大并发 4、单次 60 秒、总哈希 8,000,000 与难度 2,000,000 限制；旧版 `crypto.deepseek-pow.v1` 与 `crypto.monkeycode-cap.v1` 完整保留并底层复用该通用求解器。
  - **放宽 `managed_login.custom_loopback_profiles`**：取消旧版提供商前缀禁令，改为仅精确拦截 6 个内置旧版 profile ID 冲突；单配置端口上限提至 16、授权来源上限提至 48，并移除仅限 `kiro` 的特例上限。
  - **声明式桌面端网页抓登录（`login.webview-capture.v1`）**：在 `wasm.json` 新增 `webview_capture`（依赖 `login.forms.v1`），仅声明公网精确 HTTPS `target_origins`（须命中 `origins`）、经公共后缀库校验的同站 `cookie_domains`（禁止跨站读取第三方 SSO Cookie）、精确 `cookie_names` / `local_storage_keys`、完成条件 `required_cookies` / `required_storage_keys`（全部出现且非空）、稳定防抖 `stable_ms`（≤ 10 秒）、可选 `include_user_agent` 与 `allow_https_popups`，不接收任何自定义脚本。
  - **声明式本机客户端只读凭据源（`desktop.credentials.declarative.v1`）**：在 `wasm.json` 新增 `desktop_credentials`（依赖 `accounts.cas.v1`、`login.forms.v1`），通过 `desktop.credentials.read`（`{}` 或 `{ "sourceId": "..." }`）支持 `json_file`（含可选前后缀筛选与点路径字段投影）、只读 `sqlite` 及 `keyring`，强制拦截敏感目录/凭据前缀与符号链接，并支持 `remote_snapshot: true` 供桌面端远端模式读取快照导入。
- **生效版本**：主程序 `3.7.5` 之后的发布版本及内置「Agent2API 插件制作」Skill（`1.0.13`）。
- **兼容性与迁移**：既有官方与第三方插件 **100% 向后兼容**（`protocol: 1`、`abi: 1` 与全部旧能力/旧辅助声明保持不变）；采用上述新能力或放宽后回环上限的新版插件在 `<= 3.7.5` 旧主程序上会被清单校验拦截，安装前需先升级主程序。

### 2026-12（3.7.5 之后）：插件错误语义声明（`error_semantics`）、动态登录回调与运行时图标自动加载

- **变更内容**：
  - **统一账户错误语义声明**：主程序在凭证维护、余额查询、账号预热与对话转发中改为按统一标准语义判定，不再依赖各家私有错误码硬编码。插件可在握手 `provider.info` 中新增可选顶层字段 `error_semantics`（`[{ "semantic": "<标准语义>", "codes": ["..."] }]`，最多 32 条、每条最多 64 个码），支持 7 个封闭标准语义：`relogin_required`、`refresh_unconfirmed`、`verification_required`、`service_restricted`、`account_ineligible`、`quota_exhausted`、`no_usage_retry`；`agent2api-wasm-sdk::error_rules` 同步提供 `semantic`、`attach_semantics` 与语义常量。新版主程序亦支持错误对象上的可选 `account_semantic` 字段（单次覆盖）。
  - **动态登录窗口声明**：桌面端登录窗口清理旧版硬编码域名白名单，并在 `login.start` 返回中新增可选 `callbackUrls` / `callbacks`（最多 16 条合法回调地址，拒绝危险协议且 HTTP 仅限本机回环）及 `login_ui` 可选行为开关（`allowHttpsPopups`、`directLoopbackCallback`、`socialRestore`）。
  - **运行时图标与名称动态加载**：`/plugins/runtime/providers/<id>.(png|svg|webp|jpg)` 改为优先从已安装插件包自带图标动态读取，手机端与桌面端统一动态同步插件声明的提供商显示名（`label`）。
- **生效版本**：主程序 `3.7.5` 之后的发布版本及更新后的 `agent2api-wasm-sdk`。
- **兼容性与迁移**：
  - 既有官方与第三方插件 **100% 向后兼容**（`protocol: 1`、`abi: 1`、`requires` 不变，所有新字段均为可选），老插件无需改动即可继续安装运行；
  - 跨版本分发的插件推荐通过 `provider.info` 的 `error_semantics` 申报错误语义（`<= 3.7.5` 旧主程序会自动忽略，不会报错）；错误对象上的 `account_semantic` 字段仅在 `> 3.7.5` 主程序可用（旧主程序对运行期错误对象执行严格字段校验）。

### 2026-12（3.7.3 之后）：`desktop.launch.v1` 新增开关标记文件存储（`presence_file`）与清空系统凭据支持

- **变更内容**：
  - `wasm.json` 的 `desktop_launch.clients[].resources[].storage` 新增 `"kind": "presence_file"`（仅需声明受安全路径白名单约束的 `location`，单文件上限 4 KiB，支持 Windows 与 Linux），用于按布尔值创建空标记文件（`true`）或清理标记文件（`false`），`desktop.launch.read` 返回布尔值，且完整纳入加密备份与 CAS 回滚。
  - `"kind": "keyring"` 在 `desktop.launch.prepare` 的变更值中除 JSON 对象外新增支持 `null`，用于切号时清空备用 Windows 凭据槽位并保留加密备份以便一键恢复。
  - 官方 `agent2api-wasm-antigravity` 同步适配 Antigravity 2.41+ 双槽位统一登录机制，切号时同步清理 `~/.gemini/antigravity-unified-session` 与 `gemini:antigravity-unified`。
- **生效版本**：主程序 `3.7.3` 之后的发布版本、更新后的 `agent2api-wasm-antigravity` 与内置「Agent2API 插件制作」Skill（`1.0.11`）。
- **兼容性与迁移**：
  - 既有插件 **100% 向后兼容**（`protocol: 1`、`abi: 1` 不变）；
  - 使用 `presence_file` 或向 `keyring` 传入 `null` 的新版插件在 `<= 3.7.3` 的旧版主程序上会被清单校验或凭证方案校验拒绝，安装/更新插件前请先升级主程序。

### 2026-12（3.6.11 之后）：提供商插件 `wasm.json` 支持静态声明专属关键词替换规则（`sanitize_rules`）

- **变更内容**：
  - 提供商插件（Agent / 网页）的 `wasm.json` 新增可选字段 `sanitize_rules`（最多 32 条、每条匹配/替换文本各最多 1024 字符，支持 `literal` / `regex`、正则删除重复清理与 `roles` 角色限定），用于向主程序声明该平台专属的出站关键词替换规则。
  - 插件声明的规则仅对该插件自身生效，受全局「关键词替换」总开关统一控制；用户可在「设置 → 安全 → 关键词替换」中按插件查看、启停、编辑、删除或恢复默认，删改在插件升级与重启后持久化保留，卸载插件时自动清理。
- **生效版本**：主程序 `3.6.11` 之后的发布版本与内置「Agent2API 插件制作」Skill（`1.0.10`）。
- **兼容性与迁移**：
  - 既有插件 **100% 向后兼容**，无需修改；
  - 声明了 `sanitize_rules` 的新版插件在 `<= 3.6.11` 的旧版主程序上会被清单校验拒绝，安装前需先升级主程序。

### 2026-12（3.6.8 之后）：全面放宽通用网页授权登录回调（多阶段回调、自定义参数/无 `state`、`POST` 表单回调、双通道轮询完成与路径绑定网关回调）

- **变更内容**：
  - **托管登录本地回调（`managed_login.custom_loopback_profiles`）**：上限增至 8 组，新增可选字段 `callback_method`（`"get"` / `"post_form"`，支持仅限已声明 `authorization_origins` 的 CORS 锁定 `POST` 表单与 `OPTIONS` 预检）、`require_state`（设为 `false` 时强制 `ports: [0]` 随机高位端口防 CSRF）、`state_param`、`code_param`、`redirect_in_query`、`redirect_param` 与 `allow_poll_completion`（开启后允许浏览器步骤发布后由 `login.poll` 原子收尾）；仅声明自定义配置时可省略顶层 `authorization_origins`。
  - **多阶段链式回调**：在 `login.callback` 消费本步输入后，支持继续申请下一阶段本地回调端口并发布下一步浏览器/人机验证步骤（单次登录最多切换 6 步）。
  - **网关内置回调（`login.callback.v1`）**：新增路径绑定路由 `GET /api/session/login/wasm-callback/{flow}`，并在 `login.start` 中一并注入 `callback_url_with_flow` 与 `callback_origin`，兼容上游不回传 `state` 或自带独立 `state` 的平台；`agent2api-wasm-sdk` 同步补充 `publish_browser_with_options`、`CallbackInput` 与 `take_callback_input`。
- **生效版本**：主程序 `3.6.8` 之后的发布版本、更新后的 `agent2api-wasm-sdk` 与内置「Agent2API 插件制作」Skill（`1.0.9`）。
- **兼容性与迁移**：
  - 既有插件 **100% 向后兼容**（`protocol: 1`、`abi: 1` 与既有字段默认值不变）；
  - 使用新增 `custom_loopback_profiles` 字段或 `/api/session/login/wasm-callback/{flow}` 的新版插件在 `<= 3.6.8` 的旧版主程序上会被清单校验拒绝或缺少该路径路由，安装前请先升级主程序。

### 2026-12（3.6.6 之后）：全面开放提供商宿主能力，定时任务插件新增交互式人机验证通道

- **变更内容**：
  - **提供商插件（WASM）**：向第三方全面开放入站对话图片资源通道（`resources.inbound-images.v1`）、通用二维码登录（离线文本 / 内联图片 / 白名单 URL）、登录与短信阿里云人机验证（V2/V3）及自定义 Alicom4（`login.captcha.aliyun.v1`、`login.captcha.alicom4.v1`、`login.sms.alicom4.v1`）、账号/模型请求人机验证令牌池（`verification.account.v1`）以及受控自定义本机 OAuth 回调端口（`managed_login.custom_loopback_profiles`）；同时正式公开此前已开放的签到验证（`verification.claim.v1`）、短信/设备码/回调登录、插件周期任务（`tasks.v1`）、按账号动态源（`http.account-origin.v1`）与客户端切号（`desktop.launch.v1`）能力说明。
  - **定时任务插件（JS 沙箱）**：头部 `permissions` 新增可选布尔字段 `"captcha": true`（默认未声明则禁用，声明安装后用户可随时在插件卡片权限开关中关闭），沙箱新增 `await ctx.captcha.solve(options)` 交互式人机验证接口（支持阿里云 V2/V3、极验、Alicom4），桌面端、网页端、手机端均原生弹窗完成验证。
- **生效版本**：主程序 `3.6.6` 之后的发布版本、更新后的 `agent2api-wasm-sdk` 与内置「Agent2API 插件制作」Skill（`1.0.7`）。
- **兼容性与迁移**：
  - 既有提供商插件、定时任务插件与采集插件 **100% 向后兼容**，无需修改；
  - 使用本次新开放能力的插件在 `<= 3.6.6` 的旧版主程序上无法通过清单校验或无 `ctx.captcha` 接口，安装或运行前需先升级主程序。

### 2026-12（3.6.6 之后）：提供商插件 `wasm.json` `origins` 支持受控单级子域通配白名单

- **变更内容**：
  - `wasm.json` 的 `origins` 在原有精确来源 `https://host[:port]` 之外，新增支持受严格约束的单级子域通配来源 `https://*.<注册域名>`（仅默认 443 端口、仅匹配单级子域、不匹配裸域或多级子域，用于支持由官方网关动态签发同域推理节点的平台，如 `https://*.qwenwork.ai`）。
  - 宿主与社区巡检同步内置安全护栏：拒绝本机/内网/保留后缀、拒绝常见公共二级后缀（如 `com.cn`、`co.uk`）与公共多租户托管/云服务共享域名（如 `github.io`、`workers.dev`、`amazonaws.com`、`aliyuncs.com` 等）；禁止与 `account_origin` 重叠；继续禁用自动重定向；纯直连访问命中的通配子域时拦截指向本机、私网与保留段的解析结果（同时兼容代理远端解析与 TUN FakeIP）。
- **生效版本**：主程序 `3.6.6` 之后的发布版本、同步更新的社区巡检服务，以及声明单级子域白名单的新版提供商插件（如接入 MaaS 动态会话通道的 `agent2api-wasm-qwenwork-intl`）。
- **兼容性与迁移**：
  - 仅使用精确 `origins` 的既有插件 **100% 向后兼容**，无需任何修改；
  - 声明了 `https://*.<域名>` 的新版插件在 `<= 3.6.6` 的旧版主程序上会被清单校验拒绝，安装前需先升级主程序。

### 2026-12（3.6.2-beta.3 之后）：`desktop.launch.v1` 扩展支持 Linux 命令行切号与远程服务器切号

- **变更内容**：
  - `wasm.json` 的 `desktop_launch.clients[]` 校验新增支持 `"platform": "linux"`（仅限 `"switch_only": true`、主目录/安装目录基准、`json_file` / `sqlite` 存储以及 `"identity": { "kind": "elf_executable" }` 或 `"json_product"`），并把 `desktop.launch.check` / `prepare` 上下文中的 `platform` 改为按所选客户端真实平台传值。
  - 桌面端连接远程服务器时，支持按目标选择切换「本机」或「远程服务器」上的客户端（覆盖 Linux 非容器与 Windows 非后台服务环境）。
- **生效版本**：主程序 `3.6.2-beta.3` 之后的发布版本及新增 Linux 切号声明的提供商插件（如 `agent2api-wasm-antigravity`）。
- **兼容性与迁移**：
  - 仅声明 Windows 客户端或未使用 `desktop.launch.v1` 的既有插件 **100% 向后兼容**，无需修改；
  - 声明了 `"platform": "linux"` 的新版插件在旧版主程序上会被清单校验拦截，需先升级主程序再升级插件。

### 2026-12（3.6.2-beta.2 之后）：新增官方 Antigravity 受控 ACP 宿主能力（`antigravity.acp.v1`）

- **变更内容**：
  - 为官方 `antigravity` 提供商新增受白名单保护的宿主能力 `antigravity.acp.v1`（及 SDK 对应模块），使 Antigravity 插件改由未修改的官方 `agy` CLI（ACP + 内置本地 MCP 工具桥 + 按账号目录隔离）完成登录、对话、模型列表、额度查询与令牌续期，不再直连 CloudCode 反代（`origins: []`），并无缝复用已有 Antigravity 账号凭据。
  - `protocol: 1`、`abi: 1` 及通用宿主能力均无破坏性变化。
- **生效版本**：主程序 `3.6.2-beta.2` 之后的发布版本及配套新版 Antigravity 插件（正式发版时标注确切版本）。
- **兼容性与迁移**：
  - 既有第三方插件与其他官方插件 **100% 向后兼容**，无需调整；第三方插件不可声明该专属能力。
  - 更新至新版 Antigravity 插件前需先升级主程序；存量 Antigravity 账号可直接沿用，如遇旧令牌缺少 `aicode` 权限按提示重登一次即可。

### 2026-12（3.6.2-beta.2 之后）：第三方分发体系全面覆盖三类插件

- **变更内容**：
  - `#agent2api-plugin` GitHub Topic 自动收录、GitHub `owner/repo` 仓库直装与自定义插件源目录同步扩展支持 **定时任务插件（`scheduled_task`，仅限 `*-task-script.zip`）** 和 **本机采集插件（`local_collector`，强制零联网与 4 项只读能力）**。
  - 新增统一社区主目录 `community-plugins.json`（`schemaVersion: 2`）；自定义插件源同时兼容 `schemaVersion: 1` 与 `2`。
  - 原 `community-wasm.json`（`schemaVersion: 1`）继续保留并仅返回提供商插件，确保旧版客户端升级前正常运行。
- **生效版本**：主程序 `3.6.2-beta.2` 之后的发布版本及同步更新后的官网/管理端巡检服务。
- **兼容性与迁移**：
  - 既有提供商插件与 `schemaVersion: 1` 自定义插件源 **100% 向后兼容**，无需调整；
  - 定时任务或采集器作者如需开启第三方分发，按方式 1~3 在仓库根目录补齐规范清单、发布对应 `.zip` 正式 Release 并加上 `agent2api-plugin` Topic 即可。
