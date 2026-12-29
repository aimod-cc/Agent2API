<!--
提交前请先阅读仓库内的提 PR 指南：.agents/skills/pr-guide/SKILL.md
Before opening a PR, please read .agents/skills/pr-guide/SKILL.md.
注意：目标分支（base）必须选 beta；新功能或架构改动须先在 Issues 中讨论确认。
-->

## 改动说明 / Summary

<!-- 请简明描述本次改动解决了什么问题、核心思路是什么，以及影响了哪些模块 -->

## 关联 Issue / Related Issue

<!-- 修小 Bug 如无对应 Issue 可写“无”；新功能或架构调整必须先关联已确认的 Issue -->
- Related / Fixes: #

## 验证情况 / Verification

<!-- 请如实列出本地实际运行的编译、单元测试、界面或冒烟验证命令及结果，不要省略失败项 -->
- [ ] 后端测试编译通过（`cargo test --manifest-path desktop-tauri/src-tauri/Cargo.toml -p agent2api-server --no-run`）
- [ ] 已运行本次改动涉及模块的单元测试（含正常与边界/异常用例）
- [ ] 如涉及前端 / 移动端 / 多语言源码，已同步重建入库前端产物（`desktop-tauri/ui/`）
- [ ] 如涉及本地运行网关验证，已使用独立临时目录与端口隔离

验证说明：

## 提交前自查 / Pre-Submission Checklist

- [ ] 本 PR 目标分支（base）为 **`beta`**（非 `main`）
- [ ] 本 PR 只聚焦单一明确目标，未夹带无关改动，且**未修改任何版本号或发版流程**
- [ ] 改动属于主程序职责，未将单个提供商的专属文案或业务特判硬编码进主程序通用层
- [ ] 如新增配置项、策略或规则，已补齐后端校验、上下游消费方（含权限/预演/快照）以及对应前端界面与兼容处理，无半成品或保存死锁风险
- [ ] Commit 记录中不包含 AI 的 `Co-Authored-By` trailer
- [ ] 我已亲自审阅全部 diff 并对本次提交负责（如正文由 AI 生成或代笔，已在末尾单独一行附注固定落款）
