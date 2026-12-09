import assert from "node:assert/strict"
import { getEventListeners } from "node:events"
import { PassThrough } from "node:stream"
import test from "node:test"
import { scope, installFetch, cleanup } from "../../desktop-tauri/src-tauri/server/src/server/core/plugin_host/script/host/fetch.mjs"
import { listen, makeCall, forgetCall } from "../../desktop-tauri/src-tauri/server/src/server/core/plugin_host/script/host/wire.mjs"

test("HTTP responses close once on cleanup, EOF, cancellation, abort and read failure", async () => {
  const input = new PassThrough()
  const stdin = Object.getOwnPropertyDescriptor(process, "stdin")
  const write = process.stdout.write
  const originalFetch = globalThis.fetch
  const closed = []
  let scenario, reads
  Object.defineProperty(process, "stdin", { configurable: true, value: input })
  process.stdout.write = function(text, ...args) {
    if (typeof text !== "string" || !text.startsWith('{"id":')) return write.call(this, text, ...args)
    const frame = JSON.parse(text)
    let result
    if (frame.method === "script.http.open") result = { id: frame.params.id, status: scenario === "no-content" ? 204 : 200, headers: {} }
    else if (frame.method === "script.http.read") result = { data: Buffer.from("chunk").toString("base64"), done: scenario === "eof" && reads++ > 0 }
    else if (frame.method === "script.http.close") { closed.push(frame.params.id); result = null }
    else throw new Error(`Unexpected callback: ${frame.method}`)
    const error = frame.method === "script.http.read" && scenario === "read-error" ? { message: "Upstream read failed" } : undefined
    queueMicrotask(() => input.write(JSON.stringify({ id: frame.id, result, error }) + "\n"))
    return true
  }
  const listening = listen(async () => {})
  installFetch()
  try {
    const scenarios = ["unread", "partial", "eof", "cancel", "abort", "head", "no-content", "read-error"]
    for (const [index, current] of scenarios.entries()) {
      scenario = current
      reads = 0
      const call = makeCall(index + 1)
      try {
        const response = await scope.run(call, () => fetch("https://example.invalid/stream", { method: scenario === "head" ? "HEAD" : "GET" }))
        if (scenario === "head" || scenario === "no-content") {
          assert.equal(response.body, null)
        } else if (scenario === "eof") {
          assert.equal(await response.text(), "chunk")
        } else if (scenario === "cancel") {
          await response.body.cancel()
        } else if (scenario === "abort") {
          call.controller.abort(new Error("Caller cancelled"))
          await assert.rejects(response.text(), /Caller cancelled/)
        } else if (scenario === "read-error") {
          await assert.rejects(response.text(), /Upstream read failed/)
        } else {
          const reader = response.body.getReader()
          if (scenario === "partial") assert.equal(new TextDecoder().decode((await reader.read()).value), "chunk")
          assert.equal(call.resources.size, 1)
          await cleanup(call)
          await assert.rejects(reader.read(), /context has ended/)
          reader.releaseLock()
        }
        assert.equal(call.resources.size, 0)
        assert.equal(call.localCleanups.size, 0)
        assert.equal(getEventListeners(call.signal, "abort").length, 0)
        await cleanup(call)
        assert.equal(call.resources.size, 0)
        assert.equal(call.localCleanups.size, 0)
        assert.equal(call.signal.aborted, scenario === "abort")
      } finally { forgetCall(call.id) }
    }
    assert.equal(closed.length, scenarios.length)
    assert.equal(new Set(closed).size, scenarios.length)
  } finally {
    input.end()
    await listening
    process.stdout.write = write
    Object.defineProperty(process, "stdin", stdin)
    globalThis.fetch = originalFetch
  }
})
