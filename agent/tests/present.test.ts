// When an agent may ask its AI service something. A server in here stands in for the worker,
// and time only passes when a test says so.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import { Effect, Exit } from "effect"
import { build } from "esbuild"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import net, { type AddressInfo, type Socket } from "node:net"
import { after, before, mock, test } from "node:test"
import { fileURLToPath } from "node:url"
import protobuf from "protobufjs"

const here = (path: string) => fileURLToPath(new URL(path, import.meta.url))
const proto = (name: string) => readFileSync(here(`../../crates/protocol/proto/swarm/v1/${name}.proto`), "utf8")
const { root } = protobuf.parse(proto("sandbox"))
protobuf.parse(proto("terminal"), root)
protobuf.parse(proto("ports"), root)
const HelperReply = root.lookupType("swarm.v1.HelperReply")

let state: "running" | "stopped" | "silent" = "running"
const open = new Set<Socket>()
const worker = net.createServer(async (socket) => {
  open.add(socket)
  socket.on("error", () => {}).on("close", () => open.delete(socket))
  if (state === "silent") return void socket.resume()
  const asked = socket[Symbol.asyncIterator]()
  await asked.next()
  if (state === "stopped") return void socket.end("HTTP/1.1 502 Bad Gateway\r\nx-swarm-problem: This sandbox isn't running.\r\n\r\n")
  socket.write("HTTP/1.1 200 Connection established\r\n\r\n")
  await asked.next()
  const body = HelperReply.encode(HelperReply.create({ resolved: { path: "/workspace", folder: true } })).finish()
  const size = Buffer.alloc(4)
  size.writeUInt32BE(body.length)
  socket.end(Buffer.concat([size, body]))
})

before(async () => {
  await new Promise<void>((resolve) => worker.listen(0, "127.0.0.1", resolve))
  process.env.http_proxy = `http://127.0.0.1:${(worker.address() as AddressInfo).port}`
  mock.timers.enable({ apis: ["Date", "setTimeout"] })
})
after(() => {
  mock.timers.reset()
  for (const socket of open) socket.destroy()
  worker.close()
})

/** Node can't read the daemon's files as they are, because they include those of the protocol. */
async function load(): Promise<typeof import("../src/present")> {
  // In here, because it needs the packages.
  const outfile = here("../node_modules/.cache/present-test.mjs")
  await build({
    entryPoints: [here("../src/present.ts")],
    outfile,
    bundle: true,
    platform: "node",
    format: "esm",
    packages: "external",
    loader: { ".proto": "text" },
  })
  return import(outfile)
}

const { present } = await load()

/** What runs before each request in one sandbox. */
async function check() {
  let hook: () => Effect.Effect<void> = () => Effect.die("no hook")
  const context = {
    location: { workspaceID: "wrk_1" },
    session: {
      hook: (name: string, given: typeof hook) =>
        Effect.sync(() => {
          assert.equal(name, "model.request")
          hook = given
        }),
    },
  } as unknown as Parameters<Plugin["effect"]>[0]
  await Effect.runPromise(Effect.scoped(present.effect(context)))
  return () => {
    const one = { over: false, exit: undefined as Exit.Exit<void> | undefined }
    void Effect.runPromiseExit(hook()).then((exit) => Object.assign(one, { over: true, exit }))
    return one
  }
}

const problem = ({ exit }: { exit: Exit.Exit<void> | undefined }) => (exit && Exit.isFailure(exit) ? String(exit.cause) : "")

/** Connections take real time, but hardly any. */
async function pass(seconds: number) {
  for (let passed = 0; passed < seconds; passed += 0.5) {
    for (let turn = 0; turn < 20; turn++) await new Promise(setImmediate)
    mock.timers.tick(500)
  }
  for (let turn = 0; turn < 20; turn++) await new Promise(setImmediate)
}

test("a request waits until the sandbox is back", async () => {
  const ask = await check()
  state = "running"
  const first = ask()
  await pass(1)
  assert.ok(first.exit && Exit.isSuccess(first.exit))

  state = "stopped"
  const second = ask()
  await pass(100)
  assert.equal(second.over, false)
  state = "running"
  await pass(1)
  assert.ok(second.exit && Exit.isSuccess(second.exit))

  // The time before that doesn't count any more.
  state = "stopped"
  const third = ask()
  await pass(100)
  assert.equal(third.over, false)
  state = "running"
  await pass(1)
  assert.ok(third.over)
})

for (const gone of ["stopped", "silent"] as const)
  test(`it ends after two minutes with a sandbox that is ${gone}`, async () => {
    const ask = await check()
    state = gone
    const subagent = ask()
    await pass(110)
    assert.equal(subagent.over, false)
    for (let waited = 0; waited < 35 && !subagent.over; waited++) await pass(1)
    assert.match(problem(subagent), /can't start again/)
    // The agent hears that its subagent failed, and doesn't wait as long again.
    const agent = ask()
    await pass(21)
    assert.match(problem(agent), /can't start again/)

    // A prompt that comes later gets the whole time.
    await pass(60)
    const later = ask()
    await pass(60)
    assert.equal(later.over, false)
    state = "running"
    await pass(21)
    assert.ok(later.exit && Exit.isSuccess(later.exit))
  })
