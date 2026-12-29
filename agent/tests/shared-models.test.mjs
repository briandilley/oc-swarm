// Shared models, with the real OpenCode, this daemon's plugins, and a stand-in for the worker's
// proxy with the swarm's server and the models behind it. The server's tests have the whole way.

import assert from "node:assert/strict"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import http from "node:http"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, before, beforeEach, test } from "node:test"
import { fileURLToPath } from "node:url"

import { OpenCode } from "@opencode/sdk/effect"
import { Effect, Scope, Stream } from "effect"
import { build } from "esbuild"

import { Models } from "../../plugin/tests/model-server.ts"

const CONNECTION = "11111111-1111-4111-8111-111111111111"
const shared = (number, name, protocol) => ({
  id: `${number}2222222-2222-4222-8222-222222222222`,
  name,
  protocol,
  context: 65_536,
  longestAnswer: 8_192,
  tools: true,
  pictures: false,
})
const CODER = shared(1, "Coder", "chat-completions")
const ALL = [CODER, shared(2, "Thinker", "messages"), shared(3, "Writer", "responses"), shared(4, "Helper", "ollama")]
const LOST = "You can't use this shared model any more. Choose another model."
const AWAY = "This machine has no connection to the server right now. Try again shortly."

const home = mkdtempSync(join(tmpdir(), "shared-models-"))
const project = join(home, "project")
const built = fileURLToPath(new URL("../node_modules/.swarm-tests-shared/", import.meta.url))
const run = (effect) => Effect.runPromise(effect)
const models = new Models()
/** What arrived, with its headers and whether it still runs. */
let arrived = []
/** What happens to the next requests that aren't for titles, instead of an answer. */
let trouble = []
let log = ""
let proxy
let opencode
let sharedModels
let modelOf

/** What the swarm says before an answer, in a line for each. */
const line = (response, of) => response.write(`${JSON.stringify(of)}\n`)

/** Has the model answer inside of the swarm's answer. */
const inside = (response) => ({
  writeHead(status, headers) {
    line(response, { status, type: headers["content-type"] })
    return this
  },
  write: (part) => response.write(part),
  end: (part) => response.end(part),
  on: (name, heard) => response.on(name, heard),
  destroy: () => response.destroy(),
})

before(async () => {
  process.env.HOME = home
  for (const name of ["DATA", "CONFIG", "CACHE", "STATE"]) process.env[`XDG_${name}_HOME`] = join(home, name)
  mkdirSync(project)
  writeFileSync(join(project, "a.txt"), "INSIDE")
  proxy = http.createServer(async (request, response) => {
    let body = ""
    for await (const part of request) body += part
    const { host, pathname } = new URL(request.url)
    const isTitle = request.headers["swarm-title"] === "true"
    const one = { host, path: pathname, headers: request.headers, body, isTitle, open: true }
    arrived.push(one)
    response.on("close", () => (one.open = false))
    const what = isTitle ? undefined : trouble.shift()
    if (what === "away") return response.writeHead(502, { "x-swarm-problem": AWAY }).end("no")
    response.writeHead(200, { "content-type": "application/octet-stream" })
    line(response, { waiting: 1 })
    if (what === "stay") return
    if (what === "break") return setTimeout(() => response.destroy(), 50)
    line(response, { waiting: 0 })
    if (what === "lost") {
      line(response, { status: 403, type: "application/json" })
      return response.end(JSON.stringify({ error: { type: "permission_error", message: LOST } }))
    }
    models.ask(pathname, body, inside(response))
  })
  // Nothing can leave this way.
  proxy.on("connect", (_, socket) => socket.end("HTTP/1.1 403 Forbidden\r\n\r\n"))
  await new Promise((resolve) => proxy.listen(0, "127.0.0.1", resolve))
  const at = `http://127.0.0.1:${proxy.address().port}`
  http.setGlobalProxyFromEnv({ HTTP_PROXY: at, HTTPS_PROXY: at })

  const options = { bundle: true, splitting: true, packages: "external", platform: "node", format: "esm", loader: { ".proto": "text" } }
  const names = ["chosen", "connections", "refusals", "shared-models"]
  const entryPoints = names.map((name) => fileURLToPath(new URL(`../src/${name}.ts`, import.meta.url)))
  await build({ ...options, entryPoints, outdir: built, outExtension: { ".js": ".mjs" } })
  const load = (name) => import(join(built, `${name}.mjs`))
  const { SharedModels } = await load("shared-models")
  const { Connections, model } = await load("connections")
  const { onlyChosen } = await load("chosen")
  const { Refusals } = await load("refusals")
  modelOf = model
  sharedModels = new SharedModels()
  const created = OpenCode.create({
    database: { path: join(home, "opencode.db") },
    events: { persist: true },
    models: { fetch: false },
    // Without the one that tells agents earlier, because this has to hold by itself.
    plugins: [onlyChosen(sharedModels), sharedModels.plugin, new Connections().plugin, new Refusals().plugin],
    config: {
      directory: join(home, "config"),
      claude: false,
      project: false,
      content: JSON.stringify({ update: "disable", permissions: [{ action: "*", resource: "*", effect: "allow" }] }),
    },
    log: { level: "debug", emit: (line) => (log += `${JSON.stringify(line)}\n`) },
  })
  opencode = await run(Scope.provide(created, Scope.makeUnsafe()))
  await run(sharedModels.set({ id: CONNECTION, models: ALL }))
})

after(() => {
  // OpenCode goes on, and so does the rest if it couldn't start.
  setTimeout(() => process.exit(), 100).unref()
  proxy?.closeAllConnections()
  proxy?.close()
  rmSync(built, { recursive: true, force: true })
  rmSync(home, { recursive: true, force: true })
})

beforeEach(() => {
  arrived = []
  trouble = []
})

async function until(condition) {
  const end = Date.now() + 30_000
  for (;;) {
    const found = await condition()
    if (found) return found
    if (Date.now() > end) throw new Error(`waited too long\n${log.slice(-5000)}`)
    await new Promise((resolve) => setTimeout(resolve, 20))
  }
}

const start = (model) => run(opencode.sessions.create({ location: { directory: project }, model: modelOf(CONNECTION, model.id) }))
const send = (session, text) => run(opencode.sessions.prompt({ sessionID: session.id, text }))
const seen = async (session) => [...(await run(Stream.runCollect(opencode.experimental.session.log({ sessionID: session.id, follow: false }))))]
const byAgents = () => arrived.filter(({ isTitle }) => !isTitle)

/** Sends a prompt and waits until the agent is done. Returns what happened since. */
async function ask(session, text) {
  const before = (await seen(session)).length
  await send(session, text)
  const isOver = ({ type }) => ["session.execution.succeeded", "session.execution.failed"].includes(type)
  let events
  await until(async () => (events = (await seen(session)).slice(before)).some(isOver))
  const of = (type) => events.filter((event) => event.type === type).map(({ data }) => data)
  return {
    said: of("session.text.ended").map(({ text }) => text).join("\n"),
    problem: of("session.execution.failed")[0]?.error.message,
    retries: of("session.retry.scheduled").length,
  }
}

for (const model of ALL)
  test(`agents use tools with a model that speaks ${model.protocol}`, async () => {
    const session = await start(model)
    const { said, problem } = await ask(session, "use a tool")
    assert.equal(problem, undefined)
    assert.match(said, /All done/)
    assert.equal(byAgents().length, 2)
    assert.match(byAgents()[1].body, /INSIDE/)
    await until(() => arrived.some(({ isTitle }) => isTitle))
    for (const { host, headers, body } of arrived) {
      assert.equal(host, "models.swarm")
      assert.equal(JSON.parse(body).model, model.id)
      assert.equal(headers["swarm-session"], session.id)
      assert.equal(headers["swarm-session-is-root"], "true")
      assert.equal(headers.authorization ?? headers["x-api-key"], undefined)
    }
  })

test("a request that was still in line is sent again, and no other", async () => {
  const session = await start(CODER)
  trouble = ["break"]
  assert.equal((await ask(session, "only answer")).said, "All done")
  assert.equal(byAgents().length, 2)

  for (const [what, why] of [["away", AWAY], ["lost", LOST]]) {
    arrived = []
    trouble = [what]
    const { problem, retries } = await ask(session, "only answer")
    assert.ok(problem.includes(why), problem)
    assert.deepEqual([byAgents().length, retries], [1, 0])
  }
  // The session has all of it, and goes on.
  arrived = []
  assert.equal((await ask(session, "only answer")).said, "All done")
  assert.equal(byAgents()[0].body.match(/only answer/g).length, 4)
})

test("stopping a session ends its request, in line and in the middle of an answer", async () => {
  for (const [text, how] of [["only answer", ["stay"]], ["take long", []]]) {
    const session = await start(CODER)
    arrived = []
    trouble = [...how]
    await send(session, text)
    const one = await until(() => byAgents()[0])
    if (!how.length) await until(() => models.asked.some(({ running, body }) => running && body.includes(text)))
    await run(opencode.sessions.interrupt({ sessionID: session.id }))
    await until(() => !one.open)
    assert.equal(byAgents().length, 1)
  }
})

test("a model that nobody named any more still says why it can't answer", async () => {
  const session = await start(CODER)
  await run(sharedModels.set({ id: CONNECTION, models: [] }))
  await run(sharedModels.set(null))
  trouble = ["lost"]
  assert.ok((await ask(session, "only answer")).problem.includes(LOST))
})

test("a session can't use another shared model than its own", async () => {
  const session = await start(CODER)
  // As if OpenCode let a subagent choose.
  const child = await run(
    opencode.sessions.create({ location: { directory: project }, model: modelOf(CONNECTION, ALL[1].id), parentID: session.id }),
  )
  const { problem } = await ask(child, "only answer")
  assert.match(problem, /own shared model/)
  // The session above may hear of that and ask its own model.
  assert.deepEqual(byAgents().filter(({ body }) => JSON.parse(body).model !== ALL[0].id), [])
})
