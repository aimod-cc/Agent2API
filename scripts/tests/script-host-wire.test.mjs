import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { once } from "node:events"
import test from "node:test"

const wire = new URL("../../desktop-tauri/src-tauri/server/src/server/core/plugin_host/script/host/wire.mjs", import.meta.url).href

async function receive(chunks, { bytewise = false } = {}) {
  const child = spawn(process.execPath, ["--input-type=module", "-e", `
    import { listen } from ${JSON.stringify(wire)}
    if (${bytewise}) {
      const chunks = []
      for await (const bytes of process.stdin) chunks.push(bytes)
      const input = Buffer.concat(chunks)
      Object.defineProperty(process, "stdin", { configurable: true, value: {
        async *[Symbol.asyncIterator]() {
          for (let i = 0; i < input.length; i++) yield input.subarray(i, i + 1)
        },
      } })
    }
    let copied = 0
    const concat = Buffer.concat
    Buffer.concat = function(parts, ...rest) {
      copied += parts.reduce((sum, part) => sum + part.length, 0)
      return concat.call(this, parts, ...rest)
    }
    const frames = []
    await listen(async frame => frames.push({ id: frame.id, length: frame.params?.text?.length }))
    process.stdout.write(JSON.stringify({ copied, frames }))
  `], { stdio: ["pipe", "pipe", "pipe"] })
  let output = "", errors = ""
  child.stdout.on("data", bytes => { output += bytes })
  child.stderr.on("data", bytes => { errors += bytes })
  const exited = once(child, "exit")
  for (const chunk of chunks) {
    if (!child.stdin.write(chunk)) await once(child.stdin, "drain")
  }
  child.stdin.end()
  const [code] = await exited
  assert.equal(code, 0, errors)
  return JSON.parse(output)
}

test("fragmented large requests require only linear buffer copying", async () => {
  const frame = Buffer.from(JSON.stringify({ id: 1, method: "conversation", params: { text: "x".repeat(6 * 1024 * 1024) } }) + "\n")
  const chunks = []
  for (let offset = 0; offset < frame.length; offset += 16384) chunks.push(frame.subarray(offset, offset + 16384))
  const result = await receive(chunks)
  assert.deepEqual(result.frames, [{ id: 1, length: 6 * 1024 * 1024 }])
  assert.ok(result.copied <= frame.length * 2, `copied ${result.copied} bytes for ${frame.length} input bytes`)
})

test("coalesced frames, blank lines and CRLF remain intact", async () => {
  const bytes = Buffer.from('\n{"id":1,"method":"ping","params":{"text":"中文"}}\r\n{"id":2,"method":"ping"}\n')
  const result = await receive([bytes])
  assert.deepEqual(result.frames, [{ id: 1, length: 2 }, { id: 2 }])
})

test("UTF-8 characters and line endings can split at every byte", async () => {
  const bytes = Buffer.from('\n{"id":1,"method":"ping","params":{"text":"中文"}}\r\n{"id":2,"method":"ping"}\n')
  const result = await receive([bytes], { bytewise: true })
  assert.deepEqual(result.frames, [{ id: 1, length: 2 }, { id: 2 }])
})
