import assert from "node:assert/strict"
import { getEventListeners } from "node:events"
import { PassThrough } from "node:stream"
import test from "node:test"
import { scope, installFetch, cleanup, deferCleanup } from "../../desktop-tauri/src-tauri/server/src/server/core/plugin_host/script/host/fetch.mjs"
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

test("deferCleanup allows in-flight SWR usage refresh to finish, bounds leaks, and aborts on lifetime end", async () => {
  const input = new PassThrough()
  const stdin = Object.getOwnPropertyDescriptor(process, "stdin")
  const write = process.stdout.write
  const originalFetch = globalThis.fetch
  const closed = []
  const pendingOpens = new Map()
  const reads = new Map()
  let mode = "swr"
  Object.defineProperty(process, "stdin", { configurable: true, value: input })
  process.stdout.write = function(text, ...args) {
    if (typeof text !== "string" || !text.startsWith('{"id":')) return write.call(this, text, ...args)
    const frame = JSON.parse(text)
    if (frame.method === "script.http.open") {
      if (mode === "swr" || mode === "lifetime") {
        pendingOpens.set(frame.params.id, frame)
        return true
      }
      queueMicrotask(() => input.write(JSON.stringify({ id: frame.id, result: { id: frame.params.id, status: 200, headers: {} } }) + "\n"))
      return true
    }
    if (frame.method === "script.http.read") {
      if (mode === "leak") return true
      const count = reads.get(frame.params.id) ?? 0
      reads.set(frame.params.id, count + 1)
      const result = count === 0
        ? { data: Buffer.from('{"availableBalance":-34}').toString("base64"), done: false }
        : { data: "", done: true }
      queueMicrotask(() => input.write(JSON.stringify({ id: frame.id, result }) + "\n"))
      return true
    }
    if (frame.method === "script.http.close") {
      closed.push(frame.params.id)
      queueMicrotask(() => { if (!input.writableEnded) input.write(JSON.stringify({ id: frame.id, result: null }) + "\n") })
      return true
    }
    throw new Error(`Unexpected callback: ${frame.method}`)
  }
  const listening = listen(async () => {})
  installFetch()
  try {
    // 1. In-flight SWR refresh started before usage.query returns finishes reading after deferCleanup.
    mode = "swr"
    const lifetime1 = new AbortController()
    const call1 = makeCall(101)
    call1.lifetime = lifetime1.signal
    let backgroundRefresh
    try {
      await scope.run(call1, async () => {
        backgroundRefresh = fetch("https://example.invalid/points").then(res => res.json())
        while (pendingOpens.size === 0) await new Promise(resolve => setTimeout(resolve, 1))
        await deferCleanup(call1, 5000)
      })
      assert.equal(call1.closed, true)
      assert.equal(call1.resources.size, 1)
      assert.equal(closed.length, 0)
      assert.equal(getEventListeners(lifetime1.signal, "abort").length, 1)

      const [openFrame] = pendingOpens.values()
      pendingOpens.clear()
      input.write(JSON.stringify({ id: openFrame.id, result: { id: openFrame.params.id, status: 200, headers: {} } }) + "\n")
      const refreshed = await backgroundRefresh
      assert.deepEqual(refreshed, { availableBalance: -34 })
      assert.equal(call1.resources.size, 0)
      assert.equal(call1.localCleanups.size, 0)
      assert.equal(getEventListeners(lifetime1.signal, "abort").length, 0)
      assert.equal(closed.length, 1)
    } finally { forgetCall(call1.id) }

    // 2. Unread leaked response is cleaned up once the grace period expires.
    mode = "leak"
    const lifetime2 = new AbortController()
    const call2 = makeCall(102)
    call2.lifetime = lifetime2.signal
    try {
      const response = await scope.run(call2, () => fetch("https://example.invalid/leak"))
      const reader = response.body.getReader()
      await deferCleanup(call2, 40)
      assert.equal(call2.closed, true)
      assert.equal(call2.resources.size, 1)
      await assert.rejects(reader.read(), /context has ended/)
      reader.releaseLock()
      assert.equal(call2.resources.size, 0)
      assert.equal(call2.localCleanups.size, 0)
      assert.equal(getEventListeners(lifetime2.signal, "abort").length, 0)
    } finally { forgetCall(call2.id) }

    // 3. Host shutdown / package lifetime abort immediately cancels deferred in-flight refresh.
    mode = "lifetime"
    const lifetime3 = new AbortController()
    const call3 = makeCall(103)
    call3.lifetime = lifetime3.signal
    try {
      let pendingFetch
      await scope.run(call3, async () => {
        pendingFetch = fetch("https://example.invalid/shutdown")
        while (pendingOpens.size === 0) await new Promise(resolve => setTimeout(resolve, 1))
        await deferCleanup(call3, 5000)
      })
      lifetime3.abort(new Error("Package unloaded"))
      await assert.rejects(pendingFetch, /Package unloaded/)
      assert.equal(call3.resources.size, 0)
      assert.equal(call3.localCleanups?.size ?? 0, 0)
      assert.equal(getEventListeners(lifetime3.signal, "abort").length, 0)
      await new Promise(resolve => setTimeout(resolve, 10))
    } finally { forgetCall(call3.id) }
  } finally {
    input.end()
    await listening
    process.stdout.write = write
    Object.defineProperty(process, "stdin", stdin)
    globalThis.fetch = originalFetch
  }
})
