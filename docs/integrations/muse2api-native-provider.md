# Muse2API WASM Provider 整合方案

状态：Phase 0 源码与接口盘点完成；WASM 账号导入骨架已提交到 Agent2Providers Fork，账号单元测试和 wasm32 编译检查已通过 CI。最新 SDK 源码核对发现，旧原生 Provider 进程不是 WASM Native Helper，且当前尚未确认第三方可用的 helper API；宿主契约是 Chromium Runtime 的前置阻塞。聊天、图片和视频尚未实现或验收。

目标分支：`feat/muse-native-provider`

上游：
- Agent2API：`aimod-cc/Agent2API`
- Agent2Providers：`ProvidersPlugin/Agent2Providers`
- Muse2API：`czg86389-hub/muse2api`

## 1. 架构事实

Agent2API 的正式 Provider Plugin 使用独立 WASM 包（`wasm32-unknown-unknown`），通过 `agent2api-wasm-sdk` 和 `wasm.json` 的宿主能力 / HTTPS origins 白名单运行。WASM 不提供 WASI，不能直接启动 Chromium、读本机文件或任意建立套接字。

Agent2Providers 仓库还保留旧原生进程 Provider 包（`crates/providers`），使用 `agent2api-provider-sdk` 的 `Provider` trait 和 stdin/stdout JSON-RPC。源码核对显示，这套旧 SDK 并没有 `native_helpers()` / `native_call()` 注册与调用入口；旧原生 Provider 进程也不会自动成为 WASM 的 helper。Agent2API 文档提到若干宿主本机能力，但其中部分明确受官方提供商白名单保护，不能据此推断第三方 Muse 包已获授权。两套体系不能混为一谈。

目标拆分：
1. `wasm/muse`：Muse Provider、账号规范化、Cookie secret/public、协议适配。
2. 原生辅助能力 `muse.browser.v1`：Chromium/CDP、BrowserContext、页面操作、Cookie 轮换和媒体读取。固定 operation 列表、显式用户授权、包版本/digest 绑定；禁止任意 shell 或任意脚本执行。
3. Agent2API 宿主：账号与代理、任务状态、媒体资源持久化及跨端 HTTP 路由。

## 2. Muse 的关键依赖

Muse2API 的 `app.py` 提供 Chat / Responses / Anthropic、Images、Videos、管理 API；`engine.py` 负责 Chromium/CDP、隔离 BrowserContext、Cookie 注入、素材上传和生成；`store.py` 管理 JSON 账号/任务；`proxy.py` 管理 HTTP / SOCKS5 代理。

核心约束：
- Muse 必要会话 Cookie 为 `hatch_sess`。
- 每个账号和任务必须隔离 BrowserContext；不能复用上一账号的 Cookie。
- 代理错误与 Cookie 失效必须区分；代理失败禁止静默直连。
- 只保存上游真实返回的新 Cookie；Session 检查成功不能虚增有效期。
- Chat / Responses / Anthropic 目前主要是纯文本兼容；不能宣称结构化工具调用闭环。
- Videos 是异步任务，需要提交、轮询、取消和取回媒体内容。

## 3. Chromium Runtime 设计与宿主前置条件

Native Helper 宿主能力的独立 RFC 已提交：[`docs/architecture/native-helper-capability-v1.md`](../architecture/native-helper-capability-v1.md)。该 RFC 定义了授权绑定、调用边界、账号隔离、进程生命周期、媒体资源句柄和验收测试。

**当前阻塞：尚未确认存在已向第三方开放的 Native Helper API。** 在宿主正式提供可授权、可撤销、按包 digest 绑定的 helper 能力之前，不应在 Agent2Providers 里写一个 WASM 无法调用的孤立原生进程，也不能把 Muse 伪装成普通 HTTP Provider。

建议先由 Agent2API 宿主增加通用受控能力（暂定 `native.helpers.v1`），而不是给 WASM 开放通用进程执行：
- WASM 声明固定 helper ID；原生包声明可提供的 helper 与 operations；
- 用户明确授权后，宿主按 helper 包版本和 digest 绑定授权；
- helper 只接受严格 schema 的结构化 Muse 操作；
- helper 从宿主账号存储读取 Muse secret 与账号代理，并使用 CAS 写回 Cookie；
- 每账号独立 BrowserContext、Cookie jar、代理和下载目录；
- 取消/超时必须清理页面、BrowserContext、CDP 连接、代理 relay 和浏览器子进程；
- Windows / macOS / Linux / Docker 共享同一接口，平台差异留在 helper 实现。

大媒体不能经一次普通 `native_call` 返回：原生辅助调用请求/响应大小有限。图片/视频需要宿主资源句柄或分块媒体资源接口。

## 4. 视频任务接口盘点

已检查 Agent2API 当前接口：
- `/api/plugin-tasks` + `tasks.v1`：WASM 插件周期后台任务声明（签到、维护等），不是用户生成任务 API。
- `/api/task-jobs`：定时任务实例与运行记录，也不是视频生成任务 API。
- `core/upstream/image_tasks.rs`：图片上游异步轮询，不是通用视频任务接口。
- `http.managed-task.v1` / `managed_task.rs`：固定约束的 MonkeyCode 对话任务生命周期，不是通用 Provider 视频任务接口。
- WASM SDK 当前没有与 Muse `POST /v1/videos`、`GET /v1/videos/{id}`、`GET /content` 对等的 Provider 级异步视频契约。

结论：当前不能直接复用一个通用 Provider 视频任务 API。需要新增宿主契约（暂定 `provider.media-tasks.v1`），覆盖：
1. 提交任务、幂等键与宿主任务 ID；
2. 持久化 provider、账号、上游 task ID、状态和创建时间；
3. 只读查询状态，不重新提交上游生成；
4. 取消与明确终态；
5. 媒体结果通过宿主资源句柄 / Range 下载，不把大文件放进 WASM JSON；
6. 宿主重启后恢复状态，未知上游状态不得盲目重放有副作用请求。

## 5. 已提交的初始代码

Agent2Providers Fork 的 `wasm/muse/` 已新增：
- WASM package / Cargo manifest / sandbox manifest / icon；
- `src/lib.rs`：Provider 入口，明确 chat、images、videos 全部关闭；
- `src/account.rs`：手工 Cookie、JSON、Base64 文本导入；要求 `hatch_sess`；限制输入大小、Cookie 数量和值长度；公开视图不回显 Cookie。

导入仅做格式检查，不访问 Muse，也不代表 Cookie 有效。账号单元测试与 wasm32 编译检查已通过 GitHub Actions；尚未真实账号验收。`wasm.json` 的 `verified` 保持 false。

## 6. 分阶段实施

### Phase 0 — 源码与接口盘点（完成）
- 盘点 Muse app / engine / CDP / store / proxy / tests。
- 盘点 Agent2API WASM、native helper、scheduled tasks 和 image task API。
- 确认视频任务缺少 Provider 级异步 API。

### Phase 1 — 账号与 Runtime 宿主契约
- 编译并修复 WASM Cookie 导入。
- 提交并评审第三方可授权的 Native Helper 宿主契约；明确用户授权、包 digest 绑定、operation schema、账号 secret/proxy 注入和资源句柄。
- 宿主 API 合入后，再实现固定的 Chromium 检测、启动、账号 BrowserContext 隔离与关闭。
- 接入账号代理、Cookie 注入/读取与 CAS 写回，并测试账号隔离、代理失败关闭、取消和资源清理。

### Phase 2 — 最小文本聊天
- 完成 Muse 页面流程和取消语义。
- helper 有界分块输出，WASM 转为 OpenAI Chat SSE。
- 验证首字节、结束标记、超时、取消、重启与多账号并发。

### Phase 3 — 图片与视频
- 先完成宿主媒体资源句柄，再接图片生成/编辑与素材上传。
- 实现 `provider.media-tasks.v1` 后接视频提交、状态、取消和 Range 取片。

### Phase 4 — 管理与跨平台
- 迁移 Session 检查、真实 Cookie 轮换、VM 唤醒、媒体库和任务管理。
- Windows、macOS、Linux、Docker 分别构建与验收。

## 7. 安全与许可

Cookie、Session、代理密码只进入账号 secret；日志和 public view 不得泄露。素材下载防 SSRF；上传校验 MIME、文件签名、大小与时长。代理失败失败关闭。未知视频任务状态不盲目重放。

Muse2API 是 MIT；Agent2Providers WASM 包按本仓库现行 AGPL-3.0-only 许可。保留 Muse 原版权声明，分发前复核许可证义务。
