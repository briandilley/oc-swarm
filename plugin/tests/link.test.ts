import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { join } from "node:path"
import { beforeEach, type TestContext, test } from "node:test"
import { setImmediate as soon } from "node:timers/promises"

import { add, type Conversation, EMPTY, follow, wanted } from "../src/conversation.ts"
import { Link, Pace } from "../src/link.ts"
import { needsApproval, sessions } from "../src/server.ts"
import { Swarm } from "../src/swarm.ts"

let shown: boolean[]
let link: Link
beforeEach(() => {
  shown = []
  link = new Link((lost) => shown.push(lost))
})

const START = 1_000_000
/** Has the test decide how time passes. Returns what lets some of it pass. */
function clock({ mock }: TestContext) {
  mock.timers.enable({ apis: ["setTimeout", "setInterval", "Date"], now: START })
  return async (milliseconds: number) => {
    for (let step = 0; step < milliseconds; step += 100) {
      mock.timers.tick(100)
      await soon()
    }
  }
}

test("only an interruption that lasts is shown, until something arrives", async (context) => {
  const pass = clock(context)
  link.failed(Date.now())
  await pass(4_000)
  link.reached()
  await pass(20_000)
  assert.deepEqual(shown, [])

  link.failed(Date.now())
  await pass(4_000)
  link.failed(Date.now())
  await pass(3_000)
  assert.deepEqual(shown, [true])
  link.reached()
  assert.deepEqual(shown, [true, false])

  // A slow request that fails says little while others work.
  const started = Date.now()
  await pass(60_000)
  link.reached()
  link.failed(started)
  await pass(1_000)
  link.reached()
  assert.deepEqual(shown, [true, false])
})

test("attempts get rarer, not all clients try together, and a reason to hurry starts over", async (context) => {
  const pass = clock(context)
  const left = new AbortController()
  const attempts = async (chance: number) => {
    context.mock.method(Math, "random", () => chance)
    const pace = new Pace(link, 250, 15_000)
    const waits: number[] = []
    for (let attempt = 0; attempt < 9; attempt += 1) {
      const before = Date.now()
      const rested = pace.rest(attempt === 0, left.signal)
      let over = false
      void rested.then(() => (over = true))
      while (!over) await pass(100)
      waits.push(Date.now() - before)
    }
    return waits
  }
  assert.deepEqual(await attempts(0), [300, 500, 1_000, 2_000, 4_000, 8_000, 15_000, 15_000, 15_000])
  assert.deepEqual((await attempts(0.99)).slice(-1), [22_500])

  link.failed(Date.now())
  const pace = new Pace(link, 250, 15_000)
  for (let attempt = 0; attempt < 8; attempt += 1) {
    const rested = pace.rest(false, left.signal)
    await pass(23_000)
    await rested
  }
  let tries = 0
  const trying = async () => {
    while (!left.signal.aborted) {
      await pace.rest(false, left.signal)
      tries += 1
    }
  }
  void trying()
  // Typing isn't a new reason with each key.
  for (let key = 0; key < 10; key += 1) {
    link.hurry()
    await pass(100)
  }
  assert.ok(tries >= 1 && tries <= 2, String(tries))
  left.abort()
  await pass(100)
})

test("a key that is pressed during an attempt counts for the wait after it", async (context) => {
  const pass = clock(context)
  const left = new AbortController()
  context.mock.method(Math, "random", () => 0)
  const pace = new Pace(link, 5_000, 60_000)
  link.failed(Date.now())
  const wait = async () => {
    const [before, rested] = [Date.now(), pace.rest(false, left.signal)]
    let over = false
    void rested.then(() => (over = true))
    while (!over) await pass(100)
    return Date.now() - before
  }
  assert.deepEqual([await wait(), await wait()], [10_000, 20_000])
  await pass(3_000)
  link.hurry()
  await pass(7_000)
  assert.equal(await wait(), 5_000)
  // Only once.
  await pass(10_000)
  assert.equal(await wait(), 10_000)
})

test("after sleeping, everything is asked again at once and nothing looks lost", async (context) => {
  const pass = clock(context)
  const left = new AbortController()
  link.watchClock(left.signal)
  let ended = 0
  link.follow(() => (ended += 1))
  await pass(10_000)
  assert.equal(ended, 0)
  let rested = false
  void link.rest(3_600_000, left.signal).then(() => (rested = true))
  link.failed(Date.now())
  await pass(1_000)
  context.mock.timers.reset()
  // The timers from before the reset are gone, so this one stands for all that are late.
  context.mock.timers.enable({ apis: ["Date", "setTimeout"], now: START + 8 * 3_600_000 })
  link.failed(START)
  await soon()
  assert.deepEqual([ended, rested, shown], [1, true, []])
  left.abort()
})

/** Doesn't answer until this ends it. */
const silent = (signal: AbortSignal) =>
  new Promise<never>((_, reject) => signal.addEventListener("abort", () => reject(signal.reason)))

test("someone who waits for an answer gets it, also when it has to be asked for again", async ({ mock }) => {
  const swarm = new Swarm({} as ConstructorParameters<typeof Swarm>[0])
  let asked = 0
  mock.method(globalThis, "fetch", (_: string, { signal }: { signal: AbortSignal }) => {
    asked += 1
    return asked === 1 ? silent(signal) : Promise.resolve(Response.json([], { headers: { "swarm-device-version": "1000" } }))
  })
  const answer = swarm["request"]({ server: "https://swarm.example", username: "riley", token: "t" }, sessions)
  swarm.link.failed(Date.now())
  swarm.link.reached()
  assert.deepEqual(await answer, [])
  assert.equal(asked, 2)
})

test("a device that was approved for ports isn't approved again for shared addresses", async ({ mock }) => {
  for (const [version, before, needs] of [[8, undefined, true], [8, 6, true], [8, 7, false], [8, 8, false], [7, 7, false]] as const) {
    const server = "https://updated.example"
    mock.method(globalThis, "fetch", async () => Response.json([], { headers: { "swarm-device-version": String(version) } }))
    await sessions({ server, token: "t" })
    assert.equal(needsApproval(server, before), needs, `${version} ${before}`)
  }
})

test("files that had to be sent again don't take their prompt along much later", async (context) => {
  const pass = clock(context)
  const swarm = new Swarm({} as ConstructorParameters<typeof Swarm>[0])
  const access = { server: "https://swarm.example", username: "riley", token: "t" }
  context.mock.method(swarm, "ask", (request: Parameters<typeof swarm.ask>[0]) => swarm["request"](access, request))
  /** How long each upload takes, and whether it arrives. */
  let uploads: [number, boolean][]
  let isThere = true
  context.mock.method(globalThis, "fetch", async (_: string, { method }: { method: string }) => {
    const [takes, arrives] = method === "PUT" ? uploads.shift()! : [0, isThere]
    if (takes) await new Promise((done) => setTimeout(done, takes))
    if (!arrives) throw new TypeError("no connection")
    return Response.json([], { headers: { "swarm-device-version": "1000" } })
  })
  const send = (...all: typeof uploads) => {
    uploads = all
    swarm.files["setAdded"](new Map([["s", [{ id: "f", name: "a.log", contents: new Uint8Array(5), together: "t" }]]]))
    return swarm["sendFiles"]("s").then(() => "goes", ({ message }: Error) => message)
  }
  const later = "The connection was lost before this was sent. Press enter to send it."

  // A moment without the server, and a large file that takes its time.
  let result = send([0, false], [0, true])
  await pass(5_000)
  assert.equal(await result, "goes")
  result = send([300_000, true])
  await pass(301_000)
  assert.equal(await result, "goes")

  // The laptop slept meanwhile, and finds the server at once.
  result = send([0, false], [0, true])
  await pass(200)
  context.mock.timers.setTime(Date.now() + 10 * 60 * 60_000)
  await pass(5_000)
  assert.equal(await result, later)
  assert.equal(uploads!.length, 1)
  assert.equal(swarm.files.all("s").length, 1)

  // It stays away. Then the second try takes too long.
  isThere = false
  result = send([0, false])
  await pass(150_000)
  assert.equal(await result, later)
  isThere = true
  result = send([0, false], [130_000, true])
  await pass(140_000)
  assert.equal(await result, later)
  assert.equal(swarm.files.all("s").length, 1)
})

test("files and prompts don't take a connection from before another network", () => {
  const plugin = join(import.meta.dirname, "..")
  // Has OpenCode run a program instead of itself.
  const env = { ...process.env, BUN_BE_BUN: "1" }
  const said = execFileSync(join(plugin, "node_modules/.bin/opencode"), ["run", join(plugin, "tests/pool.ts")], { env, encoding: "utf8" })
  assert.equal(said, "the file arrived\nthe prompt arrived\n")
})

test("a conversation that is asked for again doesn't end what works", async (context) => {
  const pass = clock(context)
  const left = new AbortController()
  let asked = 0
  const open = (_: number, signal: AbortSignal) => {
    asked += 1
    return silent(signal)
  }
  void follow(open, link, left.signal, () => {})
  link.failed(Date.now())
  await pass(1_000)
  // From after the trouble began, so it still gets its answer.
  let ended = 0
  link.follow(() => (ended += 1))
  link.reached()
  await pass(1_000)
  assert.equal(asked, 2)
  link.reached()
  assert.equal(ended, 0)
  left.abort()
  await pass(100)
})

/** Follows a session that the test sends in parts. Each part ends the connection. */
async function followed(parts: unknown[][]) {
  const left = new AbortController()
  const asked: number[] = []
  let all: Conversation = EMPTY
  const open = async (after: number) => {
    asked.push(after)
    const lines = parts.shift()
    if (!lines) {
      left.abort()
      throw new Error("over")
    }
    return (async function* () {
      for (const line of lines) yield [line]
    })()
  }
  await follow(open, link, left.signal, (change) => (all = change(all)))
  return { asked, all }
}

test("a session continues after the last entry, and nothing in it is there twice", async () => {
  const text = (number: number, id: string) => ({ type: "text", number, id, text: id })
  const { asked, all } = await followed([
    [{ type: "prompt", number: 1, id: "p", text: "Go" }, { type: "started", number: 2 }, { type: "writing", texts: [{ id: "a", text: "Half of" }] }],
    // The connection was lost in the middle of a text, which the agent then began again.
    [{ type: "started", number: 2 }, text(3, "b"), text(3, "b"), { type: "ready" }, { type: "writing", texts: [] }],
    [text(3, "b"), { type: "asks", number: 4, id: "q", tool: "t", name: "shell", input: {}, similar: [], subagent: false }],
    [{ type: "asks", number: 4, id: "q", tool: "t", name: "shell", input: {}, similar: [], subagent: false }, { type: "ended", number: 5 }],
  ])
  assert.deepEqual(asked, [0, 2, 3, 4, 5])
  assert.deepEqual(all.items.map(({ id }) => id), ["p", "b", "q"])
  assert.equal(all.working, false)
})

test("what only a newer server says changes nothing", async () => {
  const known = [
    { type: "prompt", number: 1, id: "p", text: "Go" },
    { type: "writing", texts: [{ id: "a", text: "Half of" }] },
    { type: "tool", number: 2, id: "t", name: "shell" },
  ]
  const newer = { type: "from a newer server", place: 2 }
  const { all } = await followed([known.flatMap((one) => [newer, one, newer])])
  assert.deepEqual(all, (await followed([known])).all)
  // OpenCode's own sessions take each entry as it comes.
  assert.deepEqual(add(all, [newer as never]), all)
})

test("pictures that the AI service refused aren't called shown, unless it wasn't about them", async () => {
  const prompt = (number: number, id: string) => ({
    type: "prompt",
    number,
    id,
    text: "Look",
    files: [
      { name: "a.png", bytes: 5, picture: "shown" },
      { name: "b.png", bytes: 5, picture: "large" },
      { name: "c.txt", bytes: 5, picture: "painted" },
      { name: 7 },
    ],
  })
  const left = { type: "retry", problem: "Can't see", pictures: true }
  const { all } = await followed([
    [
      prompt(1, "first"),
      { type: "text", number: 2, id: "one", text: "I see" },
      prompt(3, "second"),
      { ...left, number: 4 },
      { type: "text", number: 5, id: "two", text: "I can't see" },
      prompt(6, "third"),
      { ...left, number: 7 },
      { type: "ended", number: 8, problem: "No money left" },
    ],
  ])
  const pictures = all.items.flatMap((item) => (item.kind === "prompt" ? [item.files.map(({ picture }) => picture)] : []))
  assert.deepEqual(pictures, [
    ["shown", "large", undefined],
    ["refused", "large", undefined],
    ["shown", "large", undefined],
  ])
  assert.deepEqual(
    all.items.map(({ kind }) => kind),
    ["prompt", "text", "prompt", "retry", "text", "prompt", "ended"],
  )
})

test("what a newer server sends is left out, and nobody can allow what they can't see", async () => {
  const asks = { type: "asks", tool: "t", name: "shell", input: { command: "ls" }, similar: ["ls *"], subagent: false }
  const where = { device: "Lap\ntop", server: "Browser", does: "open", shortened: true }
  const { all } = await followed([
    [
      null,
      7,
      ["text"],
      { type: "constructor", id: "x" },
      { type: "retry", number: 1, problem: "Busy" },
      { type: "hologram", number: 2, id: "h" },
      { type: "text", number: 3, id: "t", text: 5 },
      { type: "writing", texts: "none" },
      { ...asks, number: 4, id: "known", since: "yesterday" },
      { ...asks, number: 5, id: "another kind", kind: "lend" },
      { ...asks, number: 6, id: "no input", input: null },
      { ...asks, number: 7, id: "strange input", input: "ls" },
      { ...asks, number: 8, id: "strange pattern", similar: [{ any: true }] },
      { ...asks, number: 10, id: "shared", kind: "shared", similar: [], ...where },
      { ...asks, number: 11, id: "shared from somewhere", kind: "shared", ...where, device: null },
      { type: "settled", number: 12, id: "known", answer: "later" },
      { ...asks, number: 13, id: "shared from the web", kind: "shared", ...where, address: "https://mcp.exa\u202emple.com" },
      { ...asks, number: 14, id: "strange address", kind: "shared", ...where, address: ["https://mcp.example.com"] },
    ],
  ])
  const questions = all.items.flatMap((item) => (item.kind === "question" ? [[item.id, item.unknown, item.similar]] : []))
  assert.deepEqual(questions, [
    ["known", undefined, ["ls *"]],
    ["another kind", true, []],
    ["no input", true, []],
    ["strange input", true, []],
    ["strange pattern", true, []],
    ["shared", undefined, []],
    ["shared from somewhere", true, []],
    ["shared from the web", undefined, ["ls *"]],
    ["strange address", true, []],
  ])
  assert.equal(all.items.length, 9)
  const about = (id: string) => {
    const shared = all.items.find((item) => item.kind === "question" && item.id === id)
    assert.ok(shared?.kind === "question")
    return wanted(shared)
  }
  const { title } = about("shared")
  assert.equal(title, "The agent wants to use “open” on “Lap⟨U+000A⟩top”")
  assert.match(about("shared").about!, /MCP server “Browser”, .* outside the sandbox\. The input is shortened here/)
  assert.match(
    about("shared from the web").about!,
    /MCP server “Browser” at https:\/\/mcp\.exa⟨U\+202E⟩mple\.com, .* can do what you can do at that address\. The input is shortened/,
  )

  // Names can't say something else than what they are, or keep the rest away.
  const own = { kind: "question" as const, id: "own", tool: "t", input: {}, similar: [], subagent: true, name: "read” or “write" }
  assert.equal(wanted(own).title, "A subagent wants to use “read⟨U+201D⟩ or ⟨U+201C⟩write”")
  assert.equal(wanted(own).about, undefined)
  const [does, server, device] = ["\n", "s", "d"].map((one) => one.repeat(60) + "end")
  const long = wanted({ ...own, shared: { does: does!, server: server!, device: device!, shortened: false } })
  assert.equal(long.title, `A subagent wants to use “${"⟨U+000A⟩".repeat(7)}…” on “${"d".repeat(60)}…”`)
  assert.deepEqual(long.about!.split("\n"), [
    `This is a tool of the MCP server “${"s".repeat(60)}…”, which you share from there. It works outside the sandbox.`,
    `The whole name of the tool: “${"⟨U+000A⟩".repeat(60)}end”`,
    `The whole name of the MCP server: “${server}”`,
    `The whole name of the device: “${device}”`,
  ])
})
