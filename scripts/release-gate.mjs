#!/usr/bin/env node
/**
 * 主程序发版前质量门禁（由 .github/workflows/build.yml 调用）。
 *
 * 相比旧版只认 `head_sha == TARGET_SHA` 的死板检查，本脚本在严格不降低测试覆盖的前提下，
 * 支持「安全复用祖先提交的通过结果」：
 *   1. 若 TARGET_SHA 本身已有对应工作流的 success 记录，立即放行；
 *   2. 若 TARGET_SHA 本身已有对应工作流的非成功终态（failure / timed_out 等），立即拦截，绝不绕过；
 *   3. 否则检查 main / beta 上最近通过该工作流的祖先提交：
 *      - 对 rust-tests.yml：只有当祖先提交到 TARGET_SHA 之间完全未改动 Rust 代码、构建脚本、
 *        内置静态嵌入资源，且 Cargo.toml / Cargo.lock / tauri.conf.json / package.json 中
 *        仅修改了版本号字段时，才允许直接复用；
 *      - 对 frontend-artifacts.yml：只有当两者之间完全未改动任何前端源码、多语言、手机端
 *        或入库前端产物文件时，才允许直接复用；
 *   4. 不满足复用条件时，继续等待 TARGET_SHA 上的工作流完成（最长 40 分钟）。
 *
 * 用法：
 *   node scripts/release-gate.mjs --repo aimod-cc/Agent2API --sha <40-hex-sha>
 *   node scripts/release-gate.mjs --self-test
 */
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

const REQUIRED_WORKFLOWS = ['frontend-artifacts.yml', 'rust-tests.yml']
const MAX_ATTEMPTS = 240
const TRIGGER_GRACE_ATTEMPTS = 9
const POLL_INTERVAL_MS = 10_000
const MAX_COMPARE_COMMITS = 50
const MAX_COMPARE_FILES = 299

const VERSION_ONLY_MANIFESTS = new Set([
  'package.json',
  'desktop-tauri/src-tauri/Cargo.toml',
  'desktop-tauri/src-tauri/server/Cargo.toml',
  'desktop-tauri/src-tauri/tauri.conf.json',
  'desktop-tauri/src-tauri/Cargo.lock',
])

const RUST_SENSITIVE_PREFIXES = [
  'desktop-tauri/src-tauri/',
  'desktop-tauri/ui/css/',
  'desktop-tauri/ui/islands/',
  'desktop-tauri/ui/assets/providers/',
]

const RUST_SENSITIVE_FILES = new Set([
  'scripts/cargo-test.mjs',
  '.github/workflows/rust-tests.yml',
])

const FRONTEND_SENSITIVE_PREFIXES = [
  'desktop-tauri/ui/',
  'desktop-tauri/ui-islands/',
  'desktop-tauri/ui-kit/',
  'desktop-tauri/mobile/',
  'desktop-tauri/i18n/',
]

const FRONTEND_SENSITIVE_FILES = new Set([
  '.github/workflows/frontend-artifacts.yml',
])

export function isVersionOnlyPatch(filename, patch) {
  if (!patch || typeof patch !== 'string') return false
  const isJson = filename.endsWith('.json')
  const lineRe = isJson
    ? /^\s*"version"\s*:\s*"[^"]+"\s*,?\s*$/
    : /^\s*version\s*=\s*"[^"]+"\s*$/

  let changedLines = 0
  for (const rawLine of patch.split(/\r?\n/)) {
    if (rawLine.startsWith('+++') || rawLine.startsWith('---') || rawLine.startsWith('@@')) {
      continue
    }
    if (rawLine.startsWith('+') || rawLine.startsWith('-')) {
      changedLines += 1
      const body = rawLine.slice(1)
      if (!lineRe.test(body)) return false
    }
  }
  return changedLines > 0
}

export function isFileSafeForWorkflowReuse(workflow, file) {
  const filename = String(file?.filename || '')
  if (!filename) return false

  if (workflow === 'rust-tests.yml') {
    if (VERSION_ONLY_MANIFESTS.has(filename)) {
      return file.status === 'modified' && isVersionOnlyPatch(filename, file.patch)
    }
    if (RUST_SENSITIVE_FILES.has(filename)) return false
    if (RUST_SENSITIVE_PREFIXES.some(prefix => filename.startsWith(prefix))) return false
    return true
  }

  if (workflow === 'frontend-artifacts.yml') {
    if (FRONTEND_SENSITIVE_FILES.has(filename)) return false
    if (FRONTEND_SENSITIVE_PREFIXES.some(prefix => filename.startsWith(prefix))) return false
    return true
  }

  return false
}

export function isCompareSafeForReuse(workflow, compare) {
  if (!compare || !['ahead', 'identical'].includes(compare.status)) return false
  if (typeof compare.total_commits === 'number' && compare.total_commits > MAX_COMPARE_COMMITS) {
    return false
  }
  const files = Array.isArray(compare.files) ? compare.files : null
  if (!files || files.length > MAX_COMPARE_FILES) return false
  return files.every(file => isFileSafeForWorkflowReuse(workflow, file))
}

function ghApiJson(endpoint) {
  const stdout = execFileSync('gh', ['api', endpoint], {
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  return JSON.parse(stdout)
}

function findSafeReusableAncestor(repo, workflow, targetSha, compareCache) {
  const data = ghApiJson(`repos/${repo}/actions/workflows/${workflow}/runs?status=success&per_page=25`)
  const runs = Array.isArray(data?.workflow_runs) ? data.workflow_runs : []
  const seenShas = new Set([targetSha])
  let checked = 0

  for (const run of runs) {
    if (checked >= 10) break
    if (run.status !== 'completed' || run.conclusion !== 'success') continue
    if (!['main', 'beta'].includes(run.head_branch)) continue
    const candidateSha = run.head_sha
    if (!candidateSha || seenShas.has(candidateSha)) continue
    seenShas.add(candidateSha)
    checked += 1

    let compare = compareCache.get(candidateSha)
    if (!compare) {
      try {
        compare = ghApiJson(`repos/${repo}/compare/${candidateSha}...${targetSha}`)
      } catch {
        continue
      }
      compareCache.set(candidateSha, compare)
    }

    if (isCompareSafeForReuse(workflow, compare)) {
      const files = (compare.files || []).map(f => f.filename)
      return {
        sha: candidateSha,
        url: run.html_url,
        branch: run.head_branch,
        files,
      }
    }
  }
  return null
}

function sleep(ms) {
  return new Promise(resolve => setTimeout(resolve, ms))
}

async function runGate(repo, targetSha) {
  console.log(`→ 检查提交 ${targetSha} 的前置质量门禁（${REQUIRED_WORKFLOWS.join(' ')}）…`)
  const compareCache = new Map()
  const reusedCache = new Map()

  for (let attempt = 1; attempt <= MAX_ATTEMPTS; attempt += 1) {
    let allPassed = true
    const waitReasons = []

    for (const wf of REQUIRED_WORKFLOWS) {
      const runsData = ghApiJson(`repos/${repo}/actions/workflows/${wf}/runs?head_sha=${targetSha}&per_page=20`)
      const runs = Array.isArray(runsData?.workflow_runs) ? runsData.workflow_runs : []

      // 1. 当前提交本身已通过
      const passed = runs
        .filter(r => r.status === 'completed' && r.conclusion === 'success')
        .sort((a, b) => a.run_number - b.run_number)
        .at(-1)
      if (passed) continue

      // 2. 当前提交本身已有非成功终态：若是真实失败/超时绝不绕过；仅 cancelled 允许回落查安全复用
      const active = runs
        .filter(r => r.status !== 'completed')
        .sort((a, b) => a.run_number - b.run_number)
        .at(-1)
      const latestDone = runs
        .filter(r => r.status === 'completed')
        .sort((a, b) => a.run_number - b.run_number)
        .at(-1)
      const hardFailed = latestDone && latestDone.conclusion !== 'cancelled'
      if (!active && hardFailed) {
        console.error(`::error::发版门禁拦截：工作流 ${wf} 在提交 ${targetSha} 上未通过（结果: ${latestDone.conclusion || 'unknown'}），已中止向构建仓库派发打包！详情: ${latestDone.html_url}`)
        process.exit(1)
      }

      // 3. 检查是否可安全复用最近一次在 main/beta 通过的祖先提交
      if (!reusedCache.has(wf)) {
        const reused = findSafeReusableAncestor(repo, wf, targetSha, compareCache)
        reusedCache.set(wf, reused)
        if (reused) {
          const summary = reused.files.length === 0
            ? '空提交（无文件变更）'
            : `仅变更 ${reused.files.length} 个无关或纯版本号文件：${reused.files.slice(0, 8).join(', ')}${reused.files.length > 8 ? ' …' : ''}`
          console.log(`✅ 复用 ${wf} 已通过的祖先提交 ${reused.sha.slice(0, 8)}（${reused.branch}，${summary}）：${reused.url}`)
        }
      }
      if (reusedCache.get(wf)) continue

      // 4. 无法复用：等待当前提交的工作流运行结束；若先前被取消则报错提示重跑
      if (active) {
        allPassed = false
        waitReasons.push(`${wf}(${active.status})`)
        continue
      }
      if (latestDone) {
        console.error(`::error::发版门禁拦截：工作流 ${wf} 在提交 ${targetSha} 上结果为 ${latestDone.conclusion || 'unknown'}，且无满足安全复用条件的祖先通过记录！详情: ${latestDone.html_url}`)
        process.exit(1)
      }

      if (attempt >= TRIGGER_GRACE_ATTEMPTS) {
        console.error(`::error::未找到提交 ${targetSha} 对应的工作流 ${wf} 运行记录，且无满足安全复用条件的祖先通过记录。请先将发布提交推送到 main 或 beta 分支以触发并通过 CI 校验，再推送版本标签。`)
        process.exit(1)
      }
      allPassed = false
      waitReasons.push(`${wf}(等待触发)`)
    }

    if (allPassed) {
      console.log(`✅ 提交 ${targetSha} 的前端产物一致性校验（frontend-artifacts）与后端单元测试（rust-tests）门禁全部满足，放行发版派发！`)
      return
    }

    console.log(`⏳ [${attempt}/${MAX_ATTEMPTS}] 等待前置测试完成: ${waitReasons.join(' ')}（10 秒后复查）…`)
    await sleep(POLL_INTERVAL_MS)
  }

  console.error(`::error::等待提交 ${targetSha} 的前置测试工作流超时（40 分钟），已中止发版派发。`)
  process.exit(1)
}

function runSelfTest() {
  // 1. 纯版本号修改 + 手机端重构 + 文档 + Docker 配置 -> 允许复用 rust-tests，但不允许复用 frontend-artifacts
  const releaseBumpCompare = {
    status: 'ahead',
    total_commits: 2,
    files: [
      {
        filename: 'package.json',
        status: 'modified',
        patch: '@@ -1,4 +1,4 @@\n {\n   "name": "agent2api",\n-  "version": "3.7.5",\n+  "version": "3.7.6",\n',
      },
      {
        filename: 'desktop-tauri/src-tauri/Cargo.toml',
        status: 'modified',
        patch: '@@ -1,4 +1,4 @@\n [package]\n name = "workbuddy-proxy-desktop"\n-version = "3.7.5"\n+version = "3.7.6"\n',
      },
      {
        filename: 'desktop-tauri/src-tauri/server/Cargo.toml',
        status: 'modified',
        patch: '@@ -1,4 +1,4 @@\n [package]\n name = "agent2api-server"\n-version = "3.7.5"\n+version = "3.7.6"\n',
      },
      {
        filename: 'desktop-tauri/src-tauri/tauri.conf.json',
        status: 'modified',
        patch: '@@ -3,3 +3,3 @@\n-  "version": "3.7.5",\n+  "version": "3.7.6",\n',
      },
      {
        filename: 'desktop-tauri/src-tauri/Cargo.lock',
        status: 'modified',
        patch: '@@ -10,3 +10,3 @@\n name = "agent2api-server"\n-version = "3.7.5"\n+version = "3.7.6"\n',
      },
      { filename: 'desktop-tauri/mobile/package.json', status: 'modified', patch: '' },
      { filename: 'desktop-tauri/ui/m/mobile.js', status: 'modified', patch: '' },
      { filename: 'desktop-tauri/ui/sw.js', status: 'modified', patch: '' },
      { filename: '.dockerignore', status: 'modified', patch: '' },
      { filename: 'Dockerfile', status: 'modified', patch: '' },
    ],
  }
  assert.equal(isCompareSafeForReuse('rust-tests.yml', releaseBumpCompare), true)
  assert.equal(isCompareSafeForReuse('frontend-artifacts.yml', releaseBumpCompare), false)

  // 2. 仅改 Dockerfile / .dockerignore + 空提交 -> 两边都允许复用
  const dockerOnlyCompare = {
    status: 'ahead',
    total_commits: 2,
    files: [
      { filename: '.dockerignore', status: 'modified', patch: '+!desktop-tauri/src-tauri/protocol' },
      { filename: 'Dockerfile', status: 'modified', patch: '+find protocol/src server/src' },
    ],
  }
  assert.equal(isCompareSafeForReuse('rust-tests.yml', dockerOnlyCompare), true)
  assert.equal(isCompareSafeForReuse('frontend-artifacts.yml', dockerOnlyCompare), true)

  // 3. 改了 Cargo.toml 里的依赖或编译配置 -> 禁止复用 rust-tests
  const cargoDepCompare = {
    status: 'ahead',
    total_commits: 1,
    files: [
      {
        filename: 'desktop-tauri/src-tauri/Cargo.toml',
        status: 'modified',
        patch: '@@ -240,2 +240,2 @@\n-lto = "thin"\n+lto = false\n',
      },
    ],
  }
  assert.equal(isCompareSafeForReuse('rust-tests.yml', cargoDepCompare), false)

  // 4. 改了任何 .rs 文件 -> 禁止复用 rust-tests
  const rsCompare = {
    status: 'ahead',
    total_commits: 1,
    files: [{ filename: 'desktop-tauri/src-tauri/server/src/lib.rs', status: 'modified', patch: '+// x' }],
  }
  assert.equal(isCompareSafeForReuse('rust-tests.yml', rsCompare), false)

  // 5. 改了编译期 include_str! 的 ui/islands/ui.js -> 禁止复用 rust-tests 和 frontend-artifacts
  const embeddedUiCompare = {
    status: 'ahead',
    total_commits: 1,
    files: [{ filename: 'desktop-tauri/ui/islands/ui.js', status: 'modified', patch: '' }],
  }
  assert.equal(isCompareSafeForReuse('rust-tests.yml', embeddedUiCompare), false)
  assert.equal(isCompareSafeForReuse('frontend-artifacts.yml', embeddedUiCompare), false)

  // 6. 非祖先提交（diverged / behind） -> 禁止复用
  assert.equal(isCompareSafeForReuse('rust-tests.yml', { status: 'diverged', total_commits: 1, files: [] }), false)
  console.log('✅ release-gate 自检用例全部通过')
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
if (isMain) {
  if (process.argv.includes('--self-test')) {
    runSelfTest()
    process.exit(0)
  }
  const args = process.argv.slice(2)
  const getArg = name => {
    const idx = args.indexOf(name)
    return idx >= 0 ? args[idx + 1] : ''
  }
  const repo = getArg('--repo') || process.env.GITHUB_REPOSITORY || ''
  const sha = getArg('--sha') || ''
  if (!repo || !/^[0-9a-f]{40}$/i.test(sha)) {
    console.error('用法：node scripts/release-gate.mjs --repo <owner/repo> --sha <40-hex-sha>')
    process.exit(1)
  }
  runGate(repo, sha).catch(err => {
    console.error(`::error::发版门禁执行异常：${err?.message || err}`)
    process.exit(1)
  })
}
