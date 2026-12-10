import { AsyncLocalStorage } from "node:async_hooks"
import fs from "node:fs"
import path from "node:path"
import { pathToFileURL } from "node:url"
import { getAuth, setAuth } from "./accounts.mjs"
import { scope } from "./fetch.mjs"
import { loopbackPorts } from "./login-policy.mjs"
import { rpc } from "./wire.mjs"
import { answer, contextOf, failure, levelOf, said, statusOf, watchFetch } from "./pi-protocol.mjs"

const CODING_AGENT = "@earendil-works/pi-coding-agent"
const PI_AI = "@earendil-works/pi-ai"
const OLD_SCOPE = "@mariozechner/pi-"
const LOGIN_WAIT = 10 * 60 * 1000
const JS_EXT = /\.[cm]?[jt]sx?$/i

const registeredPiSpecifiers = new Set()

function registerVirtualModules(entries) {
  if (typeof globalThis.Bun?.plugin !== "function") return
  const fresh = entries.filter(([spec]) => !registeredPiSpecifiers.has(spec))
  if (!fresh.length) return
  for (const [spec] of fresh) registeredPiSpecifiers.add(spec)
  globalThis.Bun.plugin({
    name: `agent2api-pi-runtime-${registeredPiSpecifiers.size}`,
    setup(build) {
      if (typeof build.module !== "function") return
      for (const [spec, mod] of fresh) {
        build.module(spec, () => ({ exports: mod, loader: "object" }))
      }
    },
  })
}

async function registerPiRuntimeModules(searchDirs, piMod, aiMod) {
  const entries = [
    [CODING_AGENT, piMod],
    [`${OLD_SCOPE}coding-agent`, piMod],
    [PI_AI, aiMod],
    [`${OLD_SCOPE}ai`, aiMod],
  ]
  const extras = [
    ["@earendil-works/pi-ai/oauth", "@mariozechner/pi-ai/oauth"],
    ["@earendil-works/pi-tui", "@mariozechner/pi-tui"],
    ["@earendil-works/pi-agent-core", "@mariozechner/pi-agent-core"],
    ["@sinclair/typebox", null],
  ]
  for (const [primary, legacy] of extras) {
    const resolved = resolveModule(primary, searchDirs)
    if (!resolved) continue
    try {
      const mod = await import(pathToFileURL(resolved).href)
      entries.push([primary, mod])
      if (legacy) entries.push([legacy, mod])
    } catch {}
  }
  registerVirtualModules(entries)
}

function readJSON(file) {
  try { return JSON.parse(fs.readFileSync(file, "utf8")) } catch { return undefined }
}

function hasExtensionScript(dir) {
  try {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (entry.isFile() && JS_EXT.test(entry.name)) return true
      if (entry.isDirectory() && !["node_modules", ".git"].includes(entry.name)) {
        const sub = path.join(dir, entry.name)
        for (const child of fs.readdirSync(sub, { withFileTypes: true })) {
          if (child.isFile() && JS_EXT.test(child.name)) return true
        }
      }
    }
  } catch {}
  return false
}

export function isPiPackage(directory, manifest) {
  if (manifest?.pi && typeof manifest.pi === "object") return true
  if (Array.isArray(manifest?.keywords) && manifest.keywords.includes("pi-package")) return true
  const deps = { ...(manifest?.peerDependencies ?? {}), ...(manifest?.dependencies ?? {}) }
  if (Object.keys(deps).some(name => name === CODING_AGENT || name === `${OLD_SCOPE}coding-agent`)) return true
  if (!manifest?.main && !manifest?.exports) {
    const extDir = path.join(directory, "extensions")
    const hasRootEntry = ["index.ts", "index.tsx", "index.js", "index.mjs", "index.cjs", "server.ts", "server.js"]
      .some(name => fs.existsSync(path.join(directory, name)))
    if (!hasRootEntry && hasExtensionScript(extDir)) return true
  }
  return false
}

function resolveModule(name, dirs) {
  if (typeof globalThis.Bun?.resolveSync !== "function") return null
  const candidates = [name]
  if (name.startsWith("@earendil-works/pi-")) candidates.push(OLD_SCOPE + name.slice("@earendil-works/pi-".length))
  for (const candidate of candidates) {
    for (const dir of dirs) {
      if (!dir) continue
      try { return globalThis.Bun.resolveSync(candidate, dir) } catch {}
    }
  }
  return null
}

function toPi(auth) {
  if (!auth || typeof auth !== "object") return undefined
  if (auth.type === "oauth") return { ...auth, type: "oauth" }
  if (auth.type === "api" && typeof auth.key === "string") {
    return { type: "api_key", key: auth.key, ...(auth.metadata?.env ? { env: auth.metadata.env } : {}) }
  }
  return undefined
}

function fromPi(credential, previous) {
  if (credential.type === "api_key") {
    return {
      type: "api",
      key: credential.key,
      ...(credential.env
        ? { metadata: { ...(previous?.metadata ?? {}), env: credential.env } }
        : previous?.metadata ? { metadata: previous.metadata } : {}),
    }
  }
  const { type: _type, ...rest } = credential
  return { type: "oauth", ...rest }
}

// ---- Pi 交互式 UI（ctx.ui / ctx.ui.custom）桥接到登录问答 ----

const asking = new AsyncLocalStorage()
const plain = new Proxy({}, {
  get: (_target, key) => (key === "then" ? undefined : (...args) => [...args].reverse().find(x => typeof x === "string") ?? ""),
})
const stripAnsi = text => String(text).replace(/\x1b\[[0-9;]*m/g, "").trim()

function controlOf(root) {
  const seen = []
  const original = Array.prototype[Symbol.iterator]
  Array.prototype[Symbol.iterator] = function () {
    for (let i = 0; i < this.length; i += 1) {
      const item = this[i]
      if (item && typeof item === "object" && typeof item.render === "function" && !seen.includes(item)) seen.push(item)
    }
    return original.call(this)
  }
  try { root?.render?.(100) } catch {} finally { Array.prototype[Symbol.iterator] = original }
  const at = seen.findIndex(item => (Array.isArray(item.items) && typeof item.onSelect === "function") || typeof item.onSubmit === "function")
  if (at < 0) return undefined
  const target = seen[at]
  const above = seen.slice(0, at)
    .filter(item => typeof item.text === "string")
    .map(item => stripAnsi(item.text))
    .filter(line => line && !/^[\s─━│┃┌┐└┘├┤┬┴┼╭╮╯╰═║-]*$/.test(line))
  return { [typeof target.onSelect === "function" ? "list" : "input"]: target, message: above.join("\n") }
}

async function shown(interaction, factory) {
  let result
  let over = false
  let finish
  const done = new Promise(resolve => { finish = resolve })
  const tui = new Proxy({ terminal: { columns: 100, rows: 40 } }, {
    get: (target, key) => (key in target ? target[key] : key === "then" ? undefined : () => {}),
  })
  const component = await factory(tui, plain, plain, value => {
    if (over) return
    over = true
    result = value
    finish()
  })
  try {
    while (!over) {
      await new Promise(resolve => setTimeout(resolve, 0))
      if (over) break
      const ctl = controlOf(component)
      if (!ctl) { await done; break }
      if (ctl.list) {
        const items = ctl.list.filteredItems ?? ctl.list.items
        const value = await interaction.prompt({
          type: "select",
          message: ctl.message,
          options: items.map(item => ({ id: String(item.value), label: item.label ?? String(item.value), description: item.description ?? "" })),
        })
        const picked = items.find(item => String(item.value) === String(value))
        if (picked) ctl.list.onSelect?.(picked)
        else ctl.list.onCancel?.()
      } else {
        const value = String((await interaction.prompt({ type: "text", message: ctl.message, placeholder: "" })) ?? "")
        ctl.input.setValue?.(value)
        ctl.input.onSubmit?.(value)
      }
    }
  } finally {
    component?.dispose?.()
  }
  return result
}

function uiOf(base) {
  const ask = question => asking.getStore().prompt(question)
  return {
    ...base,
    get theme() { return plain },
    async select(title, options) {
      if (!asking.getStore() || !options?.length) return undefined
      return ask({ type: "select", message: title, options: options.map(opt => ({ id: opt, label: opt })) })
    },
    async confirm(title, message) {
      if (!asking.getStore()) return false
      const answer = await ask({
        type: "select",
        message: [title, message].filter(Boolean).join("\n"),
        options: [{ id: "yes", label: "Yes" }, { id: "no", label: "No" }],
      })
      return answer === "yes"
    },
    async input(title, placeholder) {
      if (!asking.getStore()) return undefined
      return ask({ type: "text", message: title, placeholder: placeholder ?? "" })
    },
    async editor(title, prefill) {
      if (!asking.getStore()) return undefined
      return ask({ type: "text", message: title, placeholder: prefill ?? "" })
    },
    notify(message) { asking.getStore()?.notify({ type: "info", message: String(message) }) },
    async custom(factory) {
      const store = asking.getStore()
      return store ? shown(store, factory) : undefined
    },
  }
}

// ---- Pi OAuth 登录桥接（复用统一回环端口识别与问答） ----

function startPiOAuth(oauth) {
  const ctl = new AbortController()
  const timer = setTimeout(() => ctl.abort(new Error("the sign-in timed out")), LOGIN_WAIT)
  const run = { ctl, n: 0, asked: null, url: null, shown: [], waiters: [], result: null, done: false }
  const wake = () => { for (const resolve of run.waiters.splice(0)) resolve() }
  run.next = () => new Promise(resolve => {
    run.waiters.push(resolve)
    if (run.asked || run.url || run.done) wake()
  })
  const interaction = {
    signal: ctl.signal,
    prompt(question) {
      return new Promise((resolve, reject) => {
        run.asked = { q: question, ok: resolve, key: "pi" + run.n++ }
        ctl.signal.addEventListener("abort", () => reject(ctl.signal.reason ?? new Error("Login cancelled")), { once: true })
        wake()
      })
    },
    notify(event) {
      if (event?.type === "auth_url" && event.url) run.url ??= { url: event.url, instructions: event.instructions ?? "" }
      else if (event?.type === "device_code") {
        run.url ??= {
          url: event.verificationUriComplete ?? event.verificationUri ?? event.verificationUrl ?? "",
          instructions: `Enter the code ${event.userCode}`,
        }
      } else if (event?.type === "info" && event.message) run.shown.push(String(event.message))
      wake()
    },
    onPrompt(question) { return interaction.prompt(question) },
    onAuth(info) { interaction.notify({ type: "auth_url", url: info?.url, instructions: info?.instructions }) },
    onProgress(message) { interaction.notify({ type: "info", message }) },
  }
  const loginFn = typeof oauth.login === "function" ? oauth.login : oauth.authorize
  run.promise = Promise.resolve()
    .then(() => asking.run(interaction, () => loginFn.call(oauth, interaction)))
    .then(
      credential => { run.result = { ...credential, type: "success" } },
      error => { run.result = { type: "failed", error: String(error?.message ?? error) } },
    )
    .finally(() => {
      clearTimeout(timer)
      run.done = true
      wake()
    })
  return run
}

function promptOf(run) {
  const { q, key } = run.asked
  const select = q.type === "select" && Array.isArray(q.options) && q.options.length
  return {
    type: select ? "select" : "text",
    key,
    message: q.message ?? "",
    placeholder: q.placeholder ?? "",
    options: select
      ? q.options.map(opt => (typeof opt === "string"
        ? { label: opt, value: opt, hint: "" }
        : { label: opt.label ?? String(opt.id ?? opt.value), value: String(opt.id ?? opt.value ?? opt.label), hint: opt.hint ?? opt.description ?? "" }))
      : undefined,
  }
}

function buildOAuthMethod(oauth, providerName, id, runs, index) {
  const method = {
    type: "oauth",
    label: oauth.loginLabel ?? `Sign in with ${oauth.name ?? providerName ?? id}`,
  }
  method.ask = async (inputs = {}) => {
    let run = runs.get(index)
    const answered = Boolean(run?.asked && run.asked.key in inputs)
    if (!run || run.done || (!answered && !Object.keys(inputs).length)) {
      run?.ctl.abort(new Error("Login cancelled"))
      run = startPiOAuth(oauth)
      runs.set(index, run)
    }
    if (answered) {
      const { ok, key } = run.asked
      run.asked = null
      ok(String(inputs[key] ?? ""))
    }
    await run.next()
    return run.asked && !run.url ? promptOf(run) : null
  }
  method.authorize = async () => {
    let run = runs.get(index)
    if (!run || (run.done && run.result?.type !== "success" && !run.url)) {
      run = startPiOAuth(oauth)
      runs.set(index, run)
    }
    while (!run.url && !run.done) {
      if (run.asked) {
        const { ok } = run.asked
        run.asked = null
        ok("")
      }
      await run.next()
    }
    if (run.done && run.result?.type !== "success" && !run.url) {
      runs.delete(index)
      throw new Error(run.result?.error ?? "the sign-in failed")
    }
    const url = run.url?.url ?? ""
    await Promise.race([run.next(), new Promise(resolve => setTimeout(resolve, 300))])
    const code = Boolean(url && !loopbackPorts(url).length && run.asked && !run.done)
    const instructions = [run.url?.instructions, ...run.shown].filter(Boolean).join("\n")
    return {
      url,
      instructions: code && !instructions ? run.asked.q.message ?? "" : instructions,
      method: code ? "code" : "auto",
      callback: async pasted => {
        runs.delete(index)
        if (pasted && run.asked) {
          const { ok } = run.asked
          run.asked = null
          ok(String(pasted))
        }
        await run.promise
        return run.result
      },
    }
  }
  return method
}

// ---- 离线/轻量 Pi 扩展直连加载（仅调用 pi.registerProvider 时无需下载完整 pi-coding-agent） ----

function mapPiApiToNpm(api) {
  const raw = String(api || "").toLowerCase()
  if (raw.includes("anthropic")) return "@ai-sdk/anthropic"
  if (raw.includes("google") || raw.includes("gemini")) return "@ai-sdk/google"
  if (raw.includes("responses")) return "@ai-sdk/openai"
  return "@ai-sdk/openai-compatible"
}

function collectExtensionFiles(root, manifest) {
  const files = []
  const addPath = rel => {
    if (typeof rel !== "string") return
    const clean = rel.trim()
    if (!clean || clean.startsWith("!")) return
    const full = path.resolve(root, clean)
    const relativePath = path.relative(root, full)
    if (path.isAbsolute(relativePath) || relativePath === ".." || relativePath.startsWith(".." + path.sep)) return
    const stat = fs.statSync(full, { throwIfNoEntry: false })
    if (!stat) return
    if (stat.isFile() && JS_EXT.test(full)) {
      if (!files.includes(full)) files.push(full)
    } else if (stat.isDirectory()) {
      for (const item of fs.readdirSync(full, { withFileTypes: true })) {
        if (item.isFile() && JS_EXT.test(item.name)) {
          const child = path.join(full, item.name)
          if (!files.includes(child)) files.push(child)
        } else if (item.isDirectory() && !["node_modules", ".git"].includes(item.name)) {
          const idx = ["index.ts", "index.tsx", "index.js", "index.mjs", "index.cjs"]
            .map(name => path.join(full, item.name, name))
            .find(candidate => fs.existsSync(candidate))
          if (idx && !files.includes(idx)) files.push(idx)
        }
      }
    }
  }
  if (Array.isArray(manifest?.pi?.extensions)) {
    for (const item of manifest.pi.extensions) addPath(item)
  }
  if (!files.length) addPath("extensions")
  if (!files.length && typeof manifest?.main === "string") addPath(manifest.main)
  return files
}

async function loadPiDirect(root, manifest, configuration) {
  const files = collectExtensionFiles(root, manifest)
  if (!files.length) throw new Error("Pi 扩展包缺少可加载的扩展文件")
  const registered = new Map()
  const miniPi = {
    registerProvider(name, config) {
      if (typeof name === "string" && name.trim() && config && typeof config === "object") {
        registered.set(name.trim(), config)
      }
    },
    unregisterProvider(name) { registered.delete(name) },
    registerTool() {},
    registerCommand() {},
    registerShortcut() {},
    registerFlag() {},
    on() {},
  }
  for (const file of files) {
    const mod = await import(pathToFileURL(file).href)
    const entryFn = typeof mod.default === "function" ? mod.default : Object.values(mod).find(v => typeof v === "function")
    if (typeof entryFn === "function") await entryFn(miniPi)
  }
  const loaded = []
  for (const [id, config] of registered) {
    const runs = new Map()
    const baseUrl = typeof config.baseUrl === "string" ? config.baseUrl.trim() : ""
    const npm = mapPiApiToNpm(config.api)
    const models = Object.fromEntries((config.models ?? []).filter(m => typeof m?.id === "string").map(m => [
      m.id,
      {
        id: m.id,
        providerID: id,
        name: m.name ?? m.id,
        api: { id: m.id, url: m.baseUrl || baseUrl, npm: mapPiApiToNpm(m.api || config.api) },
        headers: { ...(config.headers ?? {}), ...(m.headers ?? {}) },
        limit: { context: m.contextWindow ?? 0, output: m.maxTokens ?? 0 },
        cost: m.cost,
        capabilities: {
          temperature: true,
          reasoning: Boolean(m.reasoning),
          attachment: Array.isArray(m.input) && m.input.includes("image"),
          toolcall: true,
          input: { text: true, image: Array.isArray(m.input) && m.input.includes("image") },
          output: { text: true, image: false },
        },
        variants: m.reasoning ? { low: { effort: "low" }, medium: { effort: "medium" }, high: { effort: "high" } } : {},
      },
    ]))
    const methods = () => {
      const out = []
      if (config.oauth && (typeof config.oauth.login === "function" || typeof config.oauth.authorize === "function")) {
        out.push(buildOAuthMethod(config.oauth, config.name, id, runs, out.length))
      }
      if (!config.oauth || config.apiKey !== false) out.push({ type: "api", label: "API Key" })
      return out
    }
    const hooks = {
      __agent2apiFormat: "pi",
      auth: {
        provider: id,
        get methods() { return methods() },
        async loader(readAuth) {
          const auth = await readAuth()
          return {
            ...(baseUrl ? { baseURL: baseUrl } : {}),
            ...(config.headers ? { headers: { ...config.headers } } : {}),
            ...(auth?.type === "api" && auth.key ? { apiKey: auth.key }
              : auth?.type === "oauth" && auth.access ? { apiKey: auth.access }
                : typeof config.apiKey === "string" ? { apiKey: config.apiKey } : {}),
          }
        },
        ...(typeof config.oauth?.refresh === "function" ? {
          async refresh(stored) {
            const { type: _t, ...rest } = await config.oauth.refresh({ ...stored, type: "oauth" })
            return rest
          },
        } : {}),
      },
      provider: {
        id,
        name: config.name || id,
        npm,
        api: baseUrl,
        async models() { return structuredClone(models) },
      },
      config(cfg) {
        cfg.provider ??= {}
        cfg.provider[id] ??= {}
        cfg.provider[id].name ??= config.name || id
        cfg.provider[id].npm ??= npm
        if (baseUrl) cfg.provider[id].api ??= baseUrl
        if (Object.keys(models).length) cfg.provider[id].models = { ...(cfg.provider[id].models ?? {}), ...models }
      },
    }
    hooks.config(configuration)
    loaded.push(hooks)
  }
  return loaded
}

// ---- 完整 Pi Coding Agent 运行时加载 ----

function bindExtensionRunner(pi, loadedExt, mr, cwd, spec, registeredIds) {
  const flush = () => {
    for (const item of loadedExt.runtime?.pendingProviderRegistrations ?? []) {
      registeredIds.add(item.name)
      mr.registerProvider(item.name, item.config)
    }
    for (const item of loadedExt.runtime?.pendingNativeProviderRegistrations ?? []) {
      if (item.provider?.id) registeredIds.add(item.provider.id)
      mr.registerNativeProvider(item.provider)
    }
    return null
  }
  if (!pi.ExtensionRunner || !pi.ModelRegistry || !pi.SessionManager?.inMemory || !loadedExt.runtime) return flush()
  const nothing = () => {}
  let runner
  try {
    runner = new pi.ExtensionRunner(
      loadedExt.extensions ?? [],
      loadedExt.runtime,
      cwd,
      pi.SessionManager.inMemory(cwd),
      new pi.ModelRegistry(mr),
    )
    runner.bindCore(
      {
        sendMessage: nothing, sendUserMessage: nothing, appendEntry: nothing,
        setSessionName: nothing, getSessionName: () => undefined, setLabel: nothing,
        getActiveTools: () => [], getAllTools: () => [], getSettings: () => ({}),
        setActiveTools: nothing, refreshTools: nothing, getCommands: () => [],
        setModel: async () => false, getThinkingLevel: () => "off", setThinkingLevel: nothing,
      },
      {
        getModel: () => undefined, getScopedModels: () => [], isIdle: () => true,
        isProjectTrusted: () => false, getSignal: () => undefined, abort: nothing,
        hasPendingMessages: () => false, shutdown: nothing, getContextUsage: () => undefined,
        compact: nothing, getSystemPrompt: () => "",
        executeTool: async () => { throw new Error("Agent2API does not execute Pi session tools") },
        getCallableTools: () => [],
      },
      {
        registerProvider: (name, config) => { registeredIds.add(name); return mr.registerProvider(name, config) },
        registerNativeProvider: provider => { if (provider?.id) registeredIds.add(provider.id); return mr.registerNativeProvider(provider) },
        unregisterProvider: name => { registeredIds.delete(name); return mr.unregisterProvider(name) },
        registerVirtualModel: def => mr.registerVirtualModel?.(def),
        unregisterVirtualModel: (provider, id) => mr.unregisterVirtualModel?.(provider, id),
      },
    )
  } catch (error) {
    console.warn(`${spec}: pi runner fallback: ${error?.message ?? error}`)
    return flush()
  }
  runner.onError(event => console.warn(`${spec}: ${event.event}: ${event.error}`))
  try { runner.setUIContext?.(uiOf(runner.getUIContext()), "rpc") } catch {}
  return runner
}

async function resolvePiEntries(pi, target, none) {
  if (!fs.statSync(target, { throwIfNoEntry: false })?.isDirectory() || !pi.DefaultPackageManager || !pi.SettingsManager?.inMemory) {
    return [target]
  }
  try {
    const pm = new pi.DefaultPackageManager({ cwd: none, agentDir: none, settingsManager: pi.SettingsManager.inMemory() })
    const resolved = await pm.resolveExtensionSources([target], { temporary: true })
    const files = (resolved?.extensions ?? []).filter(item => item.enabled).map(item => item.path)
    if (files.length) return files
  } catch {}
  return [target]
}

export async function loadPiPackage({ root, manifest, dataDir, piRuntimeDir, configuration, packageId }) {
  const searchDirs = [root, piRuntimeDir].filter(Boolean)
  const piEntry = resolveModule(CODING_AGENT, searchDirs)
  const aiEntry = piEntry ? resolveModule(PI_AI, [path.dirname(piEntry), ...searchDirs]) : null
  if (!piEntry || !aiEntry) {
    // 完整 Pi 底座不可用时，尝试以轻量直连模式加载仅调用 registerProvider 的扩展
    return loadPiDirect(root, manifest, configuration)
  }

  const home = path.join(dataDir || root, "pi-home")
  process.env.PI_CODING_AGENT_DIR = home
  fs.mkdirSync(home, { recursive: true })
  watchFetch()

  const pi = await import(pathToFileURL(piEntry).href)
  const ai = await import(pathToFileURL(aiEntry).href)
  await registerPiRuntimeModules([path.dirname(piEntry), ...searchDirs], pi, ai)
  const none = path.join(home, "none")
  const authFile = path.join(home, "auth.json")
  const chains = new Map()
  const runners = new Map()

  const mirrorAuth = (id, auth) => {
    const credential = toPi(auth)
    const file = readJSON(authFile) ?? {}
    if (credential) file[id] = credential
    else delete file[id]
    try {
      const tmp = `${authFile}.${process.pid}.tmp`
      fs.writeFileSync(tmp, JSON.stringify(file, null, 2), { mode: 0o600 })
      fs.renameSync(tmp, authFile)
    } catch {}
  }

  const credentials = {
    async read() {
      try { return toPi(await getAuth()) } catch { return undefined }
    },
    async list() {
      const current = scope.getStore()
      if (!current?.provider || !current?.account) return []
      try {
        const parsed = toPi(await getAuth())
        return parsed ? [{ providerId: current.originalProvider || current.provider, type: parsed.type }] : []
      } catch { return [] }
    },
    modify(id, fn) {
      const current = scope.getStore()
      const key = `${current?.provider || id}\n${current?.account || ""}`
      const prev = chains.get(key) ?? Promise.resolve()
      const next = prev.catch(() => {}).then(async () => {
        const was = await getAuth().catch(() => undefined)
        const updated = await fn(toPi(was))
        if (updated === undefined) return toPi(was)
        const stored = fromPi(updated, was)
        if (current?.provider) await setAuth(current.provider, stored)
        mirrorAuth(id, stored)
        return updated
      })
      chains.set(key, next)
      return next
    },
    async delete(id) {
      const current = scope.getStore()
      if (current?.provider && current?.account) {
        const was = await getAuth().catch(() => undefined)
        if (was) await setAuth(current.provider, { ...was, agent2apiAuthRemoved: true, agent2apiSignIn: "expired" })
      }
      mirrorAuth(id, undefined)
    },
  }

  const mr = await pi.ModelRuntime.create({ credentials, modelsPath: null, allowModelNetwork: false, refreshOnCreate: false })
  const entryFiles = await resolvePiEntries(pi, root, none)
  const loadedExt = await pi.discoverAndLoadExtensions(entryFiles, none, none, pi.createEventBus())
  const registeredIds = new Set([
    ...(loadedExt.runtime?.pendingProviderRegistrations ?? []).map(item => item.name),
    ...(loadedExt.runtime?.pendingNativeProviderRegistrations ?? []).map(item => item.provider.id),
  ])
  if (loadedExt.errors?.length && !loadedExt.extensions?.length) {
    throw new Error(loadedExt.errors.map(err => err.error).join("; "))
  }
  const runner = bindExtensionRunner(pi, loadedExt, mr, none, manifest.name || packageId, registeredIds)
  if (runner) {
    await runner.emit({ type: "session_start", reason: "startup" }).catch(() => {})
  }
  if (!registeredIds.size) throw new Error("Pi 扩展包未注册任何提供商")

  const mapPiModels = (id, list) => {
    const levels = model => {
      try { return ai.getSupportedThinkingLevels(model).filter(level => level !== "off") }
      catch { return model.reasoning ? ["low", "medium", "high"] : [] }
    }
    return Object.fromEntries(
      (list ?? []).filter(model => !model.type || model.type === "chat").map(model => [
        model.id,
        {
          id: model.id,
          providerID: id,
          name: model.name ?? model.id,
          api: { id: model.id, url: "", npm: "@ai-sdk/anthropic" },
          status: "active",
          headers: {},
          options: {},
          cost: {
            input: model.cost?.input ?? 0,
            output: model.cost?.output ?? 0,
            cache: { read: model.cost?.cacheRead ?? 0, write: model.cost?.cacheWrite ?? 0 },
          },
          limit: { context: model.contextWindow ?? 0, output: model.maxTokens ?? 0 },
          capabilities: {
            temperature: true,
            reasoning: Boolean(model.reasoning),
            attachment: (model.input ?? []).includes("image"),
            toolcall: true,
            input: { text: true, image: (model.input ?? []).includes("image"), audio: false, video: false, pdf: false },
            output: { text: true, image: false, audio: false, video: false, pdf: false },
            interleaved: false,
          },
          variants: model.reasoning ? Object.fromEntries(levels(model).map(level => [level, { effort: level }])) : {},
        },
      ]),
    )
  }

  const loaded = []
  for (const id of registeredIds) {
    if (runner) runners.set(id, runner)
    const prov = () => mr.getProvider(id)
    const runs = new Map()
    const methods = () => {
      const authDecl = prov()?.auth ?? {}
      const out = []
      if (authDecl.oauth) out.push(buildOAuthMethod(authDecl.oauth, prov()?.name, id, runs, out.length))
      if (authDecl.apiKey || !authDecl.oauth) out.push({ type: "api", label: "API Key" })
      return out
    }
    const piFetch = async (_url, init) => {
      let body
      try {
        body = JSON.parse(typeof init?.body === "string" ? init.body : new TextDecoder().decode(init?.body ?? new Uint8Array()))
      } catch {
        return failure(400, "pi's providers take Anthropic's Messages requests")
      }
      const model = mr.getModel(id, body.model)
      if (!model) return failure(404, `${prov()?.name ?? id} has no model ${body.model}`)
      let context
      try { context = await contextOf(body, model) } catch (error) { return failure(400, String(error?.message ?? error)) }
      let res
      const seen = {}
      const max = Number(body.max_tokens) > 0 ? Number(body.max_tokens) : undefined
      const opts = {
        signal: init?.signal,
        maxTokens: max && model.maxTokens > 0 ? Math.min(max, model.maxTokens) : max ?? (model.maxTokens || undefined),
        reasoning: levelOf(body, model, ai.clampThinkingLevel),
        ...(typeof body.temperature === "number" ? { temperature: body.temperature } : {}),
        ...(body.tool_choice?.type === "none" ? { toolChoice: "none" } : body.tools?.length ? { toolChoice: "auto" } : {}),
        onResponse: response => { res = response },
      }
      let events
      try {
        events = said.run(seen, () => mr.streamSimple(model, context, opts))
      } catch (error) {
        const msg = String(error?.message ?? error)
        return failure(statusOf(undefined, msg), msg)
      }
      return answer(events, { model: body.model, stream: body.stream !== false, res: () => res, seen })
    }
    const hooks = {
      __agent2apiFormat: "pi",
      auth: {
        provider: id,
        get methods() { return methods() },
        async loader() {
          return { apiKey: "pi", baseURL: "http://pi.agent2api/v1", fetch: (url, init) => piFetch(url, init) }
        },
        async refresh(stored) {
          const oauth = prov()?.auth?.oauth
          if (!oauth?.refresh) return undefined
          const { type: _t, ...rest } = await oauth.refresh({ ...stored, type: "oauth" })
          return rest
        },
      },
      provider: {
        id,
        name: prov()?.name || id,
        npm: "@ai-sdk/anthropic",
        async models(_given, { auth: stored }) {
          if (stored) mirrorAuth(id, stored)
          if (stored && runners.get(id)) {
            await runners.get(id).emit({ type: "session_start", reason: "new" }).catch(() => {})
          }
          if (stored && prov()?.refreshModels) {
            await mr.refresh({ providers: [id], allowNetwork: true }).catch(() => {})
          }
          let list = mr.getModels(id) ?? []
          if (stored) {
            try {
              const available = await mr.getAvailable(id)
              if (available?.length) list = available
            } catch {}
          }
          return mapPiModels(id, list)
        },
      },
      config(cfg) {
        cfg.provider ??= {}
        cfg.provider[id] ??= {}
        cfg.provider[id].name ??= prov()?.name ?? id
        cfg.provider[id].npm ??= "@ai-sdk/anthropic"
        const initial = mapPiModels(id, mr.getModels(id) ?? [])
        if (Object.keys(initial).length) cfg.provider[id].models = { ...(cfg.provider[id].models ?? {}), ...initial }
      },
    }
    hooks.config(configuration)
    loaded.push(hooks)
  }
  if (!loaded.length) throw new Error("Pi 扩展包未注册任何可用提供商")
  return loaded
}
