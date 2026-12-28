// Sends a file before its prompt while the connection breaks and the computer sleeps. The clock is the test's own.

import assert from "node:assert/strict"
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, test } from "node:test"
import { setImmediate as soon } from "node:timers/promises"

// Before the plugin looks where the account of this computer is.
const home = await mkdtemp(join(tmpdir(), "swarm-upload-"))
const usual = process.env.XDG_DATA_HOME
process.env.XDG_DATA_HOME = home
const { upload } = await import("../src/remote.ts")
if (usual === undefined) delete process.env.XDG_DATA_HOME
else process.env.XDG_DATA_HOME = usual
after(() => rm(home, { recursive: true, force: true }))

test("a file that had to be sent again doesn't take its prompt along much later", async ({ mock }) => {
  await mkdir(join(home, "oc-swarm"))
  const account = { server: "https://swarm.example", username: "riley", token: "t" }
  await writeFile(join(home, "oc-swarm", "device.json"), JSON.stringify(account), { mode: 0o600 })
  mock.timers.enable({ apis: ["setTimeout", "setInterval", "Date"], now: 1_000_000 })
  /** How long each upload takes, and whether it arrives. */
  let uploads: [number, boolean][] = []
  let tries = 0
  mock.method(globalThis, "fetch", async () => {
    tries += 1
    const [takes, arrives] = uploads.shift() ?? [0, false]
    if (takes) await new Promise((done) => setTimeout(done, takes))
    if (!arrives) throw new TypeError("no connection")
    return Response.json({}, { headers: { "swarm-device-version": "1000" } })
  })
  let said: string | undefined
  /** Reading the account takes real time, so this waits for each try. */
  const tried = async (count: number) => {
    while (tries < count && said === undefined) {
      mock.timers.tick(100)
      await soon()
    }
    for (let turn = 0; turn < 20; turn += 1) await soon()
  }
  const send = async (...all: typeof uploads) => {
    uploads = all
    tries = 0
    said = undefined
    const file = { id: "f", name: "a.log", contents: new Uint8Array(5) }
    upload(file, new AbortController().signal).then(
      () => (said = "goes"),
      ({ message }: Error) => (said = message),
    )
    await tried(1)
  }
  const result = async () => {
    for (let step = 0; said === undefined && step < 10_000; step += 1) {
      mock.timers.tick(100)
      await soon()
    }
    return said
  }
  const sleeps = () => mock.timers.setTime(Date.now() + 10 * 60 * 60_000)
  const lost = "The connection was lost before a.log arrived, so your prompt wasn't sent either. Send it again."

  // A moment without the server, and a large file that takes its time.
  await send([0, false], [0, true])
  assert.equal(await result(), "goes")
  await send([300_000, true])
  assert.equal(await result(), "goes")

  // The laptop slept before the next try, and would find the server at once.
  await send([0, false], [0, true])
  sleeps()
  assert.equal(await result(), lost)
  assert.equal(tries, 1)

  // It slept during the first one.
  await send([1_000, false], [0, true])
  sleeps()
  assert.equal(await result(), lost)
  assert.equal(tries, 1)

  // The server stays away. Then the second try takes too long.
  await send()
  assert.equal(await result(), lost)
  await send([0, false], [130_000, true])
  assert.equal(await result(), lost)
  assert.equal(tries, 2)
})
