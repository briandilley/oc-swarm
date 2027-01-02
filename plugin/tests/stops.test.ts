import assert from "node:assert/strict"
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises"
import { createServer } from "node:http"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, before, test, type TestContext } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

type Answer = { status: number; body?: object; version?: number }

const home = await mkdtemp(join(tmpdir(), "oc-stops-"))
process.env.XDG_DATA_HOME = home
// They read where the account is when they start.
const { folder } = await import("../src/account.ts")
const { NOT_YET } = await import("../src/native-session.ts")
const { VERSION } = await import("../src/server.ts")
const { ago, Stops } = await import("../src/stops.ts")

/** What the server says to each stop, one after the other. The last one stays. `lost` ends the connection, also of
 * everything else once it is the last. */
let answers: (Answer | "lost")[] = []
let stops: { path: string; body: any }[] = []
let asked = 0
let now: object = { state: "working", waiting: [] }
const server = createServer(async (request, response) => {
  asked++
  let text = ""
  for await (const part of request) text += part
  const say = ({ status, body = {}, version = VERSION }: Answer) => {
    if (version) response.setHeader("swarm-device-version", version)
    response.writeHead(status).end(JSON.stringify(body))
  }
  const isStop = request.url!.endsWith("/stop")
  const answer = isStop && answers.length > 1 ? answers.shift()! : isStop || answers.length === 1 ? answers[0]! : { status: 200 }
  if (isStop) stops.push({ path: request.url!, body: text && JSON.parse(text) })
  if (answer === "lost") return void request.socket.destroy()
  say(isStop || answer.status === 401 || answer.status >= 500 ? answer : { status: 200, body: now, ...(answer.version !== undefined && { version: answer.version }) })
})

before(async () => {
  await new Promise<void>((ready) => server.listen(0, "127.0.0.1", ready))
  await mkdir(folder, { recursive: true, mode: 0o700 })
  const account = { server: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, username: "alex", token: "t" }
  await writeFile(join(folder, "device.json"), JSON.stringify(account), { mode: 0o600 })
})
after(async () => {
  server.closeAllConnections()
  server.close()
  await rm(home, { recursive: true })
})

/** One start of OpenCode. What it stored stays for the next. */
function start(context: TestContext, kept = new Map<string, unknown>()) {
  const left = new AbortController()
  context.after(() => left.abort())
  const said: { text: string; id: string }[] = []
  const opencode = {
    storage: {
      get: async (key: string) => structuredClone(kept.get(key)),
      set: async (key: string, value: unknown) => void kept.set(key, structuredClone(value)),
      remove: async (key: string) => void kept.delete(key),
      scan: async ({ prefix }: { prefix: string }) => ({
        entries: [...kept].filter(([key]) => key.startsWith(prefix)).map(([key, value]) => ({ key, value })),
      }),
    },
    session: {
      context: async () => [{ type: "user", id: "msg_1" }],
      synthetic: async (line: { text: string; id: string }) => void said.push(line),
    },
  }
  const stops = new Stops(opencode as never, left.signal)
  void stops.watch().catch(() => {})
  return { stops, said: () => said.map(({ text }) => text), kept, end: () => left.abort() }
}
const WHAT = { remote: "r-1", last: "p-2", seen: 7, prompts: ["p-1", "p-2"] }
const AGAIN = { lastPrompt: "p-2", ifNothingAfter: { seen: 7, prompts: ["p-1", "p-2"] } }
async function until(what: () => boolean) {
  // Some tests change the other clock.
  for (const end = performance.now() + 20_000; !what(); await sleep(50)) assert.ok(performance.now() < end, "never")
}

test("only a stop that is sent again says what it was about, and the session hears once of it", async (context) => {
  ;[answers, stops] = [["lost", "lost", "lost", { status: 200, body: { ends: null, late: false } }], []]
  const { stops: mine, said, kept } = start(context)
  assert.equal(await mine.stop("s-1", WHAT), undefined)
  assert.deepEqual(said(), [NOT_YET])
  await until(() => !mine.has("s-1"))
  assert.deepEqual(said(), [NOT_YET, "Your stop has arrived, and the agent stopped."])
  assert.deepEqual(stops[0]!.body, { lastPrompt: "p-2" })
  for (const { body } of stops.slice(1)) assert.deepEqual(body, AGAIN)
  assert.equal(kept.size, 0)
  // Nobody hears of one that arrives at once.
  assert.deepEqual(await mine.stop("s-1", WHAT), { ends: null, late: false })
  assert.equal(said().length, 2)
})

test("what a session says about a late stop is true", async (context) => {
  const cases: [about: string, answer: Answer, now: object, says: RegExp | undefined][] = [
    ["someone went on", { status: 200, body: { late: true } }, {}, /^Someone went on with this session after your stop, so the agent keeps working\.$/],
    ["done by itself", { status: 200, body: {} }, { state: "idle" }, /^Your stop has arrived\. The agent isn't working any more\.$/],
    ["offline", { status: 200, body: {} }, { stopping: true, offline: true }, /The machine is offline, and the agent stops there once it is back\.$/],
    ["deleted", { status: 404 }, {}, undefined],
    ["ended", { status: 409, body: { error: "Its machine is gone." } }, {}, /there was nothing to stop\. Its machine is gone\.$/],
    ["signed out", { status: 401 }, {}, /didn't arrive, and this computer isn't signed in .* Stop it on the web page/],
    ["not understood", { status: 422 }, {}, /^Your stop didn't arrive\. The agent may still be working\./],
    ["an older server", { status: 200, version: VERSION - 1 }, {}, /^Your stop may not have arrived\. The agent may still be working\./],
  ]
  for (const [about, answer, more, says] of cases) {
    now = { state: "working", waiting: [], ...more }
    ;[answers, stops] = [["lost", answer], []]
    const { stops: mine, said, kept, end } = start(context)
    // So that this doesn't know yet how old the server is, as after a restart.
    assert.equal(await mine.stop("s-1", WHAT), undefined, about)
    await until(() => !mine.has("s-1"))
    const [, last, ...rest] = said()
    if (says) assert.match(last!, says, about)
    else assert.equal(last, undefined, about)
    assert.deepEqual([rest, kept.size], [[], 0], about)
    if (answer.version) assert.equal(stops.length, 1, "it also stopped what came later")
    end()
  }
  now = { state: "working", waiting: [] }
  // Someone updates it, and this hears of that with its next answer.
  answers = [{ status: 200 }]
  assert.ok(await start(context).stops.stop("s-1", WHAT))
})

test("a stop goes on after a restart, and says from when it is", async (context) => {
  ;[answers, stops] = [["lost"], []]
  const first = start(context)
  await first.stops.stop("s-1", WHAT)
  first.end()
  const stored = first.kept.get("native-stop/s-1") as { at: number }
  stored.at -= 9 * 60 * 60_000
  const second = start(context, first.kept)
  await until(() => second.stops.has("s-1"))
  // OpenCode also runs the plugin for another folder.
  const other = start(context, first.kept)
  await until(() => other.stops.has("s-1"))
  answers = [{ status: 200, body: {} }]
  await until(() => !second.stops.has("s-1") && !other.stops.has("s-1"))
  const all = [...second.said(), ...other.said()]
  assert.deepEqual([...new Set(all)], ["Your stop from 9 hours ago has arrived now, and the agent stopped."])
  assert.deepEqual(stops.at(-1)!.body, AGAIN)
})

test("a server that always fails doesn't keep a stop forever, and a proxy does", async (context) => {
  context.mock.timers.enable({ apis: ["Date"], now: Date.now() })
  for (const [version, ends] of [[VERSION, true], [0, false]] as const) {
    ;[answers, asked] = [[{ status: 503, version }], 0]
    const { stops: mine, said, end } = start(context)
    assert.equal(await mine.stop("s-1", WHAT), undefined)
    await until(() => asked === 2)
    await sleep(500)
    context.mock.timers.setTime(Date.now() + 61 * 60_000)
    await until(() => asked === 3)
    await sleep(500)
    assert.equal(mine.has("s-1"), !ends)
    assert.equal(said().length, ends ? 2 : 1)
    assert.equal(said()[0], NOT_YET)
    end()
  }
})

test("a prompt goes after the stop before it, and not without it", async (context) => {
  ;[answers, stops] = [["lost"], []]
  const { stops: mine, said } = start(context)
  await mine.stop("s-1", WHAT)
  const open: string[] = []
  const goes = mine.before("s-1", new AbortController().signal, (text) => void open.push(text))
  await sleep(300)
  assert.ok(mine.has("s-1"))
  answers = [{ status: 200, body: {} }]
  await goes
  // In the answer to that prompt, because a line of its own would only come after it.
  assert.deepEqual([said(), open], [[NOT_YET], ["Your stop has arrived, and the agent stopped."]])

  answers = ["lost"]
  await mine.stop("s-1", WHAT)
  context.mock.timers.enable({ apis: ["Date"], now: Date.now() })
  const never = mine.before("s-1", new AbortController().signal)
  context.mock.timers.setTime(Date.now() + 3 * 60_000)
  await assert.rejects(never, /your prompt goes only after it\. Send it again once the connection is back\.$/)
  assert.ok(mine.has("s-1"))
})

test("how long ago something was", () => {
  const minute = 60_000
  const all = [1, 12 * minute, 90 * minute, 130 * minute, 24 * 60 * minute, 3 * 1_440 * minute].map((past) => ago(0, past))
  assert.deepEqual(all, ["1 minute ago", "12 minutes ago", "90 minutes ago", "2 hours ago", "24 hours ago", "3 days ago"])
})
