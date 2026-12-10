import { mkdir } from "node:fs/promises"
import { join } from "node:path"
import { client } from "./accounts.mjs"
import { metadata } from "./models.mjs"
import { modelRecords, normalizeModels } from "./model-records.mjs"
import { send } from "./wire.mjs"
import { executionMetadata } from "./local-provider.mjs"
import { pluginEnvironment, packageSettings } from "./environment.mjs"
import { readManifest, importOpenCode, bounded } from "./entries.mjs"
import { ensureOpenCodeV2Resolver, loadOpenCodeV2 } from "./opencode-v2.mjs"
import { isPiPackage, loadPiPackage } from "./pi-adapter.mjs"
import { allocateProvider } from "./identity.mjs"
import { catalogProvider, loadCatalog, sdkDefault } from "./catalog.mjs"
import { scope, cleanup } from "./fetch.mjs"

export const providers = new Map()
export const packages = []

const icon = value => typeof value === "string" && value.length <= 3 << 19 && /^(https:\/\/|data:image\/)/i.test(value.trim()) ? value.trim() : null
const displayName = value => typeof value === "string" && value.trim() && Buffer.byteLength(value) <= 160 && !/[\u0000-\u001f\u007f]/.test(value) ? value.trim() : ""

export function packageList() {
  return packages.map(record => ({ id: record.id, providers: record.providers, aliases: record.aliases,
    execution: Object.fromEntries(record.items.map(provider => [provider.id, executionMetadata(provider)])),
    icon: record.icon, providerIcons: record.providerIcons, error: record.error, settings: packageSettings(record) }))
}

export async function load(entries, options = {}) {
  await loadCatalog(options.catalogPath)
  const occupied = new Set(options.reserved ?? [])
  const progress = (id, phase, error = null) => send({ id: 0, event: "startup", params: { package: id, phase, error } })
  const prepared = await Promise.all((entries ?? []).map(async entry => {
    const record = { id: entry.id, providers: [], aliases: {}, items: [], icon: null, providerIcons: {}, error: null,
      providerOptions: entry.providerOptions ?? {}, options: entry.options ?? {}, optionsExample: {}, catalogAccess: { at: 0 } }
    packages.push(record)
    record.environment = pluginEnvironment(record)
    const controller = new AbortController()
    record.controller = controller
    const context = { signal: controller.signal, provider: "", account: "", package: entry.id, action: "init",
      resources: new Set(), sockets: new Set(), localCleanups: new Set(), catalogAccess: record.catalogAccess }
    await progress(entry.id, "loading")
    try {
      const result = await bounded(() => scope.run(context, async () => {
        const { root, manifest } = await readManifest(entry.directory)
        record.icon = icon(manifest.magpie?.icon)
        record.optionsExample = manifest.magpie?.options ?? {}
        const directory = join(options.dataDir || root, "work", entry.id)
        await mkdir(directory, { recursive: true })
        const configuration = { provider: structuredClone(entry.options?.provider ?? {}) }
        const loaded = [], headerHooks = []
        const input = { client: client(() => configuration), directory, worktree: directory,
          project: { id: "agent2api", worktree: directory, vcs: undefined, time: { created: Date.now() } },
          experimental_workspace: { register() {} }, serverUrl: new URL(options.serverURL || "http://127.0.0.1:4096"),
          $: Bun.$, magpie: record.environment }
        if (isPiPackage(root, manifest)) {
          const piHooks = await loadPiPackage({
            root, manifest, dataDir: options.dataDir, piRuntimeDir: options.piRuntimeDir,
            configuration, packageId: entry.id,
          })
          controller.signal.throwIfAborted()
          for (const hooks of piHooks) {
            if (typeof hooks.auth?.provider === "string") loaded.push(hooks)
          }
        } else {
          ensureOpenCodeV2Resolver()
          const { v1, v2 } = await importOpenCode(root, manifest)
          for (const candidate of v1) {
            const hooks = await candidate(input, entry.options ?? {})
            controller.signal.throwIfAborted()
            if (!hooks || typeof hooks !== "object") continue
            if (typeof hooks.config === "function") await hooks.config(configuration)
            if (typeof hooks["chat.headers"] === "function") headerHooks.push(hooks)
            if (typeof hooks.auth?.provider === "string") loaded.push(hooks)
          }
          if (!loaded.length && v2.length) {
            const v2Hooks = await loadOpenCodeV2(v2, {
              entry, directory, client: input.client, configuration, controller,
            })
            controller.signal.throwIfAborted()
            for (const hooks of v2Hooks) {
              if (typeof hooks["chat.headers"] === "function") headerHooks.push(hooks)
              if (typeof hooks.auth?.provider === "string") loaded.push(hooks)
            }
          }
        }
        return { manifest, configuration, loaded, headerHooks }
      }), 20_000, "Provider plugin initialization")
      await progress(entry.id, "waiting")
      return { entry, record, context, result }
    } catch (error) {
      controller.abort()
      await cleanup(context)
      record.error = `脚本插件加载失败：${String(error?.message ?? error).slice(0, 500)}`
      await progress(entry.id, "failed", record.error)
      return { entry, record, context }
    }
  }))
  for (const { entry, record, context, result } of prepared) {
    if (!result) continue
    await progress(entry.id, "registering")
    try {
      const { manifest, configuration, loaded, headerHooks } = result
      for (const hooks of loaded) {
        const originalID = hooks.auth.provider
        if (Object.hasOwn(record.aliases, originalID)) throw new Error("Duplicated provider in plugin package")
        const id = allocateProvider(originalID, entry, occupied, options.claimed)
        record.providers.push(id)
        record.aliases[originalID] = id
        const base = catalogProvider(originalID) ?? {}
        const declaration = hooks.provider?.id === originalID ? hooks.provider : {}
        const config = { ...base, npm: declaration.npm || base.npm, api: declaration.api || base.api, ...configuration.provider[originalID] }
        config.models = { ...base.models, ...configuration.provider[originalID]?.models }
        config.api ||= sdkDefault(config.npm)
        const declared = [hooks.auth.maxConcurrency, manifest.magpie?.maxConcurrency].find(value => Number.isSafeInteger(value) && value > 0)
        const maxAccounts = [hooks.auth.maxAccounts, manifest.magpie?.maxAccounts].find(value => Number.isSafeInteger(value) && value > 0)
        const provider = { id, originalID, package: entry.id, packageName: manifest.name, hooks, config, record,
          catalogSource: !!catalogProvider(originalID), concurrencyDefault: declared === undefined ? 0 : Math.min(1000, declared),
          maxAccounts: maxAccounts || 0, hooksForHeaders: headerHooks,
          name: displayName(config.name) || displayName(declaration.name)
            || (loaded.length === 1 ? displayName(entry.displayName) || displayName(manifest.magpie?.name) : "") || originalID,
          models: {}, remote: false, refreshedAt: 0, catalogs: new Map(),
          configuredModels: configuration.provider[originalID]?.models,
          catalogRevision: JSON.stringify(record.providerOptions?.[id] ?? record.providerOptions?.[originalID] ?? {}) }
        if (id !== originalID) {
          const suffix = hooks.__agent2apiFormat === "pi" ? " · Pi"
            : hooks.__agent2apiFormat === "opencode-v2" ? " · OpenCode" : " · Magpie"
          provider.name += suffix
        }
        provider.models = normalizeModels(provider, config.models)
        provider.seedModels = provider.models
        provider.records = modelRecords(provider.models)
        providers.set(id, provider)
        record.items.push(provider)
        const artwork = icon(hooks.auth.icon)
        if (artwork) record.providerIcons[id] = artwork
      }
      if (!record.providers.length) throw new Error("No compatible OpenCode (v1/v2) or Pi provider was exported")
    } catch (error) {
      for (const id of record.providers) { providers.delete(id); occupied.delete(id) }
      record.providers = []; record.items = []; record.aliases = {}; record.controller.abort()
      await cleanup(context)
      record.error = `脚本插件加载失败：${String(error?.message ?? error).slice(0, 500)}`
    }
    await progress(entry.id, record.error ? "failed" : "registering", record.error)
  }
  return [...providers.values()].map(metadata)
}

export async function reloadCatalog() {
  await loadCatalog()
  return [...providers.values()].map(provider => {
    const base = catalogProvider(provider.originalID)
    if (base) {
      const models = normalizeModels(provider, { ...base.models, ...provider.configuredModels })
      provider.seedModels = models
      if (!provider.remote && !provider.catalogs.size) {
        provider.models = models
        provider.records = modelRecords(models)
      }
    }
    return { id: provider.id, models: modelRecords(provider.seedModels) }
  })
}

export function provider(id) {
  const item = providers.get(id)
  if (!item) throw new Error("Provider is not loaded")
  return item
}
