// What OpenCode asks of ChatGPT plans, with the real OpenCode, this daemon's plugins and a
// stand-in for OpenAI. The whole daemon needs a sandbox, so the server's tests have the rest.

import assert from "node:assert/strict"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import http from "node:http"
import net from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, afterEach, before, beforeEach, test } from "node:test"
import tls from "node:tls"
import { fileURLToPath } from "node:url"

import { OpenCode } from "@opencode/sdk/effect"
import { Effect, Scope, Stream } from "effect"
import { build } from "esbuild"

import { OpenAI, SECRET } from "./openai.mjs"

const HOME_PLAN = "11111111-1111-4111-8111-111111111111"
const WORK_PLAN = "22222222-2222-4222-8222-222222222222"
const THIRD_PLAN = "44444444-4444-4444-8444-444444444444"
const RILEY = { sub: "riley-at-home", email: "riley@example.com" }
const RILEY_AT_WORK = { sub: "riley-at-work", email: "r.jones@example.org" }
const MODEL = "gpt-6.2-sol"
/** An AI connection with a key, to a service of its own. */
const WITH_KEY = "33333333-3333-4333-8333-333333333333"
/** One dot. */
const PICTURE =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
const LIMIT = /has reached a limit. OpenAI doesn't say until when/

const home = mkdtempSync(join(tmpdir(), "requests-"))
const project = join(home, "project")
const built = fileURLToPath(new URL("../node_modules/.swarm-tests/", import.meta.url))
let log = ""
/** @type {OpenAI} */
let openai
/** What arrived at the service with the key. */
const atService = []
let service
let chatgpt
let connections
let opencode
let model
const plans = new Map()
const run = (effect) => Effect.runPromise(effect)

// OpenCode runs in here, so this ends whatever it sends past the stand-in's proxy, also over
// WebSockets, before anything leaves this computer or a name is looked up.
const left = []
const { connect } = net.Socket.prototype
net.Socket.prototype.connect = function (...given) {
  const [{ host = "localhost", path }] = Array.isArray(given[0]) ? given[0] : net._normalizeArgs(given)
  if (path || ["127.0.0.1", "::1", "localhost"].includes(host)) return connect.apply(this, given)
  left.push(host)
  return this.destroy(new Error(`Tests can't connect to ${host}`))
}

before(async () => {
  // Before anything reads it. The daemon keeps its files there.
  process.env.HOME = home
  for (const name of ["DATA", "CONFIG", "CACHE", "STATE"]) process.env[`XDG_${name}_HOME`] = join(home, name)
  mkdirSync(project)
  writeFileSync(join(project, "penguins.txt"), "They swim")
  openai = await OpenAI.start()
  // Also for WebSockets, which look there. So nothing in here can reach the real OpenAI.
  const environment = { ...openai.environment(), NO_PROXY: "127.0.0.1" }
  Object.assign(process.env, environment)
  http.setGlobalProxyFromEnv(environment)
  tls.setDefaultCACertificates([readFileSync(openai.certificate, "utf8")])

  const options = { bundle: true, splitting: true, packages: "external", platform: "node", format: "esm", loader: { ".proto": "text" } }
  const entryPoints = ["chatgpt", "chosen", "connections", "refusals", "shared-models"].map((name) => fileURLToPath(new URL(`../src/${name}.ts`, import.meta.url)))
  await build({ ...options, entryPoints, outdir: built, outExtension: { ".js": ".mjs" } })
  const { ChatGPT } = await import(join(built, "chatgpt.mjs"))
  const { Connections, model: modelOf } = await import(join(built, "connections.mjs"))
  const { onlyChosen } = await import(join(built, "chosen.mjs"))
  const { SharedModels } = await import(join(built, "shared-models.mjs"))
  const { Refusals } = await import(join(built, "refusals.mjs"))
  model = modelOf
  chatgpt = new ChatGPT((message) => (log += `${chatgpt.redact(message)}\n`))
  connections = new Connections()
  chatgpt.follow((plan) => plans.set(plan.id, plan))
  const created = OpenCode.create({
    database: { path: join(home, "opencode.db") },
    events: { persist: true },
    models: { fetch: false },
    // Without the one that tells agents earlier, because this has to hold by itself.
    plugins: [onlyChosen(new SharedModels()), chatgpt.plugin, connections.plugin, new Refusals().plugin],
    config: {
      directory: join(home, "config"),
      claude: false,
      project: false,
      content: JSON.stringify({ update: "disable", permissions: [{ action: "*", resource: "*", effect: "allow" }] }),
    },
    log: { level: "debug", emit: (line) => (log += `${JSON.stringify(line)}\n`) },
  })
  opencode = await run(Scope.provide(created, Scope.makeUnsafe()))
  await chatgpt.allow([HOME_PLAN, WORK_PLAN])
  service = http.createServer(answerWithKey)
  await new Promise((resolve) => service.listen(0, "127.0.0.1", resolve))
  const address = `http://127.0.0.1:${service.address().port}/v1`
  await run(connections.set([{ id: WITH_KEY, provider: "compatible", address, key: "sk-of-riley", models: ["small"] }]))
  for (const [id, account] of [[HOME_PLAN, RILEY], [WORK_PLAN, RILEY_AT_WORK]]) {
    const { address } = await chatgpt.begin(id)
    assert.equal((await chatgpt.finish(id, openai.signIn(address, account))).problem, undefined)
    await until(() => plans.get(id)?.signedIn)
  }
})

after(() => {
  // OpenCode goes on, and so does the rest if it couldn't start.
  setTimeout(() => process.exit(), 100).unref()
  openai?.close()
  service?.close()
  rmSync(built, { recursive: true, force: true })
  assert.ok(!log.includes(SECRET))
  for (const name of ["opencode.db", "opencode.db-wal"]) assert.ok(!readFileSync(join(home, name), "latin1").includes(SECRET))
  rmSync(home, { recursive: true, force: true })
})

beforeEach(() => {
  Object.assign(openai, { requests: [], refusals: [], trouble: {}, lifetime: 3600 })
  openai.limits.clear()
})

afterEach(() => assert.deepEqual([openai.unsupported, left], [[], []]))

async function until(condition) {
  const end = Date.now() + 30_000
  while (!(await condition())) {
    if (Date.now() > end) throw new Error(`waited too long\n${log.slice(-5000)}`)
    await new Promise((resolve) => setTimeout(resolve, 20))
  }
}

/** With a title, OpenCode asks for none. When it asks for one is up to it, and would mix with what these tests count. */
const start = (plan, named = { title: "Penguins" }) =>
  run(opencode.sessions.create({ location: { directory: project }, model: model(plan, MODEL), ...named }))

/** Another AI service, which says what it heard, or uses a tool like the stand-in for OpenAI. */
async function answerWithKey(request, response) {
  let text = ""
  for await (const part of request) text += part
  atService.push(text)
  const { messages } = JSON.parse(text)
  const { role, content } = messages.at(-1)
  const said = typeof content === "string" ? content : JSON.stringify(content)
  const [, name, input] = (role === "user" && /^tool: (\w+) (.*)/s.exec(said)) || []
  const send = (delta, finish_reason = null) =>
    response.write(`data: ${JSON.stringify({ id: "x", created: 1, model: "small", object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason }] })}\n\n`)
  response.writeHead(200, { "content-type": "text/event-stream" })
  if (name) send({ tool_calls: [{ index: 0, id: "call", type: "function", function: { name, arguments: input } }] })
  else send({ content: `The service heard: ${said}` })
  send({}, name ? "tool_calls" : "stop")
  response.end("data: [DONE]\n\n")
}

/** Sends a prompt and waits until the agent is done. Returns what happened since. */
async function ask(session, text, files = []) {
  const seen = async () => [...(await run(Stream.runCollect(opencode.experimental.session.log({ sessionID: session.id, follow: false }))))]
  const before = (await seen()).length
  await run(opencode.sessions.prompt({ sessionID: session.id, text, files }))
  let events
  const isOver = ({ type }) => ["session.execution.succeeded", "session.execution.failed"].includes(type)
  await until(async () => (events = (await seen()).slice(before)).some(isOver))
  const of = (type) => events.filter((event) => event.type === type).map(({ data }) => data)
  return {
    said: of("session.text.ended").map(({ text }) => text).join("\n"),
    problem: of("session.execution.failed")[0]?.error.message,
    retries: of("session.retry.scheduled").map(({ error }) => error.message),
  }
}

const asked = () => openai.requests.filter(({ path }) => path === "/v1/responses")

test("nothing can leave these tests", async () => {
  // Names that nobody can have, in case this doesn't work.
  await assert.rejects(new Promise((resolve, fail) => net.connect(443, "one.invalid", resolve).on("error", fail)), /Tests can't connect/)
  await assert.rejects(new Promise((resolve, fail) => tls.connect({ host: "two.invalid", port: 443 }, resolve).on("error", fail)), /Tests can't connect/)
  // Both of these go to the proxy, which refuses them.
  await assert.rejects(fetch("https://three.invalid"))
  await new Promise((resolve) => new WebSocket("wss://four.invalid").addEventListener("error", resolve))
  assert.deepEqual(left.splice(0), ["one.invalid", "two.invalid"])
})

test("secrets stay hidden as long as they work", async () => {
  const hides = (secret) => assert.equal(chatgpt.redact(`I got ${secret}.`), "I got [login removed].")
  // Verifiers of sign-ins that are still open. Each is only sent with the answer to its own.
  await chatgpt.allow([HOME_PLAN, WORK_PLAN, THIRD_PLAN])
  const { address } = await chatgpt.begin(THIRD_PLAN)
  for (let i = 0; i < 60; i++) await chatgpt.begin(THIRD_PLAN)
  openai.refuses = { answer: { error: "invalid_grant" } }
  const third = { sub: "riley-third", email: "riley@example.net" }
  assert.match((await chatgpt.finish(THIRD_PLAN, openai.signIn(address, third))).problem, /\(invalid_grant\)/)
  const { form } = openai.requests.findLast(({ form }) => form?.code_verifier)
  hides(form.code_verifier)

  // What renews a login, if OpenAI never replaces it.
  Object.assign(openai, { refuses: undefined, keepsRefresh: true, lifetime: 0 })
  assert.equal((await chatgpt.finish(THIRD_PLAN, openai.signIn((await chatgpt.begin(THIRD_PLAN)).address, third))).problem, undefined)
  const [refresh, session] = [...openai.sessions].findLast(([, { account }]) => account.sub === third.sub)
  for (let i = 1; i <= 60; i++) {
    const before = session.access
    await chatgpt.allow([HOME_PLAN, WORK_PLAN])
    await chatgpt.allow([HOME_PLAN, WORK_PLAN, THIRD_PLAN])
    await until(() => session.access !== before)
    // Each time, because forgetting it would only last until the next renewal.
    hides(refresh)
  }
  openai.lifetime = 3600
  await chatgpt.signOut(THIRD_PLAN)
  openai.keepsRefresh = false
  await chatgpt.allow([HOME_PLAN, WORK_PLAN])
})

test("requests have only what a plan takes", async () => {
  const session = await start(HOME_PLAN, {})
  const { said, problem } = await ask(session, `tool: read ${JSON.stringify({ path: "penguins.txt" })}`)
  assert.equal(problem, undefined)
  // The tool ran, and what it found went back.
  assert.match(said, /^riley-at-home heard: tool: read .*They swim/)
  // Also the title, with a model that this account has.
  await until(() => asked().length >= 3)
  for (const { body } of asked()) assert.match(JSON.parse(body).model, /^gpt-6\.(2-sol|3-astra)$/)
  assert.ok(asked().every(({ headers }) => headers["user-agent"] === "opencode-swarm"))
  assert.ok(asked().some(({ body }) => JSON.parse(body).input[0].type === "additional_tools"))
})

test("agents change files with the tool that OpenCode gives these models", async () => {
  const patch = "*** Begin Patch\n*** Add File: fish.txt\n+They swim too\n*** End Patch"
  const { said, problem } = await ask(await start(HOME_PLAN), `tool: patch ${patch}`)
  assert.equal(problem, undefined)
  assert.match(said, /Success\. Updated the following files:.*A fish\.txt/)
  assert.equal(readFileSync(join(project, "fish.txt"), "utf8"), "They swim too\n")
})

test("long requests arrive too", async () => {
  const { said, problem } = await ask(await start(HOME_PLAN), `Long ${"penguin ".repeat(200_000)}`)
  assert.equal(problem, undefined)
  assert.match(said, /heard: Long penguin/)
  assert.ok(asked().some(({ headers }) => headers["content-encoding"] === "zstd"))
})

test("two accounts work at the same time, each with its own login", async () => {
  const [one, two] = await Promise.all([start(HOME_PLAN), start(WORK_PLAN)])
  const ask5 = async (session, name) => {
    for (let i = 0; i < 5; i++) assert.match((await ask(session, `From ${name}`)).said, new RegExp(`^riley-${name} heard: From ${name}`))
  }
  await Promise.all([ask5(one, "at-home"), ask5(two, "at-work")])
  for (const request of asked()) {
    const { sub } = openai.whose(request).account
    const other = sub === "riley-at-home" ? "From at-work" : "From at-home"
    assert.ok(!request.body.includes(other))
  }
})

test("subagents can't use another account or key than their session", async () => {
  const home = await start(HOME_PLAN)
  const withKey = await run(opencode.sessions.create({ location: { directory: project }, model: model(WITH_KEY, "small") }))
  const at = (sub) => () => asked().filter((one) => one.sub === sub).map(({ body }) => body)
  for (const [session, chosen, heard, others, prompt] of [
    [home, `ai-${WORK_PLAN}/${MODEL}`, "riley-at-home heard", at(RILEY_AT_WORK.sub), "Not at work"],
    [home, `ai-${WITH_KEY}/small`, "riley-at-home heard", () => atService, "Not with the key"],
    [withKey, `ai-${HOME_PLAN}/${MODEL}`, "The service heard", at(RILEY.sub), "Not at home"],
  ]) {
    const input = { agent: "general", description: "Helps", prompt, model: chosen }
    let { said } = await ask(session, `tool: subagent ${JSON.stringify(input)}`)
    // The agent hears that by itself, sometimes only after its first answer.
    const refused = /state=\W*error[^]*This session can only use its own AI connection/
    if (!refused.test(said)) said = (await ask(session, "Did it help?")).said
    assert.match(said, refused)
    assert.ok(said.includes(heard))
    assert.deepEqual(others().filter((body) => body.includes(prompt)), [])
  }
  // Nothing at all, also no title.
  assert.deepEqual(at(RILEY_AT_WORK.sub)(), [])

  // Another model of the same account is fine.
  const input = { agent: "general", description: "Helps", prompt: "For you too", model: `ai-${HOME_PLAN}/gpt-6.3-astra` }
  await ask(home, `tool: subagent ${JSON.stringify(input)}`)
  const helped = (body) => JSON.parse(body).model === "gpt-6.3-astra" && JSON.stringify(JSON.parse(body).input.at(-1)).includes("For you too")
  await until(() => at(RILEY.sub)().some(helped))
})

test("a limit ends the work without another try, and only for its account", async () => {
  const [one, two] = [await start(HOME_PLAN), await start(WORK_PLAN)]
  await ask(one, "Hello")
  for (const how of ["now", "late"]) {
    openai.limits.set(RILEY.sub, how)
    openai.requests = []
    const { problem, retries } = await ask(one, "More")
    assert.match(problem, LIMIT)
    // It must never lead to another account, or to paying.
    assert.doesNotMatch(problem, /another|other|API key|connect/i)
    assert.deepEqual(retries, [])
    assert.equal(asked().length, 1)
    await until(() => plans.get(HOME_PLAN).limited)
    assert.equal(plans.get(WORK_PLAN).limited, false)
    assert.match((await ask(two, "Hello")).said, /^riley-at-work heard/)
    assert.ok(asked().slice(1).every((request) => openai.whose(request).account.sub === RILEY_AT_WORK.sub))
  }
  // Nobody says when it is over, so the next answer shows it.
  openai.limits.clear()
  assert.match((await ask(one, "Again")).said, /^riley-at-home heard: Again/)
  await until(() => !plans.get(HOME_PLAN).limited)
})

test("an answer that began before a limit doesn't say that it is over", async () => {
  const [one, two] = [await start(HOME_PLAN), await start(HOME_PLAN)]
  for (const session of [one, two]) await ask(session, "Hello")
  const early = ask(one, "wait")
  await until(() => openai.waiting.has(RILEY.sub))
  openai.limits.set(RILEY.sub, "now")
  assert.match((await ask(two, "More")).problem, LIMIT)
  await until(() => plans.get(HOME_PLAN).limited)
  openai.limits.clear()
  openai.waiting.get(RILEY.sub)()
  openai.waiting.delete(RILEY.sub)
  assert.match((await early).said, /^riley-at-home heard: wait/)
  assert.equal(plans.get(HOME_PLAN).limited, true)
  assert.match((await ask(two, "Again")).said, /^riley-at-home heard: Again/)
  await until(() => !plans.get(HOME_PLAN).limited)
})

test("agents see pictures, and a limit never counts as a refused one", async () => {
  const session = await start(HOME_PLAN)
  await ask(session, "Hello")
  const hasPicture = ({ body }) => body.includes(PICTURE)
  openai.requests = []
  assert.match((await ask(session, "Look", [{ uri: PICTURE, name: "dot.png" }])).said, /heard: Look/)
  assert.deepEqual(asked().map(hasPicture), [true])
  // Asking again without the picture would be another try after the limit.
  for (const how of ["now", "late"]) {
    openai.limits.set(RILEY.sub, how)
    openai.requests = []
    const { problem, retries } = await ask(session, "And this?", [{ uri: PICTURE, name: "dot.png" }])
    assert.match(problem, LIMIT)
    assert.deepEqual([retries, asked().map(hasPicture)], [[], [true]])
  }
  openai.limits.clear()
  // One that OpenAI doesn't take doesn't end the session.
  openai.refusals = [[400, "invalid_image"]]
  openai.requests = []
  const { said, problem, retries } = await ask(session, "Go on")
  assert.deepEqual([problem, retries.length], [undefined, 1])
  assert.match(said, /heard: Go on/)
  assert.deepEqual(asked().map(hasPicture), [true, false])
})

test("a short outage only takes longer", async () => {
  const session = await start(HOME_PLAN)
  await ask(session, "Hello")
  openai.refusals = [[503, "subscription_sharing_usage_unavailable"], [500, "server_error"]]
  const { said, retries } = await ask(session, "Still there?")
  assert.match(said, /heard: Still there\?/)
  assert.equal(retries.length, 2)
  assert.match(retries[0], /doesn't answer for your ChatGPT plan right now/)
  assert.equal(plans.get(HOME_PLAN).signedIn, true)
})

test("what OpenAI doesn't allow is said in our words, once", async () => {
  const session = await start(HOME_PLAN)
  await ask(session, "Hello")
  const cases = [
    [[403, "subscription_sharing_user_not_eligible"], /doesn't let this ChatGPT account use its plan/],
    [[403, "chatpass_v2_scope_not_authorized"], /doesn't let this ChatGPT account use its plan/],
    [[429, "subscription_sharing_workplace_individual_usage_limit_exceeded"], /limit that your ChatGPT workspace set/],
    [[400, "subscription_sharing_unsupported_capability", { param: "new_field" }], /It is about "new_field"/],
  ]
  for (const [refusal, words] of cases) {
    openai.refusals = [refusal]
    openai.requests = []
    const { problem, retries } = await ask(session, "Hello")
    assert.match(problem, words)
    assert.doesNotMatch(problem, /API key|another|provider/i)
    assert.deepEqual([retries.length, asked().length], [0, 1])
  }
})

test("a refused login is renewed once for everyone who waits for it", async () => {
  const sessions = await Promise.all([1, 2, 3, 4].map(() => start(HOME_PLAN)))
  for (const session of sessions) await ask(session, "Hello")
  // OpenAI refuses it, although it looks fine here.
  for (const login of openai.sessions.values()) if (login.account.sub === RILEY.sub) login.until = 0
  openai.requests = []
  const answers = await Promise.all(sessions.map((session) => ask(session, "Again")))
  for (const { said, retries } of answers) {
    assert.match(said, /^riley-at-home heard: Again/)
    assert.deepEqual(retries, [])
  }
  assert.equal(openai.requests.filter(({ form }) => form?.grant_type === "refresh_token").length, 1)
})

test("an ended login ends the work, and only for its account", async () => {
  const [one, two] = [await start(HOME_PLAN), await start(WORK_PLAN)]
  for (const session of [one, two]) await ask(session, "Hello")
  // They disconnected it in ChatGPT.
  for (const login of openai.sessions.values()) if (login.account.sub === RILEY.sub) login.revoked = true
  openai.requests = []
  const { problem, retries } = await ask(one, "Hello")
  assert.match(problem, /login on this machine has ended. Sign in there again/)
  assert.deepEqual(retries, [])
  assert.equal(asked().length, 1)
  await until(() => !plans.get(HOME_PLAN).signedIn)
  assert.match((await ask(two, "Hello")).said, /^riley-at-work heard/)
  // Nothing takes the other one instead, and the server may take a plan away at any time.
  assert.match((await ask(one, "Hello")).problem, /has ended/)
  await chatgpt.allow([])
  assert.match((await ask(two, "Hello")).problem, /isn't available|not available|unavailable/i)
})
