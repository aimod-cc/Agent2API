import { AsyncLocalStorage } from "node:async_hooks"
import { randomUUID } from "node:crypto"
import { rpc } from "./wire.mjs"
import { observeUsageResponse } from "./usage-policy.mjs"
import { observeLoginRequest, loginNetworkError } from "./login-network.mjs"
import { cachedCatalogResponse } from "./catalog.mjs"

export const scope = new AsyncLocalStorage()
const BACKGROUND_CLEANUP_GRACE_MS = 30_000

function hasOpenResources(context) {
  return (context?.resources?.size ?? 0) > 0
    || (context?.localCleanups?.size ?? 0) > 0
    || (context?.sockets?.size ?? 0) > 0
}

function notifyDrained(context) {
  if (!hasOpenResources(context)) context?.onDrain?.()
}

function headersOf(input, init) {
  const headers = new Headers(init?.headers ?? (input instanceof Request ? input.headers : undefined))
  for (const name of ["x-panel-token", "x-magpie-work-dir", "x-magpie-work-git", "x-magpie-fallback", "x-magpie-session", "x-magpie-subagent"]) headers.delete(name)
  headers.set("accept-encoding", "identity")
  const userAgent = scope.getStore()?.userAgent
  if (userAgent) headers.set("user-agent", userAgent)
  return Object.fromEntries(headers)
}

function responseHeaders(head) {
  const headers = new Headers()
  if (Array.isArray(head.headers_raw)) {
    for (const entry of head.headers_raw) {
      if (Array.isArray(entry) && entry.length >= 2 && entry[1] !== undefined && entry[1] !== null) {
        headers.append(String(entry[0]), String(entry[1]))
      }
    }
  } else if (head.headers && typeof head.headers === "object") {
    for (const [name, value] of Object.entries(head.headers)) {
      if (value !== undefined && value !== null) headers.append(name, String(value))
    }
  }
  headers.delete("content-encoding")
  headers.delete("content-length")
  return headers
}

async function perform(input, init = {}) {
  const inherited = scope.getStore()
  if (!inherited) throw new Error("Plugin network access requires a provider context")
  if (inherited.closed) {
    if (!inherited.provider || !inherited.lifetime || inherited.lifetime.aborted) throw new Error("Plugin request context has ended")
    const record = await rpc("store.get", { provider: inherited.provider, account: inherited.account })
    if (!record?.secret || record.public?.enabled === false || record.public?.needsRelogin) throw new Error("Plugin account is unavailable")
    const selected = record.proxy
    if (selected?.state === "failed") throw new Error(selected.message || "Account proxy is unavailable")
    const proxy = selected?.state === "resolved" ? selected.proxy : selected?.state === "static"
      ? await rpc("script.proxy.resolve", { config: selected.config }) : null
    const context = { ...inherited, closed: false, chat: null, action: "background", signal: inherited.lifetime,
      userAgent: typeof record.public?.userAgent === "string" ? record.public.userAgent.trim() : "",
      proxy, resources: new Set(), sockets: new Set(), localCleanups: new Set() }
    return scope.run(context, () => perform(input, init))
  }
  const context = inherited
  const request = input instanceof Request ? input : null
  const url = request ? request.url : String(input)
  const own = init.signal ?? request?.signal
  const signal = own ? AbortSignal.any([own, context.signal]) : context.signal
  signal.throwIfAborted()
  const method = init.method ?? request?.method ?? "GET"
  let body = init.body
  if (body === undefined && request && !["GET", "HEAD"].includes(method.toUpperCase())) body = await request.clone().arrayBuffer()
  let encoded
  if (body !== undefined && body !== null) encoded = Buffer.from(await new Response(body).arrayBuffer()).toString("base64")
  const at = new URL(url)
  const requestHeaders = headersOf(input, init)
  const cached = await cachedCatalogResponse(at, method, requestHeaders, context)
  signal.throwIfAborted()
  if (cached) return cached
  const loginExchange = observeLoginRequest(context, at, method)
  const trace = context.chat?.origin === at.origin && context.chat?.pathname === at.pathname ? context.chat.trace : undefined
  const id = randomUUID()
  signal.throwIfAborted()
  const opening = rpc("script.http.open", { id, url, method, headers: requestHeaders, body: encoded, proxy: context.proxy ?? null, trace, provider: context.provider })
  const cancelOpening = () => { void rpc("script.http.close", { id }).catch(() => {}) }
  signal.addEventListener("abort", cancelOpening, { once: true })
  context.resources?.add(id)
  let head
  try {
    head = await untilCancelled(opening, signal)
  } catch (error) {
    cancelOpening()
    context.resources?.delete(id)
    notifyDrained(context)
    void opening.then(() => rpc("script.http.close", { id })).catch(() => {})
    if (context.network) context.network.tried = true
    if (loginExchange) loginNetworkError(context)
    throw error
  } finally { signal.removeEventListener("abort", cancelOpening) }
  if (head.id !== id) context.resources?.delete(id)
  context.resources?.add(head.id)
  if (context.network) {
    context.network.tried = true
    context.network.anyOk ||= head.status >= 200 && head.status < 300
  }
  let closed = false
  let controller
  const close = () => {
    if (closed) return
    closed = true
    context.resources?.delete(head.id)
    context.localCleanups?.delete(dispose)
    signal.removeEventListener("abort", abort)
    void rpc("script.http.close", { id: head.id }).catch(() => {})
    notifyDrained(context)
  }
  const abort = () => {
    close()
    if (loginExchange) loginNetworkError(context)
    try { controller?.error(signal.reason) } catch {}
  }
  const dispose = () => {
    close()
    try { controller?.error(new Error("Plugin request context has ended")) } catch {}
  }
  context.localCleanups ??= new Set()
  context.localCleanups.add(dispose)
  const stream = new ReadableStream({
    start(value) { controller = value; signal.addEventListener("abort", abort, { once: true }); if (signal.aborted) abort() },
    async pull(value) {
      if (closed) return
      try {
        const part = await untilCancelled(rpc("script.http.read", { id: head.id }), signal)
        if (closed) return
        if (part.done) { close(); value.close() }
        else value.enqueue(Buffer.from(part.data, "base64"))
      } catch (error) {
        close()
        if (loginExchange) loginNetworkError(context)
        try { value.error(error) } catch {}
      }
    },
    cancel() { close() },
  }, { highWaterMark: 0 })
  const headers = responseHeaders(head)
  const noBody = [101, 204, 205, 304].includes(head.status) || method.toUpperCase() === "HEAD"
  if (noBody) close()
  const response = new Response(noBody ? null : stream, { status: head.status, headers })
  Object.defineProperty(response, "url", { value: head.url || url })
  return observeUsageResponse(response, new URL(head.url || url), context)
}

export function untilCancelled(promise, signal) {
  signal.throwIfAborted()
  return new Promise((resolve, reject) => {
    const abort = () => reject(signal.reason ?? new Error("Request cancelled"))
    signal.addEventListener("abort", abort, { once: true })
    Promise.resolve(promise).then(resolve, reject).finally(() => signal.removeEventListener("abort", abort))
  })
}

export function installFetch() {
  globalThis.fetch = Object.assign(perform, { preconnect() {} })
}

export async function cleanup(context) {
  context.closed = true
  for (const close of context.localCleanups ?? []) close()
  context.localCleanups?.clear()
  await Promise.allSettled([...context.sockets ?? []].map(close => close()))
  context.sockets?.clear()
  await Promise.allSettled([...context.resources ?? []].map(id => rpc("script.http.close", { id })))
  context.resources?.clear()
  notifyDrained(context)
}

export function deferCleanup(context, graceMs = BACKGROUND_CLEANUP_GRACE_MS) {
  if (!context) return Promise.resolve()
  if (context.signal?.aborted || !hasOpenResources(context) || !(graceMs > 0)) {
    return cleanup(context)
  }
  context.closed = true
  let settled = false
  let timer
  const finish = () => {
    if (settled) return
    settled = true
    if (timer) clearTimeout(timer)
    context.lifetime?.removeEventListener("abort", onLifetimeAbort)
    if (context.onDrain === checkDrain) context.onDrain = undefined
  }
  const checkDrain = () => {
    if (!hasOpenResources(context)) finish()
  }
  const onLifetimeAbort = () => {
    finish()
    context.controller?.abort(context.lifetime?.reason)
    void cleanup(context)
  }
  context.onDrain = checkDrain
  if (context.lifetime) {
    if (context.lifetime.aborted) {
      finish()
      return cleanup(context)
    }
    context.lifetime.addEventListener("abort", onLifetimeAbort, { once: true })
  }
  timer = setTimeout(() => {
    finish()
    void cleanup(context)
  }, graceMs)
  timer.unref?.()
  return Promise.resolve()
}
