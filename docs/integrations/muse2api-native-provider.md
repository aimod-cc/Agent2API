# Muse2API WASM Provider 整合方案

状态：Phase 0 源码盘点完成；WASM 账号导入骨架已提交到 Agent2Providers Fork，账号单元测试和 wasm32 编译检查已通过 CI。已核实 Agent2API 现有 `native.helpers.v1` 可供第三方 WASM Provider 调用，正在按现有桥接实现独立 Chromium Helper。聊天、图片和视频仍未实现或验收。

目标分支：`feat/muse-native-provider`

上游：
- Agent2API：`aimod-cc/Agent2API`
- Agent2Providers：`ProvidersPlugin/Agent2Providers`
- Muse2API：`czg86389-hub/muse2api`

## 1. 已核实的真实架构

Agent2API 的 Provider Plugin 使用独立 WASM 包（`wasm32-unknown-unknown`），通过 `agent2api-wasm-sdk` 和 `wasm.json` 的宿主能力 / HTTPS origins 白名单运行。WASM 本身不能直接启动 Chromium、读取任意本机文件或任意建立套接字。

**重要修正：Agent2API 已经实现 `native.helpers.v1`。** 宿主通过 WASM manifest 中的 `helpers` 声明、原生 Provider 的 `native.helpers` / `native.call` RPC、显式用户授权，以及 caller/helper 包版本和 digest 校验，允许 WASM Provider 调用固定原生 Helper 操作。Agent2Providers 的 `Provider` trait 已有 `native_helpers()` 和 `native_call()` 方法。

因此不需要重新发明宿主通用 helper transport，也不需要开放任意 shell。正确做法是在 Agent2Providers 中增加一个专用的原生 Muse Browser Helper，由 Muse WASM Provider 通过现有授权桥调用。

当前桥接的边界也必须准确理解：
- `native.call` 是有界 JSON RPC，宿主请求/响应限制为 256 KiB；
- 宿主已对 Muse Helper 的上下文操作注入可信账号绑定：移除 WASM 自报的 `account_key`，改用本次宿主调用的账号 ID；`context.ensure` 还会注入宿主选定的代理出口和直连/系统代理策略。Cookie 仍由 Muse WASM 从当前账号 secret 中取出后传给受限 helper；
- 大媒体不能通过该 JSON RPC 回传；
- Agent2API 尚无通用 Provider 级持久化视频任务接口。

详细实现边界见：[Muse Browser Helper Integration RFC](../architecture/native-helper-capability-v1.md)。

## 2. 目标拆分

1. `wasm/muse`：Muse Provider、账号规范化、Cookie secret/public、协议适配。
2. 原生 Helper（`muse.browser.v1`）：Chromium/CDP、BrowserContext、页面工作流、Cookie 更新和媒体元数据。只暴露固定 operations，不暴露任意 CDP/JavaScript/shell。
3. Agent2API 宿主：继续负责插件安装、显式授权、包 digest 绑定、调用限额和生命周期；后续补充媒体资源句柄与视频任务持久化 API。

## 3. Muse 的关键依赖

Muse2API 的 `app.py` 提供 Chat / Responses / Anthropic、Images、Videos 和管理 API；`engine.py` 负责 Chromium/CDP、BrowserContext、Cookie 注入、素材上传和生成；`store.py` 管理 JSON 账号/任务；`proxy.py` 管理 HTTP / SOCKS5 代理。

核心约束：
- Muse 必需会话 Cookie 为 `hatch_sess`。
- 每个账号必须隔离 BrowserContext、Cookie/storage 和下载目录。
- 代理错误与 Cookie 失效必须区分；代理失败禁止静默直连。
- 只保存上游真实返回的新 Cookie；Session 检查成功不能虚增有效期。
- Chat / Responses / Anthropic 目前主要是纯文本兼容；不能宣称结构化工具调用闭环。
- Videos 是异步任务，需要提交、轮询、取消和取回媒体内容。

## 4. Helper 首期协议

Helper ID：`muse.browser.v1`

当前已实现的固定操作：
- `runtime.check`、`browser.start`、`browser.stop`：检查、启动和停止受控 Chromium Runtime。
- `context.ensure`、`context.dispose`：按宿主账号创建/复用/销毁独立 BrowserContext，并使用宿主选定代理。
- `context.set_cookies`：只清理目标 BrowserContext 的旧 Cookie，再注入 `.muse.ai` Cookie，保留过期时间并拒绝过期 `hatch_sess`。
- `session.verify`：只访问固定 `https://muse.ai/thread/new` 页面，检测页面初始化、聊天输入框和登录提示；仅返回 authenticated / logged_out / indeterminate，不返回 Cookie 或页面正文。

后续操作规划：`chat.start` / `chat.poll` / `chat.cancel`、媒体资源引用与读取；这些尚未实现。

禁止通用 `cdp.send`、`page.evaluate`、shell、任意文件路径和任意 URL 操作。所有操作严格校验输入字段、长度、期限、并发和取消信号。

首个可验收切片先完成 runtime 检测、上下文打开/关闭、Muse 登录态探测和账号隔离；通过测试后才启用 chat。

## 5. 账号、Cookie 与代理边界

当前 `native.call` payload 仍是受限 JSON，但 Muse 上下文操作的账号身份和代理由宿主绑定：
- Muse WASM 仅传递当前账号所需的最小 Cookie 和过期时间；
- 宿主覆盖账号标识并注入代理选择，helper 不信任 WASM 自报 account_key；
- helper 不得枚举账号，也不得仅凭外部 account ID 读取其他账号；
- helper 不能将 Cookie、代理密码、Authorization 或 CDP websocket token 写入日志；
- 每个账号使用独立 BrowserContext、Cookie jar、下载目录和代理出口；
- 代理连接/认证失败必须失败关闭，不能退回直连；
- 仅持久化上游真实返回的 Cookie 更新，并使用账号状态 CAS 写回。

后续可以再扩展宿主 opaque account/egress handles，避免通过 JSON payload 传递原始凭据；这不是首个隔离原型的必要前提，但正式发布前应评估。

## 6. 视频任务与媒体资源接口盘点

已检查 Agent2API 当前接口：
- `/api/plugin-tasks` + `tasks.v1`：周期后台任务声明，不是用户生成任务 API。
- `/api/task-jobs`：定时任务实例，不是视频任务 API。
- `core/upstream/image_tasks.rs`：图片上游异步轮询，不是通用视频任务 API。
- `http.managed-task.v1`：固定约束的 MonkeyCode 对话任务生命周期，不是通用 Provider 视频任务 API。

因此仍需要两个宿主能力：
1. **媒体资源句柄**：有界分块读取 / Range、调用方与账号归属、总字节/生命周期/空闲超时/磁盘配额、取消与清理。不能把大文件塞入 256 KiB JSON RPC。
2. **Provider 级异步媒体任务**（暂定 `provider.media-tasks.v1`）：提交与幂等键、持久化宿主 task ID/上游 task ID/账号/状态、只读查询、取消、重启恢复；未知上游状态不得盲目重放有副作用的提交。

## 7. 已提交的初始代码

Agent2Providers Fork 的 `wasm/muse/` 已新增：
- WASM package / Cargo manifest / sandbox manifest / icon；
- `src/lib.rs`：Provider 入口，明确 chat、images、videos 全部关闭；
- `src/account.rs`：手工 Cookie、JSON、Base64 文本导入；要求 `hatch_sess`；限制输入大小、Cookie 数量和值长度；公开视图不回显 Cookie。

导入只做格式检查，不访问 Muse，也不代表 Cookie 有效。账号单元测试与 wasm32 编译检查已通过 GitHub Actions；尚未真实账号验收。 `wasm.json` 的 `verified` 保持 false。

## 8. 分阶段实施

### Phase 0 — 源码与接口盘点（完成）
- 盘点 Muse app / engine / CDP / store / proxy。
- 盘点 Agent2API WASM、Native Helper、scheduled tasks 和 image task API。
- 确认已有 `native.helpers.v1` 桥接，以及视频任务/媒体资源接口缺口。

### Phase 1 — 账号与 Browser Helper（基础切片已完成）
- 已实现专用原生 `muse.browser.v1` Helper、Chromium Runtime 和受限 CDP 通道。
- 已实现宿主账号绑定、宿主代理注入、BrowserContext 隔离、Cookie 注入/过期检查/按上下文清理。
- 已实现固定 Muse 页面会话探测；真实 Muse 账号登录尚未验收。
- 真实 Chrome CI 已通过双账号 Cookie 隔离、Cookie 刷新清理、页面级 CDP 命令和每账号代理路由测试；Agent2API Ubuntu/Windows/macOS 服务端测试通过。
- 仍需完成真实 Muse 登录验收、认证代理、系统代理转发、Cookie 轮换 CAS 写回和取消/资源清理。

### Phase 2 — 最小文本聊天
- 完成 Muse 页面工作流、超时与取消语义。
- helper 返回有界文本块，WASM 转为 OpenAI Chat SSE。
- 验证首字节、结束标记、超时、取消、helper 重启与多账号并发。

### Phase 3 — 图片与视频
- 先完成宿主媒体资源句柄，再接图片生成/编辑与素材上传。
- 实现 `provider.media-tasks.v1` 后接视频提交、状态、取消和 Range 取片。

### Phase 4 — 管理与跨平台
- 迁移 Session 检查、真实 Cookie 轮换、VM 唤醒、媒体库和任务管理。
- Windows、macOS、Linux、Docker 分别构建与验收。

## 9. 安全与许可

Cookie、Session、代理密码只进入必要的 secret/受控 IPC；日志和 public view 不得泄露。素材下载防 SSRF；上传校验 MIME、文件签名、大小与时长。代理失败失败关闭。未知视频任务状态不盲目重放。

Muse2API 是 MIT；Agent2Providers WASM 包按本仓库现行 AGPL-3.0-only 许可。保留 Muse 原版权声明，分发前复核许可证义务。
