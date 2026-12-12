# AGENTS.md

> **涉及分支、发版、版本号的操作，一律按 Skill `release-flow` 执行：**
> **`.agents/skills/release-flow/SKILL.md`** —— 动手前先读它，细则一律以该文件为准，本文件只作入口指路。
>
> 覆盖范围：切分支 / 给 PR 选 base / 合并 PR / 回复 Issue、PR / 改版本号 / 写更新日志 /
> 打 tag / 挂 GitHub Release / 发 beta 预发布版 / 发版验收 / 排查发版失败。

## 两条红线（先问人，不得自行推进）

1. **发版**：改版本号、推 `main` / `beta`、打 tag、挂 Release 之前，先把版本号与「这次要发什么」讲清楚，等用户确认；**未经确认不得推任何分支或 tag** —— tag 一旦推出去就会触发构建、产出公开的安装包与镜像，收不回来。
2. **更新日志**：写好的日志（= 发布提交信息 = Release 正文）必须先给用户逐条过目；按反馈改完**再确认一次**才能提交。

其余细则（分支落脚点、署名与 AI 落款、六处版本号、正式版 / beta 完整流程、验收清单、已知坑与排查）见上述 Skill。

## 反代提供商问题排查

收到反代提供商相关的问题反馈时，**优先使用网络搜索查找已有解决方案**，重点参考同类项目的 Issue、PR、修复记录和适配实现，了解其他项目是否遇到过相同问题、如何解决。**不要默认从零自行排查**：先核对已有方案与本项目的适用性，优先借鉴可靠的解决思路；未找到可靠方案、现有方案不适用或仍有未解决的问题时，再开展针对性的本地排查。

## 本地开发与冒烟测试隔离

在本机拉起 `agent2api-server`、桌面端开发实例或任何需要启动网关的冒烟测试时，**严禁直接使用默认数据目录（`~/.agent2api`）和默认端口（`3065`）**，必须通过环境变量完全隔离：

- **`AGENT2API_PROXY_HOME`**：必须指向本次测试专用的空临时目录（用完即删），**绝不可**指向或默认落到 `~/.agent2api`。
- **`AGENT2API_PROXY_PORT`**：必须指定未占用的临时端口（如 `13065`），避开正式版默认的 `3065`。
- **`AGENT2API_HOST`**：拉起 `agent2api-server` 时显式设为 `127.0.0.1`，避免默认监听 `0.0.0.0` 对外暴露；纯本机临时接口验证若需跳过鉴权，仅在已隔离临时目录且绑定 `127.0.0.1` 时再配合 `AGENT2API_ALLOW_NO_KEY=1`。

**原因**：开发机通常会常驻运行正式版 Agent2API 桌面客户端（占用 `~/.agent2api` 与 `3065` 端口）。若不隔离直接启动调试版网关，不仅会与正式版并发读写同一份 `agent2api.db` 和插件注册表文件，还会在启动阶段先拉起插件、紧接着因端口冲突退出并强行中止加载中的插件，把大量 `Wasm 插件已关闭` / `插件启动失败` 等假报错直接写进正式版日志库，污染正式环境并误导排查。

测试结束后务必停止临时拉起的进程并清理临时目录，不要遗留后台进程或临时文件。

## 提交与推送前检查

每次向 `beta` 提交并推送代码前，必须执行以下轻量检查，防止测试编译失败、旧测试回归或前端产物失配流入 CI：

1. **后端改动必过测试编译与相关单测**：
   - 只要改动了 `desktop-tauri/src-tauri/server/` 下的代码，提交前必须先运行测试编译检查（`cargo test --manifest-path desktop-tauri/src-tauri/Cargo.toml -p agent2api-server --no-run`），确保所有测试代码无字段缺失或签名不匹配；
   - 运行本次改动涉及模块的单元测试；若修改了公共结构体、数据库表结构、SQL 列顺序或接口字段，必须同步更新并验证对应的旧测试。
2. **工作区隔离，禁止混装打包**：
   - 提交前先运行 `git status --short` 清点工作区。若存在不属于本次任务的未提交改动（尤其是前端源码），**不得直接带入前端产物重建与提交**，应先与用户确认拆分或先独立处理，避免未提交代码被 `pre-commit` 编入 `desktop-tauri/ui/` 导致 CI 的 `frontend-artifacts` 校验失败。
3. **推送后核对 CI 状态**：
   - 推上 `beta` 后及时确认 `rust-tests` 与 `frontend-artifacts` 结果，发现失败优先就地修复，避免红灯累积到后续提交。

## 文档落点

安装 / 部署 / 升级 / 排错说明只在 `docs/install.md`（另有 5 份译文 `docs/install.{en,zh-Hant,ja,ko,pt-BR}.md`，六份一一对应）里维护；各语言 README 只留「快速开始」速查表 + 一个指向安装文档的链接，**不要再把安装细节写回 README**。产物名、端口、环境变量、安装脚本参数有改动时，六份一起改。

**README 语言落点：根 `README.md` 是英文**（GitHub 默认展示），简体中文在 `docs/README.zh-CN.md`，其余四份为 `docs/README.{zh-Hant,ja,ko,pt-BR}.md`。中文仍是文案源语言，改支持矩阵等内容时六份同步，别把中文写回根目录。

## 插件协议变更联动更新

凡是对三类插件（**提供商插件（Agent / 网页）**、**定时任务插件**、**用量采集插件**）的协议、清单字段（`pack.json` / `wasm.json` / `@agent2api-task-plugin`）、宿主能力（`requires` / `origins` / `allowed_roots` / `ctx`）、SDK 契约、体积/资源上限或第三方分发收录规则（`#agent2api-plugin` / 自定义插件源 `schemaVersion`）做了调整，**必须同步更新以下四处，不得只改代码不改文档与 Skill**：

1. **软件内置「Agent2API插件制作」Skill**：同步更新 `desktop-tauri/src-tauri/server/src/server/core/tool_services/plugin_builder_assets/` 下的 `SKILL.md` 及对应 `references/{provider,task,collector}-plugin.md`，并递增 `plugin_builder_skill.rs` 中的 `PLUGIN_BUILDER_SKILL_VERSION`，方便用户在「MCP & Skills」中一键更新覆盖旧版 Skill。
2. **主项目 `docs/` 开发文档**：同步更新 `docs/plugin-development.md` 及对应类型的 `docs/{provider,task,collector}-plugins.md`。
3. **对应插件仓库 `docs/` 开发文档**：同步更新 `plugin/Agent2Providers/docs/`、`plugin/Agent2WebProviders/docs/`、`plugin/Agent2TaskPlugins/docs/`、`plugin/Agent2LocalCollectors/docs/` 下受影响的中英文文档。
4. **官网开发文档页（`Agent2API-Website`）**：同步更新 `/plugin-docs` 页面（`src/site/plugin-docs-content.ts` 模板与 `src/i18n/plugin-docs/` 六语内容）。

**必须写明变更内容与迁移影响**：每次协议调整，都要在对应文档与 Skill 中明确记录「**变更了什么**、**从哪个版本起生效**、**是否兼容旧插件以及旧插件需要如何修改**」，并在提交/发布说明中体现，避免第三方开发者继续按旧协议开发或已有插件无提示失效。

## 原型图必须使用项目组件库

制作界面原型图时，**必须直接使用本项目私有组件库 `@ui`（`desktop-tauri/ui-kit/src`）与既有样式令牌**（`desktop-tauri/ui-kit/styles/globals.css`、`aliases.css`、`shell.css` 及目标页面 CSS），严禁手写脱离项目风格的静态 HTML/CSS 另起炉灶或引入其他第三方组件库。

- **源码与产物落点**：原型源码放在 `desktop-tauri/ui-islands/prototype/`（不参与正式发版构建，不得混入 `desktop-tauri/ui/islands/`），通过独立构建脚本打包成单文件可离线打开的 HTML 预览稿输出至 `prototypes/<名称>-preview.html`（参考 `routing-priority-build.mjs`）。
- **保持真实软件一致性**：1:1 沿用目标页面的真实侧栏、画布结构和深浅色主题切换，图标优先复用 `desktop-tauri/ui/icons.js`；使用 `Select` 时需为 `SelectValue` 显式传入当前选项的展示文案。
- **纯前端隔离运行**：原型只使用模拟数据演示交互流程，不得连接或修改真实账号、数据库与生产配置。
