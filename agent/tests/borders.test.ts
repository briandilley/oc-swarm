// Where file tools may go without asking. A server in here stands in for the worker and the
// helper, and each test has a sandbox of its own.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import { Effect } from "effect"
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
const HelperRequest = root.lookupType("swarm.v1.HelperRequest")
const HelperReply = root.lookupType("swarm.v1.HelperReply")

const SESSION = "0b9f6a52-3c1e-4d57-9a68-5f2e7c41d803"
/** Where this link leads. All other paths are what they seem. */
const LINK = "link"
const TARGET = "/home/agent/.ssh/key"

let workspace = "/workspace"
let running = true
const worker = net.createServer(async (socket: Socket) => {
  socket.on("error", () => {})
  const asked = socket[Symbol.asyncIterator]()
  await asked.next()
  if (!running) return void socket.end("HTTP/1.1 502 Bad Gateway\r\nx-swarm-problem: This sandbox isn't running.\r\n\r\n")
  socket.write("HTTP/1.1 200 Connection established\r\n\r\n")
  const { value } = await asked.next()
  const { resolve } = HelperRequest.decode(value.subarray(4)) as protobuf.Message & { resolve?: { path: string } }
  const answer = resolve
    ? { resolved: { path: resolve.path.endsWith(`/${LINK}`) ? TARGET : resolve.path, folder: false } }
    : { folders: { workspace, home: "/home/agent", programs: "/.swarm" } }
  const body = HelperReply.encode(HelperReply.create(answer)).finish()
  const size = Buffer.alloc(4)
  size.writeUInt32BE(body.length)
  socket.end(Buffer.concat([size, body]))
})

before(async () => {
  await new Promise<void>((resolve) => worker.listen(0, "127.0.0.1", resolve))
  process.env.http_proxy = `http://127.0.0.1:${(worker.address() as AddressInfo).port}`
})
after(() => worker.close())

const { borders, LEAVE_FOLDER } = await load()
/** Node can't read the daemon's files as they are, because they include those of the protocol. */
async function load(): Promise<typeof import("../src/borders")> {
  // In here, because it needs the packages.
  const outfile = here("../node_modules/.cache/borders-test.mjs")
  await build({
    entryPoints: [here("../src/borders.ts")],
    outfile,
    bundle: true,
    platform: "node",
    format: "esm",
    packages: "external",
    loader: { ".proto": "text" },
  })
  return import(outfile)
}

let sandboxes = 0
/** A session that works in this directory. Its owner allows nothing. */
async function sessionIn(directory: string) {
  type Event = { action: string; resources: string[]; effect: string; sessionID: string }
  let evaluate: (event: Event) => Effect.Effect<void> = () => Effect.die("no hook")
  const asked: string[] = []
  const context = {
    location: { directory, workspaceID: `wrk_${++sandboxes}` },
    tool: { hook: () => Effect.void },
    permission: {
      hook: (_: string, given: typeof evaluate) => Effect.sync(() => void (evaluate = given)),
      assert: ({ resources }: { resources: string[] }) =>
        Effect.suspend(() => {
          asked.push(...resources)
          return Effect.fail(new Error("refused"))
        }),
    },
  } as unknown as Parameters<Plugin["effect"]>[0]
  await Effect.runPromise(Effect.scoped(borders.effect(context)))
  /** What becomes of what OpenCode would do. */
  const decide = async (action: string, path: string, effect: string) => {
    const event = { action, resources: [path], effect, sessionID: "ses_1" }
    await Effect.runPromise(evaluate(event))
    return event.effect
  }
  return {
    asked,
    leave: () => decide(LEAVE_FOLDER, "/home/agent/*", "ask"),
    read: (path: string) => decide("read", path, "allow"),
  }
}

test("a session that has the whole workspace may go anywhere", async () => {
  for (const place of ["/workspace", "/srv/riley/workspace"]) {
    workspace = place
    const session = await sessionIn(place)
    assert.equal(await session.leave(), "allow")
    assert.equal(await session.read(LINK), "allow")
    assert.deepEqual(session.asked, [])
  }
  workspace = "/workspace"
})

for (const directory of [
  `/workspace/${SESSION}`,
  `/workspace/${SESSION}/project`,
  "/workspace/project",
  "/workspace/",
  "/",
  "/srv/riley/workspace",
])
  test(`its owner decides for one in ${directory}`, async () => {
    const session = await sessionIn(directory)
    assert.equal(await session.leave(), "ask")
    assert.equal(await session.read("file"), "allow")
    assert.deepEqual(session.asked, [])
    assert.equal(await session.read(LINK), "deny")
    assert.deepEqual(session.asked, ["/home/agent/.ssh/*"])
  })

/** Connections take real time, but hardly any. */
async function pass(seconds: number) {
  for (let passed = 0; passed < seconds; passed += 0.5) {
    for (let turn = 0; turn < 20; turn++) await new Promise(setImmediate)
    mock.timers.tick(500)
  }
  for (let turn = 0; turn < 20; turn++) await new Promise(setImmediate)
}

for (const back of [true, false])
  test(`a sandbox that crashed ${back ? "comes back before anything is decided" : "leaves the decision to its owner in the end"}`, async () => {
    mock.timers.enable({ apis: ["Date", "setTimeout"] })
    try {
      const session = await sessionIn("/workspace")
      running = false
      const decided: string[] = []
      const all = [session.leave(), session.read(LINK)].map((one) => one.then((effect) => decided.push(effect)))
      await pass(100)
      assert.deepEqual(decided, [])
      running = back
      await pass(back ? 1 : 25)
      assert.deepEqual(decided.sort(), back ? ["allow", "allow"] : ["ask", "deny"].sort())
      await Promise.all(all)
    } finally {
      running = true
      mock.timers.reset()
    }
  })
