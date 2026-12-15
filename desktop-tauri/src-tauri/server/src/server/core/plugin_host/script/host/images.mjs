import { getAuth, refresh, noteSignIn } from "./accounts.mjs"
import { scope } from "./fetch.mjs"
import { sdkDefault } from "./catalog.mjs"
import { isLocalProvider } from "./local-provider.mjs"
import { checkLocalProxy } from "./local-process.mjs"
import { providerInfo, modelForRequest, authOptions } from "./models.mjs"
import { responseError } from "./errors.mjs"
import { checkAllowance, preserveRefreshableSignIn } from "./allowance.mjs"
import { send, chunk, MAX_CHUNK } from "./wire.mjs"
import { safeMessage } from "./diagnostics.mjs"

const MAX_IMAGE_RESPONSE_BYTES = 96 * 1024 * 1024
const MAX_ERROR_BYTES = 2 * 1024 * 1024

export function resolveImageUrl(origin, operation) {
  const trimmed = String(origin || "").trim().replace(/\/+$/, "")
  const lower = trimmed.toLowerCase()
  const base = lower.endsWith("/images/generations")
    ? trimmed.slice(0, -"/images/generations".length)
    : lower.endsWith("/images/edits")
      ? trimmed.slice(0, -"/images/edits".length)
      : trimmed
  return base + (operation === "edit" ? "/images/edits" : "/images/generations")
}

function isGptImageModel(model) {
  const bare = String(model || "").trim().split("/").pop()?.toLowerCase() || ""
  return bare.startsWith("gpt-image")
}

function decodeDataUrl(raw) {
  if (typeof raw !== "string" || !raw.startsWith("data:")) return null
  const comma = raw.indexOf(",")
  if (comma < 0) return null
  const header = raw.slice(5, comma)
  if (!/;base64$/i.test(header)) return null
  const mime = header.replace(/;base64$/i, "").trim().toLowerCase() || "image/png"
  const bytes = Buffer.from(raw.slice(comma + 1), "base64")
  const ext = mime === "image/jpeg" || mime === "image/jpg" ? "jpg"
    : mime === "image/webp" ? "webp"
      : mime === "image/gif" ? "gif"
        : "png"
  return { mime, ext, bytes }
}

function cleanImageFields(rawBody, wireModel) {
  const omitResponseFormat = isGptImageModel(wireModel)
  const payload = {}
  for (const [key, value] of Object.entries(rawBody ?? {})) {
    if (key.startsWith("_wb_") || value === null || value === undefined) continue
    if (key === "stream" || key === "partial_images") continue
    if (omitResponseFormat && key === "response_format") continue
    payload[key] = value
  }
  if (wireModel) payload.model = wireModel
  return payload
}

export function buildImageRequestBody(operation, rawBody, wireModel) {
  const payload = cleanImageFields(rawBody, wireModel)
  if (operation !== "edit") {
    return { contentType: "application/json", body: JSON.stringify(payload) }
  }
  const items = Array.isArray(payload.images) ? payload.images : []
  const decoded = items.map(item => decodeDataUrl(typeof item === "string" ? item : item?.image_url))
  if (!decoded.length || decoded.some(item => !item)) {
    return { contentType: "application/json", body: JSON.stringify(payload) }
  }
  const form = new FormData()
  const fieldName = decoded.length === 1 ? "image" : "image[]"
  decoded.forEach((file, index) => {
    const name = decoded.length === 1 ? `image.${file.ext}` : `image_${index}.${file.ext}`
    form.append(fieldName, new Blob([file.bytes], { type: file.mime }), name)
  })
  const maskDecoded = decodeDataUrl(typeof payload.mask === "string" ? payload.mask : payload.mask?.image_url)
  if (maskDecoded) {
    form.append("mask", new Blob([maskDecoded.bytes], { type: maskDecoded.mime }), `mask.${maskDecoded.ext}`)
  }
  for (const [key, value] of Object.entries(payload)) {
    if (key === "images" || key === "mask") continue
    form.append(key, typeof value === "string" ? value : String(value))
  }
  return { contentType: null, body: form }
}

export async function forwardImages(provider, operation, params, call, helpers) {
  await refresh(provider)
  const auth = await getAuth()
  if (!auth) throw Object.assign(new Error("Account is signed out"), { signIn: "expired" })
  if (isLocalProvider(provider)) checkLocalProxy(provider, scope.getStore())
  const modelID = params.wire_model || params.body?.model
  if (!modelID) throw new Error("Model is required")
  const model = await modelForRequest(provider, modelID)
  await checkAllowance(modelID)
  const info = providerInfo(provider)
  const options = await authOptions(provider, info)
  const origin = options.baseURL || model.api?.url || model.provider?.api || provider.config.api || sdkDefault(model.api?.npm || provider.config.npm)
  if (typeof origin !== "string" || !origin) throw new Error("Plugin did not declare an upstream address")
  const url = new URL(resolveImageUrl(origin, operation))
  if (!["https:", "http:"].includes(url.protocol) && !helpers.localAddress(provider, options, url)) {
    throw new Error("Invalid upstream protocol")
  }
  const wireModel = model.api?.id || modelID
  const { contentType, body } = buildImageRequestBody(operation, params.body, wireModel)
  const headers = new Headers({ accept: "application/json" })
  if (contentType) headers.set("content-type", contentType)
  const key = options.apiKey || auth?.key
  if (key) headers.set("authorization", `Bearer ${key}`)
  for (const source of [options.headers, model.headers]) {
    for (const [name, value] of Object.entries(source ?? {})) {
      if (!contentType && name.toLowerCase() === "content-type") continue
      headers.set(name, String(value))
    }
  }
  helpers.pluginHeaders(headers, params, params.body ?? {})
  const sessionID = params.session || ""
  const input = {
    sessionID,
    agent: "build",
    model: { ...model, id: modelID, providerID: provider.originalID || provider.id },
    provider: { source: "custom", info, options },
    message: { id: "", sessionID, role: "user", time: { created: Date.now() }, agent: "build", model: { providerID: provider.originalID || provider.id, modelID } },
  }
  for (const hooks of provider.hooksForHeaders ?? [provider.hooks]) {
    if (typeof hooks["chat.headers"] !== "function") continue
    const output = { headers: {} }
    try { await hooks["chat.headers"](input, output) }
    catch (error) { console.error(safeMessage(error)) }
    for (const [name, value] of Object.entries(output.headers)) {
      if (!contentType && name.toLowerCase() === "content-type") continue
      headers.set(name, String(value))
    }
  }
  call.signal.throwIfAborted()
  const context = scope.getStore()
  context.chat = { origin: url.origin, pathname: url.pathname, trace: params.script_trace }
  const fetching = (options.fetch || fetch)(url.href, { method: "POST", headers, body, signal: call.signal })
  void Promise.resolve(fetching).then(response => {
    if (call.signal.aborted) void response?.body?.cancel().catch(() => {})
  }, () => {})
  try {
    let response = helpers.normalizePluginResponse(await helpers.untilCancelled(fetching, call.signal))
    if (!response) throw new Error("Plugin did not return an HTTP response")
    response = await preserveRefreshableSignIn(response, provider, auth)
    if (response.status >= 300 && response.status < 400) {
      await response.body?.cancel()
      throw new Error("Upstream redirected without a compatible plugin redirect handler")
    }
    await noteSignIn(response.headers.get("x-magpie-sign-in"))
    const upstreamProtocol = operation === "edit" ? "images_edits" : "images_generations"
    await send({
      id: call.id,
      event: "head",
      status: response.status,
      headers: {
        ...Object.fromEntries([...response.headers].filter(([name]) => name !== "set-cookie")),
        "x-agent2api-upstream-protocol": upstreamProtocol,
      },
      upstream: "images",
    })
    const reader = response.body?.getReader()
    if (!response.ok) {
      const parts = []
      let length = 0
      try {
        if (reader) for (;;) {
          const { value, done } = await helpers.untilCancelled(reader.read(), call.signal)
          if (done) break
          length += value.byteLength
          if (length > MAX_ERROR_BYTES) throw new Error("Upstream error body exceeded its limit")
          parts.push(Buffer.from(value))
        }
      } finally { await reader?.cancel().catch(() => {}) }
      await chunk(call, Buffer.from(JSON.stringify(responseError(response.status, Buffer.concat(parts).toString("utf8"), response.headers))))
      return null
    }
    if (!reader) throw new Error("Upstream returned no response body")
    let total = 0
    try {
      for (;;) {
        const { value, done } = await helpers.untilCancelled(reader.read(), call.signal)
        if (done) break
        total += value.byteLength
        if (total > MAX_IMAGE_RESPONSE_BYTES) throw new Error("Upstream image response exceeded its 96 MiB limit")
        for (let start = 0; start < value.byteLength; start += MAX_CHUNK) {
          await chunk(call, value.subarray(start, start + MAX_CHUNK))
        }
      }
    } finally {
      await reader.cancel().catch(() => {})
    }
    return null
  } finally {
    context.chat = null
  }
}