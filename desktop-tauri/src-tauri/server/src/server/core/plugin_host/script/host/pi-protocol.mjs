import { AsyncLocalStorage } from "node:async_hooks"

// Gemini 等上游在工具调用中附带的思考签名，Anthropic tool_use 本身无对应字段，按调用 id 短期记忆。
const callSigs = new Map()
const SIGS_KEPT = 4000

function keepSig(id, sig) {
  if (!id || !sig) return
  callSigs.delete(id)
  callSigs.set(id, sig)
  if (callSigs.size > SIGS_KEPT) callSigs.delete(callSigs.keys().next().value)
}

const zeroUsage = () => ({
  input: 0, output: 0, cacheRead: 0, cacheWrite: 0, totalTokens: 0,
  cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
})

async function imageOf(block) {
  const source = block.source ?? {}
  if (source.type === "base64") return { type: "image", data: source.data, mimeType: source.media_type ?? "image/png" }
  if (source.type === "url" && typeof source.url === "string") {
    const match = /^data:([^;,]+);base64,(.*)$/s.exec(source.url)
    if (match) return { type: "image", data: match[2], mimeType: match[1] }
    const response = await fetch(source.url)
    if (!response.ok) throw new Error(`couldn't fetch the image ${source.url}: ${response.status}`)
    return {
      type: "image",
      data: Buffer.from(await response.arrayBuffer()).toString("base64"),
      mimeType: response.headers.get("content-type")?.split(";")[0] || "image/png",
    }
  }
  return undefined
}

function textOf(block) {
  if (block.type === "text") return block.text ?? ""
  if (block.type === "document") {
    const source = block.source ?? {}
    if (source.type === "text") return source.data ?? ""
    if (source.type === "content" && Array.isArray(source.content)) {
      return source.content.map(item => item.text ?? "").join("\n")
    }
  }
  return undefined
}

async function contentOf(content) {
  const blocks = typeof content === "string" ? [{ type: "text", text: content }] : Array.isArray(content) ? content : []
  const out = []
  for (const block of blocks) {
    if (block?.type === "image") {
      const image = await imageOf(block)
      if (image) out.push(image)
      continue
    }
    const text = textOf(block ?? {})
    if (text !== undefined) out.push({ type: "text", text })
  }
  return out
}

export async function contextOf(body, model) {
  const now = Date.now()
  const system = typeof body.system === "string"
    ? body.system
    : Array.isArray(body.system)
      ? body.system.map(block => block?.text ?? "").filter(Boolean).join("\n\n")
      : ""
  const names = new Map()
  const messages = []
  for (const message of body.messages ?? []) {
    const blocks = typeof message.content === "string"
      ? [{ type: "text", text: message.content }]
      : Array.isArray(message.content) ? message.content : []
    if (message.role === "assistant") {
      const content = []
      for (const block of blocks) {
        if (block.type === "text") content.push({ type: "text", text: block.text ?? "" })
        else if (block.type === "thinking") {
          content.push({
            type: "thinking",
            thinking: block.thinking ?? "",
            ...(block.signature ? { thinkingSignature: block.signature } : {}),
          })
        } else if (block.type === "redacted_thinking") {
          content.push({ type: "thinking", thinking: "", thinkingSignature: block.data, redacted: true })
        } else if (block.type === "tool_use") {
          names.set(block.id, block.name)
          const sig = callSigs.get(block.id)
          content.push({
            type: "toolCall",
            id: block.id,
            name: block.name,
            arguments: block.input ?? {},
            ...(sig ? { thoughtSignature: sig } : {}),
          })
        }
      }
      if (!content.length) continue
      messages.push({
        role: "assistant",
        content,
        api: model.api,
        provider: model.provider,
        model: model.id,
        usage: zeroUsage(),
        stopReason: content.some(item => item.type === "toolCall") ? "toolUse" : "stop",
        timestamp: now,
      })
      continue
    }
    let user = []
    const flush = () => {
      if (user.length) messages.push({ role: "user", content: user, timestamp: now })
      user = []
    }
    for (const block of blocks) {
      if (block.type === "tool_result") {
        flush()
        messages.push({
          role: "toolResult",
          toolCallId: block.tool_use_id,
          toolName: names.get(block.tool_use_id) ?? "",
          content: await contentOf(block.content),
          isError: Boolean(block.is_error),
          timestamp: now,
        })
      } else if (block.type === "image") {
        const image = await imageOf(block)
        if (image) user.push(image)
      } else {
        const text = textOf(block)
        if (text !== undefined) user.push({ type: "text", text })
      }
    }
    flush()
  }
  const tools = (body.tools ?? [])
    .filter(tool => tool && tool.name && (tool.input_schema || !tool.type || tool.type === "custom"))
    .map(tool => ({
      name: tool.name,
      description: tool.description ?? "",
      parameters: tool.input_schema ?? { type: "object", properties: {} },
    }))
  return { ...(system ? { systemPrompt: system } : {}), messages, ...(tools.length ? { tools } : {}) }
}

export function levelOf(body, model, clamp) {
  if (!model.reasoning) return undefined
  const thinking = body.thinking
  const effort = body.output_config?.effort
  const validEffort = ["minimal", "low", "medium", "high", "xhigh", "max"].includes(effort) ? effort : undefined
  if (thinking?.type === "disabled" || (!thinking && !validEffort)) {
    if (model.thinkingLevelMap?.off !== null || !clamp) return undefined
    const level = clamp(model, "minimal")
    return level === "off" ? undefined : level
  }
  let level = validEffort
  if (!level) {
    if (thinking?.type === "enabled" && thinking.budget_tokens > 0) {
      const budget = thinking.budget_tokens
      level = budget <= 4096 ? "low" : budget <= 12000 ? "medium" : budget <= 24000 ? "high" : "xhigh"
    } else {
      level = "high"
    }
  }
  const clamped = clamp ? clamp(model, level) : level
  return clamped === "off" ? undefined : clamped
}

const STOP = { stop: "end_turn", length: "max_tokens", toolUse: "tool_use" }

function usageOf(usage) {
  return {
    input_tokens: usage?.input ?? 0,
    output_tokens: usage?.output ?? 0,
    cache_read_input_tokens: usage?.cacheRead ?? 0,
    cache_creation_input_tokens: usage?.cacheWrite ?? 0,
  }
}

function startUsage(events) {
  const start = events.find(event => event.type === "start")?.partial?.usage
  const prompt = events.map(event => event.partial?.usage ?? event.message?.usage)
    .find(usage => usage && (usage.input || usage.cacheRead || usage.cacheWrite))
  return usageOf({
    input: prompt?.input,
    cacheRead: prompt?.cacheRead,
    cacheWrite: prompt?.cacheWrite,
    output: start?.output,
  })
}

const sse = (type, data) => `event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`

export function statusOf(res, message) {
  if (res?.status >= 400) return res.status
  if (/prompt is too long|context (length|window)|too many tokens|maximum context/i.test(message)) return 400
  const match = /\b(4\d\d|5\d\d)\b/.exec(message)
  if (match) return Number(match[1])
  if (/not configured|no api key|unauthori[sz]ed|sign in|log ?in again|invalid_grant/i.test(message)) return 401
  if (/quota|rate.?limit|too many requests|usage limit/i.test(message)) return 429
  return 502
}

function errorType(status) {
  return {
    400: "invalid_request_error",
    401: "authentication_error",
    403: "permission_error",
    404: "not_found_error",
    413: "request_too_large",
    429: "rate_limit_error",
    529: "overloaded_error",
  }[status] ?? "api_error"
}

export function failure(status, message, headers = {}) {
  return new Response(JSON.stringify({ type: "error", error: { type: errorType(status), message } }), {
    status,
    headers: { "content-type": "application/json", ...headers },
  })
}

function keptHeaders(res) {
  const out = {}
  for (const [key, value] of Object.entries(res?.headers ?? {})) {
    if (/^(retry-after|x-ratelimit-|anthropic-ratelimit-)/i.test(key)) out[key] = String(value)
  }
  return out
}

function emptyMessage(message) {
  return !(message?.content ?? []).some(item =>
    (item.type === "text" && item.text)
    || (item.type === "thinking" && (item.thinking || item.thinkingSignature))
    || item.type === "toolCall")
}

// 观测某些只读流的 Pi 扩展吞掉的小体积 JSON 报错响应体，避免空成功掩盖限额或鉴权错误。
export const said = new AsyncLocalStorage()
let watching = false

export function watchFetch() {
  if (watching) return
  watching = true
  const previous = globalThis.fetch
  globalThis.fetch = Object.assign(function watchedFetch(input, init) {
    const store = said.getStore()
    const pending = previous(input, init)
    if (!store) return pending
    return pending.then(response => {
      if (/json|text\/plain/i.test(response.headers.get("content-type") ?? "")
        && Number(response.headers.get("content-length") ?? 0) <= 65536 && response.body) {
        store.body = response.clone().text().catch(() => "")
      }
      return response
    })
  }, previous)
}

async function whyOf(store) {
  if (!store?.body) return ""
  const text = await Promise.race([store.body, new Promise(resolve => setTimeout(() => resolve(""), 1000))])
  let parsed
  try { parsed = JSON.parse(text) } catch { return "" }
  const err = parsed?.error ?? parsed
  const msg = typeof err === "string" ? err : err?.message ?? err?.msg ?? parsed?.msg ?? parsed?.message ?? parsed?.detail
  if (typeof msg !== "string" || !msg) return ""
  const code = (typeof err === "object" ? err?.code : undefined) ?? parsed?.code
  return code === undefined || code === null || code === "" ? msg : `${msg} (${code})`
}

export async function answer(events, { model, stream, res, seen }) {
  const iterator = events[Symbol.asyncIterator]()
  const first = []
  for (;;) {
    const next = await iterator.next()
    if (next.done) break
    first.push(next.value)
    const type = next.value.type
    if (type === "error") {
      const msg = next.value.error?.errorMessage || "the request failed"
      if (next.value.reason === "aborted") return failure(499, msg)
      const status = statusOf(res(), msg)
      const detail = status === 400 && !/prompt is too long/i.test(msg) && /context|too long|too many tokens/i.test(msg)
        ? "prompt is too long: " + msg : msg
      return failure(status, detail, keptHeaders(res()))
    }
    if (type !== "start") break
  }
  const last = first.at(-1)
  if (last?.type === "done" && emptyMessage(last.message)) {
    const why = await whyOf(seen)
    if (why) return failure(statusOf(res(), why), why, keptHeaders(res()))
  }
  const id = "msg_pi_" + Math.random().toString(36).slice(2, 14)
  async function* all() {
    yield* first
    for (;;) {
      const next = await iterator.next()
      if (next.done) return
      yield next.value
    }
  }
  if (!stream) {
    const content = []
    let stop = "end_turn"
    let usage = usageOf()
    for await (const event of all()) {
      if (event.type === "error") {
        const msg = event.error?.errorMessage || "the request failed"
        return failure(statusOf(res(), msg), msg, keptHeaders(res()))
      }
      if (event.type !== "done") continue
      for (const item of event.message.content ?? []) {
        if (item.type === "text" && item.text) content.push({ type: "text", text: item.text })
        else if (item.type === "thinking") {
          if (item.redacted) content.push({ type: "redacted_thinking", data: item.thinkingSignature ?? "" })
          else if (item.thinking || item.thinkingSignature) {
            content.push({ type: "thinking", thinking: item.thinking ?? "", signature: item.thinkingSignature ?? "" })
          }
        } else if (item.type === "toolCall") {
          keepSig(item.id, item.thoughtSignature)
          content.push({ type: "tool_use", id: item.id, name: item.name, input: item.arguments ?? {} })
        }
      }
      stop = STOP[event.reason] ?? "end_turn"
      usage = usageOf(event.message.usage)
    }
    return new Response(
      JSON.stringify({ id, type: "message", role: "assistant", model, content, stop_reason: stop, stop_sequence: null, usage }),
      { status: 200, headers: { "content-type": "application/json" } },
    )
  }
  const encoder = new TextEncoder()
  const body = new ReadableStream({
    async start(controller) {
      const put = (type, data) => controller.enqueue(encoder.encode(sse(type, data)))
      put("message_start", {
        message: { id, type: "message", role: "assistant", model, content: [], stop_reason: null, stop_sequence: null, usage: startUsage(first) },
      })
      let index = -1
      const open = new Map()
      const begin = (ci, block) => {
        index += 1
        open.set(ci, index)
        put("content_block_start", { index, content_block: block })
        return index
      }
      const end = ci => {
        if (!open.has(ci)) return
        put("content_block_stop", { index: open.get(ci) })
        open.delete(ci)
      }
      try {
        for await (const event of all()) {
          switch (event.type) {
            case "text_start":
            case "thinking_start":
              break
            case "text_delta":
              if (!event.delta) break
              if (!open.has(event.contentIndex)) begin(event.contentIndex, { type: "text", text: "" })
              put("content_block_delta", { index: open.get(event.contentIndex), delta: { type: "text_delta", text: event.delta } })
              break
            case "text_end":
              end(event.contentIndex)
              break
            case "thinking_delta":
              if (!event.delta) break
              if (!open.has(event.contentIndex)) begin(event.contentIndex, { type: "thinking", thinking: "" })
              put("content_block_delta", { index: open.get(event.contentIndex), delta: { type: "thinking_delta", thinking: event.delta } })
              break
            case "thinking_end": {
              const part = event.partial?.content?.[event.contentIndex]
              if (part?.redacted) {
                end(event.contentIndex)
                if (part.thinkingSignature) begin(event.contentIndex, { type: "redacted_thinking", data: part.thinkingSignature })
                end(event.contentIndex)
                break
              }
              if (!open.has(event.contentIndex) && part?.thinkingSignature) begin(event.contentIndex, { type: "thinking", thinking: "" })
              if (open.has(event.contentIndex) && part?.thinkingSignature) {
                put("content_block_delta", { index: open.get(event.contentIndex), delta: { type: "signature_delta", signature: part.thinkingSignature } })
              }
              end(event.contentIndex)
              break
            }
            case "toolcall_end": {
              const call = event.toolCall
              keepSig(call.id, call.thoughtSignature)
              const blockIndex = begin(event.contentIndex, { type: "tool_use", id: call.id, name: call.name, input: {} })
              put("content_block_delta", { index: blockIndex, delta: { type: "input_json_delta", partial_json: JSON.stringify(call.arguments ?? {}) } })
              end(event.contentIndex)
              break
            }
            case "done":
              for (const ci of [...open.keys()]) end(ci)
              put("message_delta", { delta: { stop_reason: STOP[event.reason] ?? "end_turn", stop_sequence: null }, usage: usageOf(event.message?.usage) })
              put("message_stop", {})
              break
            case "error": {
              for (const ci of [...open.keys()]) end(ci)
              const msg = event.error?.errorMessage || "the request failed"
              put("error", { error: { type: errorType(statusOf(res(), msg)), message: msg } })
              break
            }
          }
        }
      } catch (error) {
        put("error", { error: { type: "api_error", message: String(error?.message ?? error) } })
      }
      controller.close()
    },
  })
  return new Response(body, { status: 200, headers: { "content-type": "text/event-stream", "cache-control": "no-cache" } })
}
