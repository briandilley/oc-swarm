// The list of shared models when something on the person's computer fails, without OpenCode.

import assert from "node:assert/strict"
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises"
import { createServer } from "node:http"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import { VERSION } from "../src/server.ts"

test("new models are offered even if the list can't be saved", async () => {
  const home = await mkdtemp(join(tmpdir(), "shared-list-"))
  const coder = { id: "c", name: "Coder", protocol: "messages", context: 65_536, longestAnswer: 8_192, tools: true, pictures: false }
  const server = createServer((_, response) => {
    response.setHeader("swarm-device-version", VERSION)
    response.end(JSON.stringify([coder]))
  })
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  const over = new AbortController()
  try {
    process.env.XDG_DATA_HOME = home
    const { register } = await import("../src/shared-models.ts")
    await mkdir(join(home, "oc-swarm"))
    const address = `http://127.0.0.1:${(server.address() as AddressInfo).port}`
    await writeFile(join(home, "oc-swarm", "device.json"), JSON.stringify({ server: address, username: "riley", token: "secret" }))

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
  } finally {
    over.abort()
    server.closeAllConnections()
    server.close()
    await rm(home, { recursive: true, force: true })
  }
})
