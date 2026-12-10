import { mkdir, readFile, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { getAuth } from "./accounts.mjs"
import { scope } from "./fetch.mjs"
import { rpc } from "./wire.mjs"
import { safeMessage } from "./diagnostics.mjs"

let fallbackPluginRegistered = false

/**
 * 为未预装 `@opencode/plugin` 的本地或精简 OpenCode v2 插件提供最小兼容导出。
 * 若插件包自身已安装真实的 `@opencode/plugin`，优先加载包内版本，不抢占解析。
 */
export function ensureOpenCodeV2Resolver() {
  if (fallbackPluginRegistered || typeof globalThis.Bun?.plugin !== "function") return
  fallbackPluginRegistered = true
  const Plugin = { define(definition) { return definition } }
  const definePlugin = definition => definition
  const exportsObj = { Plugin, definePlugin, default: { Plugin, definePlugin } }
  globalThis.Bun.plugin({
    name: "agent2api-opencode-v2-fallback",
    setup(build) {
      if (typeof build.module === "function") {
        build.module("@opencode/plugin", () => ({ exports: exportsObj, loader: "object" }))
      }
    },
  })
}

export function isV2Definition(value) {
  return Boolean(value && typeof value === "object" && typeof value.id === "string" && value.id.trim() && typeof value.setup === "function")
}

export function extractV2Definitions(module) {
  const found = []
  const seen = new Set()
  const add = item => {
    if (!isV2Definition(item) || seen.has(item)) return
    seen.add(item)
    found.push(item)
  }
  add(module?.default)
  for (const value of Object.values(module ?? {})) add(value)
  return found
}

export function mapV2Package(pkg) {
  const raw = typeof pkg === "string" ? pkg.trim().toLowerCase() : ""
  if (!raw) return "@ai-sdk/openai-compatible"
  if (raw.startsWith("@ai-sdk/")) return pkg.trim()
  if (raw.includes("anthropic")) return "@ai-sdk/anthropic"
  if (raw.includes("google") || raw.includes("gemini")) return "@ai-sdk/google"
  if (raw.includes("openai-compatible")) return "@ai-sdk/openai-compatible"
  if (raw.includes("openai")) return "@ai-sdk/openai"
  return "@ai-sdk/openai-compatible"
}

function normalizeV2Variants(raw) {
  if (!raw) return {}
  if (Array.isArray(raw)) {
    const out = {}
    for (const item of raw) {
      const id = typeof item?.id === "string" ? item.id.trim() : ""
      if (!id) continue
      out[id] = {
        ...(item.settings && typeof item.settings === "object" ? item.settings : {}),
        ...(item.body && typeof item.body === "object" ? item.body : {}),
      }
    }
    return out
  }
  return typeof raw === "object" ? raw : {}
}

function normalizeV2Model(providerID, raw, providerBaseURL, providerPkg) {
  const id = typeof raw?.id === "string" ? raw.id.trim() : ""
  if (!id) return null
  const settings = raw.settings && typeof raw.settings === "object" ? raw.settings : {}
  const baseURL = typeof settings.baseURL === "string" && settings.baseURL.trim()
    ? settings.baseURL.trim()
    : typeof raw.api?.url === "string" && raw.api.url.trim()
      ? raw.api.url.trim()
      : providerBaseURL
  const npm = mapV2Package(raw.package || raw.api?.npm || providerPkg)
  const headers = {
    ...(settings.headers && typeof settings.headers === "object" ? settings.headers : {}),
    ...(raw.headers && typeof raw.headers === "object" ? raw.headers : {}),
  }
  const limit = {
    context: Number(raw.limit?.context ?? raw.context ?? raw.contextWindow ?? 0) || 0,
    output: Number(raw.limit?.output ?? raw.maxOutput ?? raw.maxTokens ?? 0) || 0,
  }
  const caps = raw.capabilities && typeof raw.capabilities === "object" ? raw.capabilities : {}
  return {
    id,
    providerID,
    name: typeof raw.name === "string" && raw.name.trim() ? raw.name.trim() : id,
    api: { id: typeof raw.api?.id === "string" && raw.api.id.trim() ? raw.api.id.trim() : id, url: baseURL || "", npm },
    headers,
    options: settings,
    limit,
    cost: raw.cost && typeof raw.cost === "object" ? raw.cost : undefined,
    capabilities: {
      temperature: caps.temperature !== false,
      reasoning: Boolean(caps.reasoning || raw.reasoning || (Array.isArray(raw.variants) && raw.variants.length > 0)),
      attachment: Boolean(caps.attachment || caps.input?.image || raw.modalities?.input?.includes?.("image")),
      toolcall: caps.toolcall !== false && raw.tool_call !== false,
      input: caps.input ?? { text: true, image: Boolean(caps.attachment || raw.modalities?.input?.includes?.("image")) },
      output: caps.output ?? { text: true, image: false },
    },
    variants: normalizeV2Variants(raw.variants),
  }
}

function normalizeV2ModelsMap(providerID, rawModels, providerBaseURL, providerPkg) {
  const out = {}
  const items = Array.isArray(rawModels)
    ? rawModels
    : rawModels && typeof rawModels === "object"
      ? Object.entries(rawModels).map(([key, value]) => ({ id: key, ...(value && typeof value === "object" ? value : {}) }))
      : []
  for (const item of items) {
    const normalized = normalizeV2Model(providerID, item, providerBaseURL, providerPkg)
    if (normalized) out[normalized.id] = normalized
  }
  return out
}

function createStorage(directory) {
  const file = join(directory, "opencode-v2-storage.json")
  let cache = null
  const load = async () => {
    if (cache) return cache
    try {
      const parsed = JSON.parse(await readFile(file, "utf8"))
      cache = parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : {}
    } catch {
      cache = {}
    }
    return cache
  }
  const save = async data => {
    await mkdir(directory, { recursive: true })
    await writeFile(file, JSON.stringify(data, null, 2), { mode: 0o600 })
  }
  return {
    async get(key) { return (await load())[String(key)] },
    async set(key, value) { const data = await load(); data[String(key)] = value; await save(data) },
    async delete(key) { const data = await load(); delete data[String(key)]; await save(data) },
    async keys() { return Object.keys(await load()) },
    async clear() { cache = {}; await save(cache) },
  }
}

function normalizeV2Credential(value) {
  if (!value || typeof value !== "object") return value
  if (value.type === "success" || value.type === "failed") return value
  if (value.type === "oauth" || typeof value.access === "string" || typeof value.refresh === "string") {
    return { ...value, type: "success" }
  }
  if (value.type === "key" || value.type === "api" || typeof value.key === "string") {
    return { ...value, type: "success" }
  }
  return value
}

function normalizeV2AuthMethod(entry) {
  const methodObj = entry?.method && typeof entry.method === "object" ? entry.method : entry
  if (!methodObj || typeof methodObj !== "object") return null
  const rawType = String(methodObj.type || "").toLowerCase()
  const label = typeof entry?.label === "function"
    ? (() => { try { return String(entry.label() || "") } catch { return "" } })()
    : (typeof methodObj.label === "string" && methodObj.label) || (typeof entry?.label === "string" && entry.label) || ""
  if (rawType === "oauth") {
    const rawAuthorize = typeof entry?.authorize === "function" ? entry.authorize : methodObj.authorize
    const rawRefresh = typeof entry?.refresh === "function" ? entry.refresh : methodObj.refresh
    if (typeof rawAuthorize !== "function") return null
    return {
      type: "oauth",
      label: label || "OAuth 登录",
      prompts: Array.isArray(methodObj.prompts) ? methodObj.prompts : [],
      instructions: typeof methodObj.instructions === "string" ? methodObj.instructions : "",
      refresh: typeof rawRefresh === "function" ? rawRefresh : undefined,
      async authorize(inputs, options) {
        const result = await rawAuthorize(inputs, options)
        if (!result || typeof result !== "object") return { type: "failed", error: "插件未返回有效的登录流程" }
        // 兼容直接返回凭据对象的 OpenCode v2 authorize 实现
        if (typeof result.callback !== "function" && (result.access || result.key || result.type === "oauth" || result.type === "success")) {
          const credential = normalizeV2Credential(result)
          return { url: "", method: "auto", instructions: "", callback: async () => credential }
        }
        if (typeof result.callback === "function") {
          const rawCallback = result.callback
          return {
            ...result,
            method: ["auto", "code"].includes(result.method) ? result.method : "auto",
            async callback(...args) {
              return normalizeV2Credential(await rawCallback(...args))
            },
          }
        }
        return result
      },
    }
  }
  if (rawType === "key" || rawType === "api" || rawType === "pat" || rawType === "token") {
    const rawAuthorize = typeof entry?.authorize === "function" ? entry.authorize : methodObj.authorize
    return {
      type: "api",
      label: label || "API Key",
      prompts: Array.isArray(methodObj.prompts) ? methodObj.prompts : [],
      instructions: typeof methodObj.instructions === "string" ? methodObj.instructions : "",
      ...(typeof rawAuthorize === "function" ? {
        async authorize(inputs, options) {
          return normalizeV2Credential(await rawAuthorize(inputs, options))
        },
      } : {}),
    }
  }
  return null
}

function noopDomain() {
  const dispose = async () => ({ dispose: async () => {} })
  return new Proxy({}, {
    get(_target, key) {
      if (key === "then") return undefined
      if (key === "reload") return async () => {}
      return dispose
    },
  })
}

export async function loadOpenCodeV2(definitions, { entry, directory, client, configuration, controller }) {
  const storage = createStorage(directory)
  const providerTransforms = []
  const modelTransforms = []
  const integrationTransforms = []
  const aisdkHooks = new Map()
  const cleanups = []

  const state = {
    providers: new Map(),
    integrations: new Map(),
    started: false,
  }

  const upsertProvider = (id, payload) => {
    const cleanId = typeof id === "string" ? id.trim() : ""
    if (!cleanId) return null
    const info = payload?.info && typeof payload.info === "object" ? payload.info : (payload && typeof payload === "object" ? payload : {})
    const settings = info.settings && typeof info.settings === "object" ? info.settings : {}
    const baseURL = typeof settings.baseURL === "string" && settings.baseURL.trim()
      ? settings.baseURL.trim()
      : typeof info.baseURL === "string" && info.baseURL.trim()
        ? info.baseURL.trim()
        : typeof info.api === "string" && info.api.trim()
          ? info.api.trim()
          : ""
    const pkg = info.package || info.npm || ""
    const headers = {
      ...(settings.headers && typeof settings.headers === "object" ? settings.headers : {}),
      ...(info.headers && typeof info.headers === "object" ? info.headers : {}),
    }
    const existing = state.providers.get(cleanId)
    const rawModels = payload?.models !== undefined ? payload.models : info.models
    const models = rawModels !== undefined
      ? normalizeV2ModelsMap(cleanId, rawModels, baseURL || existing?.baseURL || "", pkg || existing?.package || "")
      : (existing?.models ?? {})
    const next = {
      id: cleanId,
      name: typeof info.name === "string" && info.name.trim() ? info.name.trim() : (existing?.name || cleanId),
      package: pkg || existing?.package || "",
      npm: mapV2Package(pkg || existing?.package || ""),
      baseURL: baseURL || existing?.baseURL || "",
      apiKey: typeof settings.apiKey === "string" && settings.apiKey ? settings.apiKey : (existing?.apiKey || ""),
      headers: { ...(existing?.headers ?? {}), ...headers },
      settings: { ...(existing?.settings ?? {}), ...settings },
      models,
    }
    state.providers.set(cleanId, next)
    return next
  }

  const runProviderTransforms = async () => {
    state.providers.clear()
    const editor = {
      add(payload) {
        const id = payload?.info?.id ?? payload?.id
        return upsertProvider(id, payload)
      },
      update(id, updater) {
        const current = state.providers.get(id) ?? upsertProvider(id, { id, name: id, settings: {}, models: {} })
        if (!current) return
        if (typeof updater === "function") {
          const returned = updater(current)
          if (returned && typeof returned === "object" && returned !== current) upsertProvider(id, returned)
          else upsertProvider(id, current)
        } else if (updater && typeof updater === "object") {
          upsertProvider(id, { ...current, ...updater })
        }
      },
      remove(id) { state.providers.delete(id) },
      delete(id) { state.providers.delete(id) },
      get(id) { return state.providers.get(id) },
      has(id) { return state.providers.has(id) },
      list() { return [...state.providers.values()] },
    }
    for (const cb of providerTransforms) {
      try { await cb(editor) } catch (error) { console.warn(safeMessage(error)) }
    }
    const modelEditor = {
      add(model) {
        const providerID = model?.providerID || model?.provider
        const prov = providerID ? state.providers.get(providerID) : null
        if (!prov) return
        const normalized = normalizeV2Model(providerID, model, prov.baseURL, prov.package)
        if (normalized) prov.models[normalized.id] = normalized
      },
      update(providerID, modelID, updater) {
        const prov = state.providers.get(providerID)
        const target = prov?.models?.[modelID]
        if (!target) return
        if (typeof updater === "function") updater(target)
        else if (updater && typeof updater === "object") Object.assign(target, updater)
      },
      remove(providerID, modelID) {
        const prov = state.providers.get(providerID)
        if (prov?.models) delete prov.models[modelID]
      },
      list() { return [...state.providers.values()].flatMap(prov => Object.values(prov.models)) },
    }
    for (const cb of modelTransforms) {
      try { await cb(modelEditor) } catch (error) { console.warn(safeMessage(error)) }
    }
  }

  const ensureIntegration = id => {
    const cleanId = typeof id === "string" ? id.trim() : ""
    if (!cleanId) return null
    let item = state.integrations.get(cleanId)
    if (!item) {
      item = { id: cleanId, name: cleanId, methods: [], envNames: [] }
      state.integrations.set(cleanId, item)
    }
    return item
  }

  const runIntegrationTransforms = async () => {
    state.integrations.clear()
    const upsertMethod = input => {
      const id = input?.integrationID || input?.providerID || input?.id
      const item = ensureIntegration(id)
      if (!item) return
      const methodObj = input?.method && typeof input.method === "object" ? input.method : input
      if (String(methodObj?.type || "").toLowerCase() === "env" && Array.isArray(methodObj.names)) {
        for (const name of methodObj.names) {
          if (typeof name === "string" && name && !item.envNames.includes(name)) item.envNames.push(name)
        }
        return
      }
      const normalized = normalizeV2AuthMethod(input)
      if (!normalized) return
      const key = methodObj?.id || `${normalized.type}:${normalized.label}`
      const idx = item.methods.findIndex(existing => existing._key === key)
      const stored = { ...normalized, _key: key }
      if (idx >= 0) item.methods[idx] = stored
      else item.methods.push(stored)
    }
    const draft = {
      add(integration) {
        const item = ensureIntegration(integration?.id)
        if (!item) return
        if (typeof integration.name === "string" && integration.name.trim()) item.name = integration.name.trim()
        for (const method of integration.methods ?? []) upsertMethod({ integrationID: item.id, method })
      },
      update(id, updater) {
        const item = ensureIntegration(id)
        if (!item) return
        if (typeof updater === "function") {
          const snapshot = { id: item.id, name: item.name, methods: [...item.methods] }
          const returned = updater(snapshot)
          const finalObj = returned && typeof returned === "object" ? returned : snapshot
          if (typeof finalObj.name === "string" && finalObj.name.trim()) item.name = finalObj.name.trim()
          if (Array.isArray(finalObj.methods)) {
            item.methods = []
            for (const method of finalObj.methods) upsertMethod({ integrationID: item.id, method })
          }
        } else if (updater && typeof updater === "object") {
          if (typeof updater.name === "string" && updater.name.trim()) item.name = updater.name.trim()
          if (Array.isArray(updater.methods)) {
            for (const method of updater.methods) upsertMethod({ integrationID: item.id, method })
          }
        }
      },
      remove(id) { state.integrations.delete(id) },
      get(id) { return state.integrations.get(id) },
      method: {
        add: upsertMethod,
        update: upsertMethod,
        remove(input) {
          const id = input?.integrationID || input?.providerID || input?.id
          const item = state.integrations.get(id)
          if (!item) return
          const targetId = input?.methodID || input?.method?.id
          if (targetId) item.methods = item.methods.filter(method => method._key !== targetId)
        },
      },
    }
    for (const cb of integrationTransforms) {
      try {
        const returned = await cb(draft)
        if (Array.isArray(returned)) {
          for (const integration of returned) draft.add(integration)
        }
      } catch (error) { console.warn(safeMessage(error)) }
    }
  }

  const ctx = {
    options: structuredClone(entry.options ?? {}),
    directory,
    worktree: directory,
    client,
    storage,
    provider: {
      async transform(cb) {
        if (typeof cb !== "function") return { dispose: async () => {} }
        providerTransforms.push(cb)
        await runProviderTransforms()
        return {
          async dispose() {
            const idx = providerTransforms.indexOf(cb)
            if (idx >= 0) providerTransforms.splice(idx, 1)
            await runProviderTransforms()
          },
        }
      },
      async reload() {
        await runProviderTransforms()
        if (state.started) {
          for (const prov of state.providers.values()) {
            void rpc("notify", { kind: "models_changed", payload: { provider: prov.id } }).catch(() => {})
          }
        }
      },
    },
    model: {
      async transform(cb) {
        if (typeof cb !== "function") return { dispose: async () => {} }
        modelTransforms.push(cb)
        await runProviderTransforms()
        return {
          async dispose() {
            const idx = modelTransforms.indexOf(cb)
            if (idx >= 0) modelTransforms.splice(idx, 1)
            await runProviderTransforms()
          },
        }
      },
      async reload() { await ctx.provider.reload() },
    },
    integration: {
      async transform(cb) {
        if (typeof cb !== "function") return { dispose: async () => {} }
        integrationTransforms.push(cb)
        await runIntegrationTransforms()
        return {
          async dispose() {
            const idx = integrationTransforms.indexOf(cb)
            if (idx >= 0) integrationTransforms.splice(idx, 1)
            await runIntegrationTransforms()
          },
        }
      },
      async reload() { await runIntegrationTransforms() },
      connection: {
        async active(integrationID) {
          const activeScope = scope.getStore()
          if (!activeScope?.provider || !activeScope?.account) return undefined
          try {
            const auth = await getAuth()
            if (!auth) return undefined
            return { id: activeScope.account, integrationID, auth }
          } catch {
            return undefined
          }
        },
        async resolve(connection) {
          const auth = connection?.auth ?? (await getAuth().catch(() => undefined))
          if (!auth) return undefined
          if (auth.type === "api" && typeof auth.key === "string") return { type: "key", key: auth.key }
          if (auth.type === "oauth") return { ...auth, type: "oauth" }
          return undefined
        },
      },
    },
    aisdk: {
      async hook(name, cb) {
        if (typeof name !== "string" || typeof cb !== "function") return { dispose: async () => {} }
        const list = aisdkHooks.get(name) ?? []
        list.push(cb)
        aisdkHooks.set(name, list)
        return {
          async dispose() {
            const current = aisdkHooks.get(name)
            if (!current) return
            const idx = current.indexOf(cb)
            if (idx >= 0) current.splice(idx, 1)
          },
        }
      },
    },
    session: noopDomain(),
    tool: noopDomain(),
    permission: noopDomain(),
    event: noopDomain(),
    command: noopDomain(),
  }

  for (const def of definitions) {
    const dispose = await def.setup(ctx)
    controller.signal.throwIfAborted()
    if (typeof dispose === "function") cleanups.push(dispose)
    else if (typeof dispose?.dispose === "function") cleanups.push(() => dispose.dispose())
  }
  await runProviderTransforms()
  await runIntegrationTransforms()
  state.started = true

  controller.signal.addEventListener("abort", () => {
    for (const fn of cleanups.splice(0)) void Promise.resolve().then(fn).catch(() => {})
  }, { once: true })

  const allProviderIDs = [...new Set([...state.providers.keys(), ...state.integrations.keys()])]
  const loaded = []
  for (const originalID of allProviderIDs) {
    const prov = state.providers.get(originalID)
    const integration = state.integrations.get(originalID)
    const methods = (integration?.methods ?? []).map(({ _key, refresh: _r, ...method }) => method)
    if (!methods.length) {
      methods.push({ type: "api", label: "API Key" })
    }
    const refreshFn = (integration?.methods ?? []).find(method => typeof method.refresh === "function")?.refresh
    const hooks = {
      __agent2apiFormat: "opencode-v2",
      auth: {
        provider: originalID,
        get methods() {
          const latest = state.integrations.get(originalID)
          const current = (latest?.methods ?? []).map(({ _key, refresh: _r, ...method }) => method)
          return current.length ? current : [{ type: "api", label: "API Key" }]
        },
        async loader(readAuth, info) {
          const auth = await readAuth()
          const latest = state.providers.get(originalID) ?? prov
          const opts = {
            ...(latest?.baseURL ? { baseURL: latest.baseURL } : {}),
            ...(latest?.headers && Object.keys(latest.headers).length ? { headers: { ...latest.headers } } : {}),
            ...(auth?.type === "api" && auth.key ? { apiKey: auth.key }
              : auth?.type === "oauth" && auth.access ? { apiKey: auth.access }
                : latest?.apiKey ? { apiKey: latest.apiKey } : {}),
          }
          const sdkCallbacks = aisdkHooks.get("sdk") ?? []
          if (sdkCallbacks.length) {
            const firstModel = Object.values(info?.models ?? {})[0]
            const hookInput = {
              model: { providerID: originalID, id: firstModel?.id || "" },
              package: latest?.npm || "@ai-sdk/openai-compatible",
              options: { ...opts },
            }
            for (const cb of sdkCallbacks) {
              try { await cb(hookInput) } catch (error) { console.warn(safeMessage(error)) }
            }
            if (hookInput.options?.headers && typeof hookInput.options.headers === "object") {
              opts.headers = { ...(opts.headers ?? {}), ...hookInput.options.headers }
            }
            if (typeof hookInput.options?.baseURL === "string" && hookInput.options.baseURL) opts.baseURL = hookInput.options.baseURL
            if (typeof hookInput.options?.apiKey === "string" && hookInput.options.apiKey) opts.apiKey = hookInput.options.apiKey
            if (typeof hookInput.options?.fetch === "function") opts.fetch = hookInput.options.fetch
          }
          return opts
        },
        ...(refreshFn ? {
          async refresh(stored) {
            return refreshFn(stored)
          },
        } : {}),
      },
      provider: {
        id: originalID,
        name: prov?.name || integration?.name || originalID,
        npm: prov?.npm || "@ai-sdk/openai-compatible",
        api: prov?.baseURL || "",
        async models() {
          await runProviderTransforms()
          const latest = state.providers.get(originalID)
          return structuredClone(latest?.models ?? {})
        },
      },
      async "chat.headers"(input, output) {
        const headerCallbacks = aisdkHooks.get("headers") ?? []
        if (!headerCallbacks.length) return
        const payload = { model: input?.model, provider: input?.provider, headers: output.headers }
        for (const cb of headerCallbacks) {
          try { await cb(payload, output) } catch (error) { console.warn(safeMessage(error)) }
        }
      },
      config(cfg) {
        const latest = state.providers.get(originalID)
        cfg.provider ??= {}
        cfg.provider[originalID] ??= {}
        cfg.provider[originalID].name ??= latest?.name || integration?.name || originalID
        if (latest?.npm) cfg.provider[originalID].npm ??= latest.npm
        if (latest?.baseURL) cfg.provider[originalID].api ??= latest.baseURL
        if (latest?.headers && Object.keys(latest.headers).length) {
          cfg.provider[originalID].options = {
            ...(cfg.provider[originalID].options ?? {}),
            headers: { ...(cfg.provider[originalID].options?.headers ?? {}), ...latest.headers },
          }
        }
        if (latest?.models && Object.keys(latest.models).length) {
          cfg.provider[originalID].models = { ...(cfg.provider[originalID].models ?? {}), ...latest.models }
        }
        if (integration?.envNames?.length) {
          cfg.provider[originalID].env = [...new Set([...(cfg.provider[originalID].env ?? []), ...integration.envNames])]
        }
      },
    }
    hooks.config(configuration)
    loaded.push(hooks)
  }
  return loaded
}
