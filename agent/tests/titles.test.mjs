// That every session gets its title, with the real OpenCode and a stand-in for an AI service.

import assert from "node:assert/strict"
import { mkdirSync, mkdtempSync, rmSync } from "node:fs"
import http from "node:http"
import net from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, before, beforeEach, test } from "node:test"
import { fileURLToPath } from "node:url"

import { OpenCode } from "@opencode/sdk/effect"
import { Effect, Scope, Stream } from "effect"
import { build } from "esbuild"

const CONNECTION = "33333333-3333-4333-8333-333333333333"
/** How often OpenCode may save each title at once before this says that it never drops any. */
const MOST_BATCHES = 50

const home = mkdtempSync(join(tmpdir(), "titles-"))
const project = join(home, "project")
const built = fileURLToPath(new URL("../node_modules/.swarm-titles/", import.meta.url))
const run = (effect) => Effect.runPromise(effect)
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
let opencode
let model
let log = ""
/** What the service answers to each request for a title of the running test, in this order. */
let titles
/** How many it got. */
let asked
/** Holds back its replies to agents until this is over. */
let held

// OpenCode runs in here. Nothing of it may leave this computer.
const { connect } = net.Socket.prototype
net.Socket.prototype.connect = function (...given) {
  const [{ host = "localhost", path }] = Array.isArray(given[0]) ? given[0] : net._normalizeArgs(given)
  if (path || ["127.0.0.1", "::1", "localhost"].includes(host)) return connect.apply(this, given)
  return this.destroy(new Error(`Tests can't connect to ${host}`))
}

const service = http.createServer(async (request, response) => {
  let text = ""
  for await (const part of request) text += part
  const isTitle = !JSON.parse(text).tools
  const content = isTitle ? await titles(++asked) : "Done"
  if (!isTitle) await held
  const send = (delta, finish_reason = null) => {
    const usage = finish_reason ? { prompt_tokens: 10, completion_tokens: 1, total_tokens: 11 } : undefined
    const choices = [{ index: 0, delta, finish_reason }]
    response.write(`data: ${JSON.stringify({ id: "x", created: 1, model: "small", object: "chat.completion.chunk", choices, usage })}\n\n`)
  }
  response.writeHead(200, { "content-type": "text/event-stream" })
  send({ content })
  send({}, "stop")
  response.end("data: [DONE]\n\n")
})

before(async () => {
  process.env.HOME = home
  for (const name of ["DATA", "CONFIG", "CACHE", "STATE"]) process.env[`XDG_${name}_HOME`] = join(home, name)
  mkdirSync(project)
  await build({
    entryPoints: ["connections", "titles"].map((name) => fileURLToPath(new URL(`../src/${name}.ts`, import.meta.url))),
    outdir: built,
    outExtension: { ".js": ".mjs" },
    bundle: true,
    splitting: true,
    packages: "external",
    platform: "node",
    format: "esm",
  })
  const { Connections, model: modelOf } = await import(join(built, "connections.mjs"))
  const { Titles } = await import(join(built, "titles.mjs"))
  model = modelOf(CONNECTION, "small")
  const connections = new Connections()
  const again = new Titles()
  const created = OpenCode.create({
    database: { path: join(home, "opencode.db") },
    events: { persist: true },
    models: { fetch: false },
    plugins: [connections.plugin, again.plugin],
    config: { directory: join(home, "config"), claude: false, project: false, content: JSON.stringify({ update: "disable" }) },
    log: { level: "warn", emit: (line) => (log += `${JSON.stringify(line)}\n`) },
  })
  opencode = await run(Scope.provide(created, Scope.makeUnsafe()))
  await new Promise((resolve) => service.listen(0, "127.0.0.1", resolve))
  const address = `http://127.0.0.1:${service.address().port}/v1`
  await run(connections.set([{ id: CONNECTION, provider: "compatible", address, key: "sk-of-riley", models: ["small"] }]))
  void run(again.watch(opencode, () => false, (message) => (log += `${message}\n`)))
})

after(() => {
  // OpenCode goes on.
  setTimeout(() => process.exit(), 100).unref()
  service.close()
  rmSync(built, { recursive: true, force: true })
  rmSync(home, { recursive: true, force: true })
})

beforeEach(() => {
  asked = 0
  held = undefined
})

async function until(condition) {
  const end = Date.now() + 15_000
  while (!(await condition())) {
    if (Date.now() > end) throw new Error(`waited too long\n${log.slice(-5000)}`)
    await sleep(20)
  }
}

async function start() {
  const { id } = await run(opencode.sessions.create({ location: { directory: project }, model }))
  await run(opencode.sessions.prompt({ sessionID: id, text: "On my own." }))
  return id
}

const titleOf = async (sessionID) => (await run(opencode.sessions.get({ sessionID }))).title
const eventsOf = async (sessionID) => [...(await run(Stream.runCollect(opencode.experimental.session.log({ sessionID, follow: false }))))]
const has = (type) => async (sessionID) => (await eventsOf(sessionID)).some((event) => event.type === type)
const isOver = has("session.execution.succeeded")

test("a session gets its title, also if OpenCode drops the first one", async () => {
  titles = () => "Checking the kernel"
  let sessions = 0
  // It drops some of those that come while the agent does something. Without any, this shows nothing.
  for (let batch = 0; asked === sessions; batch++) {
    assert.ok(batch < MOST_BATCHES, "OpenCode dropped no title. If it never does any more, src/titles.ts can go.")
    const started = await Promise.all(Array.from({ length: 8 }, start))
    sessions += started.length
    for (const session of started) await until(async () => (await titleOf(session)) === "Checking the kernel")
  }
})

test("asking again starts no turn", async () => {
  titles = (count) => (count === 1 ? "" : "Checking the kernel")
  const session = await start()
  await until(async () => (await titleOf(session)) === "Checking the kernel")
  assert.equal(asked, 2)
  const events = (await eventsOf(session)).map(({ type }) => type)
  assert.equal(events.filter((type) => type === "session.execution.started").length, 1)
  assert.deepEqual(events.slice(events.indexOf("session.execution.succeeded") + 1).filter((type) => type.startsWith("session.")).slice(-2), [
    "session.usage.recorded",
    "session.renamed",
  ])
})

test("a title that came meanwhile stays", async () => {
  const [again, answer] = [Promise.withResolvers(), Promise.withResolvers()]
  titles = (count) => {
    if (count === 1) return ""
    again.resolve()
    return answer.promise
  }
  const session = await start()
  await again.promise
  await run(opencode.sessions.update({ sessionID: session, title: "Chosen" }))
  answer.resolve("Another one")
  await until(async () => (await eventsOf(session)).filter(({ type }) => type === "session.usage.recorded").length === 2)
  await sleep(1500)
  assert.deepEqual([await titleOf(session), asked], ["Chosen", 2])
})

test("a service that never gives a title is only asked three times", async () => {
  titles = () => ""
  const session = await start()
  await until(() => asked === 3)
  await sleep(2500)
  assert.deepEqual([await titleOf(session), asked], [undefined, 3])
})

test("nothing is asked for a session that was stopped", async () => {
  titles = () => ""
  const reply = Promise.withResolvers()
  held = reply.promise
  const session = await start()
  await until(() => has("session.usage.recorded")(session))
  await run(opencode.sessions.interrupt({ sessionID: session }))
  await until(() => has("session.execution.interrupted")(session))
  await sleep(2500)
  reply.resolve()
  assert.deepEqual([await titleOf(session), asked], [undefined, 1])
})

test("while an agent works, nothing is asked again", async () => {
  titles = (count) => (count === 1 ? "" : "Checking the kernel")
  const reply = Promise.withResolvers()
  held = reply.promise
  const session = await start()
  await until(() => has("session.usage.recorded")(session))
  await sleep(2500)
  assert.equal(asked, 1)
  reply.resolve()
  await until(() => isOver(session))
  await until(async () => (await titleOf(session)) === "Checking the kernel")
})
