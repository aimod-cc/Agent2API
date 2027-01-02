# 外部进程类插件（External Process Plugin）

外部进程类插件用于需要**本机常驻进程 / 本地服务**的扩展场景（例如本地代理、本地工具服务）。
它**不在 WASM / QuickJS 沙箱内运行**：包内可执行文件以当前网关用户身份运行，安装即代表用户信任该包。
宿主只负责通用生命周期、端口就绪检查与受控的 UI/API 反向代理，不包含任何具体业务逻辑。

## 安装包结构

ZIP 根目录必须包含 `external.json`、当前平台的可执行文件以及可选 `ui/` 静态页面：

```
plugin.zip
├─ external.json
├─ bin/<os>-<arch>/<executable>     # 入口及其运行所需文件
├─ app/...                          # 可选
└─ ui/index.html + ui/assets/...    # 可选：由宿主托管给 iframe
```

支持 `linux-x64`、`linux-arm64`、`windows-x64` 等 `{os}-{arch}` 目标（`std::env::consts::OS` /
`ARCH`，`x86_64` 归一为 `x64`、`aarch64` 归一为 `arm64`、macOS 记为 `macos`）。
安装时会校验当前平台入口文件与声明的 `ui` 文件存在；解压后为入口与 `bin/` 下文件补充可执行权限。

ZIP 上限 **96 MiB**（解压后 ≤ 512 MiB、≤ 4096 个文件）；`/api/plugins/install` 的 `maxPackBytes`
会随之返回 96 MiB。WASM 提供商插件仍按原 24 MiB 限制校验。

## external.json

```json
{
  "id": "my-external-plugin",
  "name": "My External Plugin",
  "version": "1.0.0",
  "description": "可选说明",
  "entry": {
    "linux-x64": "bin/linux-x64/my-service",
    "windows-x64": "bin/windows-x64/my-service.exe"
  },
  "args": ["--config", "app/config.json"],
  "port": 18999,
  "tokenEnv": "MY_PLUGIN_TOKEN",
  "dataDirEnv": "MY_PLUGIN_DATA_DIR",
  "portEnv": "MY_PLUGIN_PORT",
  "hostEnv": "MY_PLUGIN_HOST",
  "env": {
    "MY_PLUGIN_RESOURCE": "{dir}/bin/linux-x64/helper"
  },
  "ui": [
    {
      "id": "main",
      "title": "我的插件",
      "icon": "plugins",
      "entry": "index.html",
      "group": "g-forward",
      "order": 60,
      "tokenParam": "token"
    }
  ]
}
```

字段说明：

- `id`：`[A-Za-z0-9._-]`，不超过 48 字符；不能与已安装的 WASM 提供商 / 定时任务 / 本地采集器包 id 冲突。
- `version`：非空，不超过 40 字符。
- `entry`：平台 → 相对 `app/` 目录的入口文件路径（禁止绝对路径、`..`、反斜杠）。
- `args`：启动入口的参数（可选）。
- `port`：插件本地 HTTP 服务端口（`127.0.0.1:<port>`）；宿主用它反向代理 UI 的 `api/` 请求并探测就绪（最多等待 25 秒）。
- 环境变量映射（均可选）：宿主会额外注入通用变量 `PLUGIN_ID`、`PLUGIN_DATA_DIR`、`PLUGIN_TOKEN`、
  `PLUGIN_PORT`、`PLUGIN_DIR`；`tokenEnv` / `dataDirEnv` / `portEnv` / `hostEnv` 指定插件约定的变量名；
  `hostEnv` 的值为 `127.0.0.1`；`env` 支持 `{dir}`（插件 `app/` 目录）与 `{data}`（持久数据目录）占位符。
- `ui`：复用既有 `packs[].ui[]` 契约，宿主把页面注册进侧栏菜单并在 iframe 中打开。
  - `entry` 相对 `ui/` 目录；
  - `tokenParam` 非空时，宿主把生成的控制令牌以 `?<tokenParam>=<token>` 附到页面 URL（该 URL 只出现在受鉴权的插件列表中）；
  - `group` 为客户端侧栏分组 id（如 `g-overview` / `g-forward` / `g-diag` / `g-system`）。

## 宿主行为

1. **安装**：`/api/plugins/install?preview=true`（base64 包体）先返回预览；
   正式安装解压到 `{config_dir}/external-plugins/<id>/app/`，数据目录为 `{config_dir}/external-plugins/<id>/data/`（升级保留）。
2. **令牌**：首次安装生成 24 字节随机令牌（hex），保存在 `{config_dir}/external-plugins/<id>/state.json`，升级保留。
3. **进程生命周期**：安装/启用/网关启动时拉起；停用/卸载/网关停机时终止（Unix 先 `SIGTERM`，超时后强杀；Windows 用 `taskkill /T /F`）。
   进程输出写到 `{config_dir}/external-plugins/<id>/plugin.log`。
4. **UI 托管**：`/plugins/<id>/ui/<rest>`：
   - 静态文件从 `app/ui/<rest>` 读取（仅 GET/HEAD，拒绝路径穿越，`Cache-Control: no-store`）；
   - `api/...` 反向代理到 `http://127.0.0.1:<port>/api/...`（保留方法、请求头与查询串；响应当前为完整缓冲）。
   页面内相对 `api/v1/...` 请求会落到 `/plugins/<id>/ui/api/v1/...`，由宿主代理到插件服务。
5. **插件列表**：外部进程插件会以 `PackSummary` 形式出现在 `/api/plugins` 的 `packs[]` 中
   （`providers: []`、`source: local`、`signed: false`、`ui: [...]`），并随插件启停/卸载动态出现或消失。

## 安全说明

- 外部进程插件**不是沙箱插件**：包内代码拥有与网关进程相同的本机权限，请只安装可信来源的包；
- 宿主不校验签名；安装弹窗会展示包名、版本、平台与界面信息，用户需自行确认来源；
- 生成的控制令牌只通过受鉴权的 `/api/plugins` 列表返回给已登录面板；插件服务仍应校验请求头中的令牌。

## 示例：最小测试插件

一个最小外部插件可以是一个 Windows/Linux 可执行脚本或二进制：读取环境变量 `*_PORT` / `*_TOKEN`，
监听 `127.0.0.1:<port>`，提供 `/api/v1/health`，并在 `ui/index.html` 中调用该接口。打包后通过
「插件 → 安装插件 → 本地文件」上传即可；无需修改前端。

