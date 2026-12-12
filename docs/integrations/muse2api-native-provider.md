# Muse2API 原生 Provider 整合实施方案

状态：设计基线（尚未接入上游真实账号、尚未实现 Provider、尚未构建验收）

目标分支：`feat/muse-native-provider`

上游：
- Agent2API：`aimod-cc/Agent2API`，本仓库为其 Fork。
- Muse2API：`czg86389-hub/muse2api`。

## 1. 已核实的架构约束

Agent2API 的提供商必须使用独立 WASM 包；WASM 不提供 WASI、任意进程启动、任意文件系统或浏览器绑定。网络请求必须经宿主 SDK 和清单授权。每次 WASM 调用会创建新实例，账号与会话状态必须使用宿主提供的受控持久化能力。

Muse2API 当前不是纯 HTTP API 适配器。其 README 描述的主要执行路径依赖 Chromium CDP、热标签页 / WebSocket 隧道、独立 BrowserContext、账号 Cookie、浏览器媒体上传与异步生成任务。仓库还包含 FastAPI 管理 API、管理页面、JSON 账号 / 任务存储、Chrome 导号扩展、媒体库和缩略图逻辑。

因此，不得把 Muse Python 代码或 Chromium 依赖直接编进 WASM，也不得将其现有能力简单声明为已支持。

## 2. 目标架构

### 2.1 Provider 包（WASM）

新增独立身份 `muse` 的 WASM Provider，负责：
- Provider 握手、模型目录与能力声明；
- 账号规范化、稳定身份、凭证公开视图；
- Chat / SSE 协议适配；
- Images generations / edits 的标准请求与响应适配；
- Videos 创建、查询、完成状态与媒体结果适配；
- 错误分类、取消、账号级状态与模型目录缓存。

包只声明经过源码与真实协议证据确认的 HTTPS origins 和宿主 requires。初始 `verified` 必须为 false；未真实验收的能力标记为 implemented-unverified 或 undeclared。

### 2.2 受控 Muse Runtime（宿主侧能力，需另行设计审批）

CDP、Chromium BrowserContext、热连接复用、浏览器上传下载等不能由 WASM 自行执行。若逆向确认这些步骤不可由受支持的 HTTPS / WebSocket 请求替代，则需要新增一个最小权限宿主服务，例如 `muse.browser.v1`：
- 只接受结构化的 Muse 操作，不暴露任意命令执行；
- 按 provider、账号和任务隔离 BrowserContext；
- Cookie / Session 只在加密账号 secret 与受控 runtime 间传递；
- 代理按账号绑定，代理失败禁止静默直连；
- 支持取消、超时、资源限额、并发配额和清理；
- Docker、Windows、macOS、Linux 使用同一受控接口，平台差异留在 runtime 实现层；
- 不允许远程管理接口直接读取本机浏览器 Cookie 或任意文件。

该能力会涉及 WASM 宿主 ABI / SDK 权限契约变更，必须先完成威胁建模和协议联动文档，再编写插件调用。不能在 `wasm.json` 中虚构 requires 名称。

### 2.3 管理界面

优先使用 Agent2API 现有通用 WASM Provider 管理界面：
- 动态登录方法与账号表单；
- 账号健康、有效期、代理状态与安全公开信息；
- Provider settings、任务列表与状态；
- 媒体资源以宿主媒体资源能力管理。

若现有通用界面无法表达媒体库或任务详情，先定义跨桌面 / Web / 手机的声明式 UI 契约；WASM 包不得携带自定义 HTML / JS UI。

## 3. Muse 功能迁移矩阵

| Muse 现有能力 | 目标实现 | 当前状态 |
|---|---|---|
| 多账号导入、标签、启停、删除 | 通用 Provider accounts + secret | 待实现 |
| Cookie 与过期时间 | 加密 secret、脱敏 public view | 待实现 |
| 账号亲和、轮转、并发互斥 | 宿主账号调度与账号隔离状态 | 待设计 / 待实现 |
| 会话检查、VM 唤醒、续期 | 先核对上游真实续期证据；无续期材料不得宣称自动续期 | 待核实 |
| Chat Completions / Responses / Anthropic | WASM conversation + 标准流转换 | 待实现 |
| 图片生成 / 编辑 | images capability 与标准图像入口 | 待实现 |
| 视频生成与状态轮询 | 异步任务契约与视频结果资源 | 待实现 |
| 媒体库、MP4 / WebP、缩略图 | 宿主资源存储与媒体索引 | 待设计 |
| 账号独立 HTTP / SOCKS5 代理 | 宿主账号代理绑定 | 待实现 |
| Chrome 一键导号 | 明确授权的桌面导入流程；非桌面端提供受限替代方式 | 待设计 |
| 管理面板与接口调试 | Agent2API 原生界面与调试日志 | 待实现 |
| 更新检查 / 一键升级 | 不迁移任意远程代码更新；交由 Agent2API 正式发布流程 | 不迁移 |

## 4. 安全与兼容原则

1. 不在日志、错误、管理 API 或公开账号视图中输出 Cookie、Session、代理密码。
2. 不能把“session 检查成功”当作“凭证已续期”；只保存上游实际返回的新 Cookie 与有效期。
3. 账号代理失败必须失败关闭，不回退直连。
4. 媒体 URL 下载需防 SSRF；禁止访问 localhost、私网、链路本地和云元数据地址。
5. 对上传素材限制 MIME、文件签名、文件大小、总大小和视频时长；不信任客户端 Content-Type。
6. 生成任务需幂等标识、取消、超时、并发限制与结果清理；未知完成状态不能盲目重试副作用操作。
7. 保留 Muse 原有 MIT 许可证与版权声明；Agent2API 的 AGPL-3.0 义务继续适用。整合分发前核对依赖及衍生作品的许可证兼容性。

## 5. 分阶段实施

### Phase 0 — 证据与接口盘点
- 阅读 Muse app / engine / cdp / store / config / proxy / extension / deploy 的实际调用路径。
- 绘制 Chat、Images、Videos、Session、VM wake、媒体上传下载的请求序列。
- 区分直接 HTTP 能力与必须由 Chromium 执行的步骤。
- 明确账号凭证结构、Cookie 轮换规则、账号身份与有效期计算证据。
- 输出宿主缺失能力清单，先决定是否需要新增受控 runtime capability。

### Phase 1 — 最小 WASM Provider
- 只在宿主契约已存在的范围内实现包、握手、登录、账号规范化和模型目录。
- 先实现已证实可由宿主网络 API 完成的最小 Chat 流程。
- 不虚报图片、视频、自动续期、余额或签到能力。

### Phase 2 — 多模态与任务
- 完成图片生成 / 编辑与素材上传。
- 完成视频任务创建、轮询、取消和媒体持久化。
- 接通媒体库与任务 UI。

### Phase 3 — 账号管理与桌面导入
- 账号亲和调度、并发互斥、代理绑定、健康检查。
- 授权的桌面 Cookie 导入与安全迁移。
- 仅在有真实上游续期证据时实现续期。

### Phase 4 — 全平台交付
- WASM 包跨平台复用。
- Runtime 分别实现 Docker、Windows、macOS、Linux 适配。
- 执行构建、静态检查、隔离环境回归与授权账号验收。
- 未执行的测试和未获得的上游账号结果一律标记未验收。

## 6. 当前阻塞与下一步

Agent2API 主仓库的 WASM Provider 源码位于独立插件仓库工作区；主仓库树中没有可直接提交的 `plugin/Agent2Providers` 源码目录。本分支目前只能提交主仓库范围内的设计基线。开始 Phase 1 前，需要取得并连接 Agent2Providers 插件仓库的写入权限，或由用户提供该仓库的可写 Fork。

本次提交不修改 `main`，不创建 Release，不触发上游账号操作，也不宣称功能已实现。
