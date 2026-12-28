// The list of shared models, without OpenCode or a swarm.

import assert from "node:assert/strict"
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises"
import { createServer } from "node:http"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import { VERSION } from "../src/server.ts"

// The plugin's folder, which it reads once.
const home = await mkdtemp(join(tmpdir(), "shared-list-"))
process.env.XDG_DATA_HOME = home
after(() => rm(home, { recursive: true, force: true }))

/** Has Riley signed in to a server that always gives the same answer. */
async function withServer(answer: object, use: () => Promise<void>) {
  const server = createServer((_, response) => {
    response.setHeader("swarm-device-version", VERSION)
    response.end(JSON.stringify(answer))
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  try {
    await mkdir(join(home, "oc-swarm"), { recursive: true })
    const address = `http://127.0.0.1:${(server.address() as AddressInfo).port}`
    await writeFile(join(home, "oc-swarm", "device.json"), JSON.stringify({ server: address, username: "riley", token: "secret" }), { mode: 0o600 })
    await use()
  } finally {
    server.closeAllConnections()
    server.close()
  }
}

test("a local agent names shared models as people do", async () => {
  const { modelFor } = await import("../src/named.ts")
  const [coder, writer] = ["0b9f3c1e-0000-4000-8000-000000000001", "0b9f3c1e-0000-4000-8000-000000000002"]
  const shared = { id: "s", name: "Shared local models", machines: ["m"] }
  await withServer([{ id: coder, name: "Coder" }, { id: writer, name: "Writer" }], async () => {
    assert.equal(await modelFor(shared, "writer", []), writer)
    assert.equal(await modelFor(shared, coder, []), coder)
    // It hears the names, and no IDs that nobody can tell apart.
    for (const wrong of ["", "Painter"]) await assert.rejects(modelFor(shared, wrong, []), /This AI connection has: Coder, Writer\.$/)
    assert.equal(await modelFor(shared, "", [{ aiConnectionId: "s", model: coder } as never]), coder)
  })
  // Others may have more models than they list.
  await withServer([{ id: "gpt-a", name: "GPT A" }], async () => {
    assert.equal(await modelFor({ id: "p", name: "My plan", machines: ["m"] }, "gpt-new", []), "gpt-new")
    await assert.rejects(modelFor({ id: "w", name: "Work" }, "", []), /This AI connection has: gpt-a\.$/)
  })
})

test("new models are offered even if the list can't be saved", async () => {
  const coder = { id: "c", name: "Coder", protocol: "messages", context: 65_536, longestAnswer: 8_192, tools: true, pictures: false }
  const over = new AbortController()
  await withServer([coder], async () => {
    const { register } = await import("../src/shared-models.ts")
    let offered: string[] = []
    let offer = (_: object) => {}
    const editor = { add: ({ models }: { models: { name: string }[] }) => void (offered = models.map(({ name }) => name)) }
    const failing = async () => {
      throw new Error("the disk is full")
    }
    const context = {
      location: { directory: home },
      storage: { get: async () => undefined, set: failing },
      session: { hook: async () => {} },
      aisdk: { hook: async () => {} },
      event: { subscribe: async function* () {} },
      provider: {
        transform: async (change: typeof offer) => (offer = change)(editor),
        reload: async () => offer(editor),
      },
    }
    await register(context as never, over.signal)
    for (const deadline = Date.now() + 5_000; !offered.length && Date.now() < deadline; ) await sleep(20)
    assert.deepEqual(offered, ["Coder"])
  }).finally(() => over.abort())
})
