import assert from "node:assert/strict"
import { getEventListeners } from "node:events"
import { PassThrough } from "node:stream"
import test from "node:test"
import { scope, installFetch, cleanup } from "../../desktop-tauri/src-tauri/server/src/server/core/plugin_host/script/host/fetch.mjs"
import { listen, makeCall, forgetCall } from "../../desktop-tauri/src-tauri/server/src/server/core/plugin_host/script/host/wire.mjs"

test("request cleanup disposes unread and partially read HTTP responses", async () => {
  const input = new PassThrough()
  const stdin = Object.getOwnPropertyDescriptor(process, "stdin")
  const write = process.stdout.write
  const originalFetch = globalThis.fetch
  const closed = []
  Object.defineProperty(process, "stdin", { configurable: true, value: input })
  process.stdout.write = function(text, ...args) {
    if (typeof text !== "string" || !text.startsWith('{"id":')) return write.call(this, text, ...args)
    const frame = JSON.parse(text)
    let result
    if (frame.method === "script.http.open") result = { id: frame.params.id, status: 200, headers: {} }
    else if (frame.method === "script.http.read") result = { data: Buffer.from("chunk").toString("base64"), done: false }
    else if (frame.method === "script.http.close") { closed.push(frame.params.id); result = null }
    else throw new Error(`Unexpected callback: ${frame.method}`)
    queueMicrotask(() => input.write(JSON.stringify({ id: frame.id, result }) + "\n"))
    return true
  }
  const listening = listen(async () => {})
  installFetch()
  try {
    for (const partial of [false, true]) {
      const call = makeCall(partial ? 2 : 1)
      try {
        const response = await scope.run(call, () => fetch("https://example.invalid/stream"))
        const reader = response.body.getReader()
        if (partial) assert.equal(new TextDecoder().decode((await reader.read()).value), "chunk")
        assert.equal(call.resources.size, 1)
        await cleanup(call)
        assert.equal(call.resources.size, 0)
        assert.equal(call.localCleanups.size, 0)
        assert.equal(getEventListeners(call.signal, "abort").length, 0)
        await assert.rejects(reader.read(), /context has ended/)
        assert.equal(call.signal.aborted, false)
      } finally { forgetCall(call.id) }
    }
    assert.equal(closed.length, 2)
  } finally {
    input.end()
    await listening
    process.stdout.write = write
    Object.defineProperty(process, "stdin", stdin)
    globalThis.fetch = originalFetch
  }
})
