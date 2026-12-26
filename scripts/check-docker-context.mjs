#!/usr/bin/env node
/**
 * 校验 Dockerfile 中所有 COPY/ADD 宿主机源路径是否存在，且未被 .dockerignore 误排除；
 * 同时校验所有通过 COPY 引入的 Rust 源码目录都纳入了 touch 刷新 mtime 步骤，
 * 避免依赖桩缓存层导致源码改动被跳过。
 *
 * 用法：
 *   node scripts/check-docker-context.mjs
 *   node scripts/check-docker-context.mjs --self-test
 */
import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')

function normalizeRel(raw) {
  return raw
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\.\//, '')
    .replace(/^\/+/, '')
    .replace(/\/+$/, '')
}

function globToRegExp(pattern) {
  let out = '^'
  for (let i = 0; i < pattern.length; i += 1) {
    const ch = pattern[i]
    if (ch === '*') {
      if (pattern[i + 1] === '*') {
        if (pattern[i + 2] === '/') {
          out += '(?:.*/)?'
          i += 2
        } else {
          out += '.*'
          i += 1
        }
      } else {
        out += '[^/]*'
      }
    } else if (ch === '?') {
      out += '[^/]'
    } else if ('\\^$.|+()[]{}'.includes(ch)) {
      out += `\\${ch}`
    } else {
      out += ch
    }
  }
  out += '$'
  return new RegExp(out)
}

export function parseDockerignore(text) {
  const rules = []
  for (const rawLine of text.split(/\r?\n/)) {
    const trimmed = rawLine.trim()
    if (!trimmed || trimmed.startsWith('#')) continue
    const negated = trimmed.startsWith('!')
    const cleaned = normalizeRel(negated ? trimmed.slice(1) : trimmed)
    if (!cleaned) continue
    rules.push({
      raw: trimmed,
      negated,
      pattern: cleaned,
      exactRe: globToRegExp(cleaned),
      prefixRe: globToRegExp(`${cleaned}/**`),
    })
  }
  return rules
}

/**
 * 按 Docker / BuildKit 顺序规则判定某相对路径是否被 .dockerignore 排除。
 * 会逐级检查父目录状态，还原「父目录被通配符排除且子目录未显式 ! 放行」的真实行为。
 */
export function isIgnoredByDocker(relPath, rules) {
  const norm = normalizeRel(relPath)
  if (!norm) return false
  const parts = norm.split('/')
  let ignored = false

  for (let depth = 1; depth <= parts.length; depth += 1) {
    const prefix = parts.slice(0, depth).join('/')
    let prefixIgnored = ignored
    for (const rule of rules) {
      if (rule.exactRe.test(prefix) || rule.prefixRe.test(prefix)) {
        prefixIgnored = !rule.negated
      }
    }
    ignored = prefixIgnored
  }
  return ignored
}

function splitShellArgs(rest) {
  const tokens = []
  let current = ''
  let quote = ''
  for (let i = 0; i < rest.length; i += 1) {
    const ch = rest[i]
    if (quote) {
      if (ch === quote) quote = ''
      else current += ch
    } else if (ch === '"' || ch === "'") {
      quote = ch
    } else if (/\s/.test(ch)) {
      if (current) {
        tokens.push(current)
        current = ''
      }
    } else {
      current += ch
    }
  }
  if (current) tokens.push(current)
  return tokens
}

export function parseDockerfileCopySources(dockerfileText) {
  const logicalLines = []
  let buffer = ''
  for (const rawLine of dockerfileText.split(/\r?\n/)) {
    const trimmedEnd = rawLine.replace(/\r$/, '')
    const stripped = trimmedEnd.trim()
    if (!buffer && (!stripped || stripped.startsWith('#'))) continue
    if (trimmedEnd.endsWith('\\')) {
      buffer += `${trimmedEnd.slice(0, -1)} `
    } else {
      buffer += trimmedEnd
      logicalLines.push(buffer.trim())
      buffer = ''
    }
  }
  if (buffer.trim()) logicalLines.push(buffer.trim())

  const sources = []
  for (const line of logicalLines) {
    const match = /^(COPY|ADD)\s+(.+)$/i.exec(line)
    if (!match) continue
    let rest = match[2].trim()
    let fromStage = false
    while (rest.startsWith('--')) {
      const flagMatch = /^(--[^\s]+)\s+(.+)$/.exec(rest)
      if (!flagMatch) break
      if (flagMatch[1].toLowerCase().startsWith('--from=')) fromStage = true
      rest = flagMatch[2].trim()
    }
    if (fromStage) continue

    let args
    if (rest.startsWith('[')) {
      args = JSON.parse(rest)
    } else {
      args = splitShellArgs(rest)
    }
    if (args.length < 2) continue
    const dest = args[args.length - 1]
    for (const src of args.slice(0, -1)) {
      if (/^https?:\/\//i.test(src)) continue
      sources.push({ src: normalizeRel(src), dest: normalizeRel(dest), line })
    }
  }
  return { sources, logicalLines }
}

export function validateDockerContext(rootDir = ROOT) {
  const dockerfilePath = path.join(rootDir, 'Dockerfile')
  const dockerignorePath = path.join(rootDir, '.dockerignore')
  const dockerfileText = readFileSync(dockerfilePath, 'utf8')
  const dockerignoreText = existsSync(dockerignorePath)
    ? readFileSync(dockerignorePath, 'utf8')
    : ''

  const rules = parseDockerignore(dockerignoreText)
  const { sources, logicalLines } = parseDockerfileCopySources(dockerfileText)
  const errors = []

  for (const item of sources) {
    if (!item.src || item.src.includes('*') || item.src.includes('?')) continue
    const absPath = path.join(rootDir, item.src)
    if (!existsSync(absPath)) {
      errors.push(`Dockerfile COPY 源路径不存在：${item.src}`)
      continue
    }
    if (isIgnoredByDocker(item.src, rules)) {
      errors.push(`Dockerfile COPY 源路径被 .dockerignore 排除：${item.src}（请在 .dockerignore 中补充 !${item.src} 或其父目录放行）`)
    }
  }

  // 校验所有 COPY 进 src-tauri/<crate>/src 的源码目录都被 touch 刷新 mtime，防止命中旧桩层
  const copiedRustSrcDirs = sources
    .filter(item => /^src-tauri\/[^/]+\/src$/.test(item.dest))
    .map(item => item.dest.replace(/^src-tauri\//, ''))
  const touchLine = logicalLines.find(line =>
    /^RUN\s+/i.test(line) && line.includes('find ') && line.includes('touch')
  ) || ''
  for (const relSrcDir of copiedRustSrcDirs) {
    if (!touchLine.includes(relSrcDir)) {
      errors.push(`Dockerfile 源码 mtime 刷新步骤遗漏目录：${relSrcDir}（需加入 find ... -exec touch {} +）`)
    }
  }

  return { sources, errors }
}

function runSelfTest() {
  const ignoreWithoutProtocol = parseDockerignore(`
desktop-tauri/src-tauri/*
!desktop-tauri/src-tauri/Cargo.toml
!desktop-tauri/src-tauri/Cargo.lock
!desktop-tauri/src-tauri/.cargo
!desktop-tauri/src-tauri/.cargo/config.toml
!desktop-tauri/src-tauri/server
`)
  assert.equal(isIgnoredByDocker('desktop-tauri/src-tauri/protocol/src', ignoreWithoutProtocol), true)
  assert.equal(isIgnoredByDocker('desktop-tauri/src-tauri/protocol/Cargo.toml', ignoreWithoutProtocol), true)
  assert.equal(isIgnoredByDocker('desktop-tauri/src-tauri/server/src', ignoreWithoutProtocol), false)
  assert.equal(isIgnoredByDocker('desktop-tauri/src-tauri/Cargo.toml', ignoreWithoutProtocol), false)

  const ignoreWithProtocol = parseDockerignore(`
desktop-tauri/src-tauri/*
!desktop-tauri/src-tauri/protocol
!desktop-tauri/src-tauri/server
`)
  assert.equal(isIgnoredByDocker('desktop-tauri/src-tauri/protocol/src', ignoreWithProtocol), false)
  assert.equal(isIgnoredByDocker('desktop-tauri/src-tauri/protocol/Cargo.toml', ignoreWithProtocol), false)
  assert.equal(isIgnoredByDocker('desktop-tauri/src-tauri/src', ignoreWithProtocol), true)
  console.log('✅ check-docker-context 自检用例全部通过')
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
if (isMain) {
  if (process.argv.includes('--self-test')) {
    runSelfTest()
  }
  const { sources, errors } = validateDockerContext(ROOT)
  if (errors.length > 0) {
    for (const err of errors) console.error(`❌ ${err}`)
    process.exit(1)
  }
  console.log(`✅ 容器构建上下文校验通过（已核对 ${sources.length} 处 Dockerfile COPY 路径与 .dockerignore 规则）`)
}
