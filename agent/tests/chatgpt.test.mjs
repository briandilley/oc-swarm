// Signing in to ChatGPT plans, with the real agent daemon and a stand-in for OpenAI.

import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs"
import http from "node:http"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, afterEach, before, beforeEach, test } from "node:test"
import { fileURLToPath } from "node:url"

import { OpenAI, SECRET } from "./openai.mjs"
import { copyOf } from "./whole.mjs"

const DAEMON = fileURLToPath(new URL("../../target/sandbox/agent-daemon.mjs", import.meta.url))
const HOME_PLAN = "11111111-1111-4111-8111-111111111111"
const WORK_PLAN = "22222222-2222-4222-8222-222222222222"
const THIRD_PLAN = "33333333-3333-4333-8333-333333333333"
const RILEY = { sub: "user-riley-at-home", email: "riley@example.com" }
const RILEY_AT_WORK = { sub: "user-riley-at-work", email: "r.jones@example.org" }
const PATIENCE = 30_000

/** @type {OpenAI} */
let openai
let daemon
before(async () => (openai = await OpenAI.start()))
after(() => openai.close())

/** Below those that systems give to outgoing connections, like `freePort` in `web/tests/swarm.ts`. */
async function freePort() {
  for (;;) {
    const port = 10_000 + Math.floor(Math.random() * 18_000)
    const isFree = await new Promise((found) => {
      const server = http.createServer()
      server.once("error", () => found(false))
      server.listen(port, "127.0.0.1", () => server.close(() => found(true)))
    })
    if (isFree) return port
  }
}

/** The real program, which the server talks to through the worker. */
class Daemon {
  home = mkdtempSync(join(tmpdir(), "daemon-"))
  folder = join(this.home, ".swarm-daemon", "chatgpt")
  log = ""
  plans = new Map()

  async start() {
    this.port = await freePort()
    const { PATH } = process.env
    const env = { PATH, HOME: this.home, TMPDIR: this.home, PORT: String(this.port), ...openai.environment() }
    this.process = spawn(process.execPath, [copyOf(DAEMON, this.home)], { env, stdio: ["ignore", "pipe", "pipe"] })
    let isReady = false
    for (const stream of [this.process.stdout, this.process.stderr])
      stream.on("data", (text) => {
        this.log += text
        // Not "address already in use".
        isReady ||= /\bready\b/.test(String(text))
      })
    await until(() => isReady, () => this.log)
    this.follow()
  }

  /** Hears what the server would hear. */
  follow() {
    this.plans.clear()
    const request = http.request({ port: this.port, host: "127.0.0.1", path: "/follow", method: "POST" }, (answer) => {
      let text = ""
      answer.on("data", (part) => {
        const lines = (text += part).split("\n")
        text = lines.pop()
        this.log += lines.join("\n")
        for (const line of lines.map((one) => JSON.parse(one))) if (line.type === "plan") this.plans.set(line.id, line)
      })
      answer.on("error", () => {})
    })
    request.on("error", () => {}).end("{}")
  }

  async kill() {
    const ended = new Promise((resolve) => this.process.on("exit", resolve))
    this.process.kill("SIGKILL")
    await ended
  }

  async ask(path, body) {
    const answer = await fetch(`http://127.0.0.1:${this.port}/${path}`, { method: "POST", body: JSON.stringify(body) })
    const text = await answer.text()
    return { status: answer.status, body: text ? JSON.parse(text) : undefined }
  }

  allow = (...chatgpt) => this.ask("connections", { services: [], plan: false, chatgpt })
  /** Has it look at a plan again right now. */
  lookAgain = async (id, ...others) => {
    await this.allow(...others)
    this.plans.delete(id)
    await this.allow(id, ...others)
  }

  begin = async (id, more = {}) => (await this.ask(`chatgpt/${id}/begin`, more)).body
  finish = async (id, address) => (await this.ask(`chatgpt/${id}/finish`, { address })).body

  signIn = async (id, account, how) => {
    const { address } = await this.begin(id)
    return this.finish(id, openai.signIn(address, account, how))
  }

  signOut = async (id) => {
    let answer
    await until(async () => (answer = await this.ask(`chatgpt/${id}/sign-out`, null)).status !== 425)
    return answer
  }

  plan = async (id, expected) => {
    const found = () => this.plans.has(id) && expected(this.plans.get(id))
    await until(found, () => `${JSON.stringify([...this.plans])}\n${this.log}`)
    return this.plans.get(id)
  }

  files = () => readdirSync(this.folder).sort()
  read = (id) => JSON.parse(readFileSync(join(this.folder, `${id}.json`), "utf8"))
}

async function until(condition, explain = () => "") {
  const end = Date.now() + PATIENCE
  while (!(await condition())) {
    if (Date.now() > end) throw new Error(`waited too long\n${explain()}`)
    await new Promise((resolve) => setTimeout(resolve, 50))
  }
}

/** Whether OpenAI heard that this login is over. */
const isRevoked = (refresh) => openai.sessions.get(refresh).revoked === true
const signedIn = (plan) => plan.signedIn && plan.problem === null
const TOKEN = "/api/accounts/oauth/token"
const REVOKE = "/api/accounts/oauth/revoke"

beforeEach(async () => {
  Object.assign(openai, { lifetime: 3600, trouble: {}, knowsClients: false, keepsRefresh: false, isOpaque: false, repeats: false, refuses: undefined, lacks: {}, breaksOff: false, claims: {}, requests: [] })
  for (const all of [openai.sessions, openai.clients, openai.codes]) all.clear()
  daemon = new Daemon()
  await daemon.start()
  await daemon.allow(HOME_PLAN, WORK_PLAN)
})

afterEach(async () => {
  await daemon.kill()
  // Whatever happened, none of this may be in logs, or in what the server hears.
  assert.ok(!daemon.log.includes(SECRET), daemon.log)
  for (const name of ["opencode.db", "opencode.db-wal"]) {
    const file = join(daemon.home, ".swarm-daemon", name)
    const content = statSync(file, { throwIfNoEntry: false }) ? readFileSync(file, "latin1") : ""
    assert.ok(!content.includes(SECRET), name)
  }
  rmSync(daemon.home, { recursive: true, force: true })
})

test("a person signs in to two accounts", async () => {
  const port = 50_123
  const { address } = await daemon.begin(HOME_PLAN, { port })
  const asked = new URL(address).searchParams
  assert.equal(asked.get("redirect_uri"), `http://127.0.0.1:${port}/auth/callback`)
  assert.equal(asked.get("agent_name_hint"), "OpenCode Swarm")
  assert.deepEqual(await daemon.finish(HOME_PLAN, openai.signIn(address, RILEY)), { hint: "r…@example.com", alike: [] })
  const plan = await daemon.plan(HOME_PLAN, signedIn)
  assert.deepEqual(plan.models, [
    { id: "gpt-6.2-sol", name: "GPT-6.2 Sol" },
    { id: "gpt-6.3-astra", name: "GPT-6.3 Astra" },
  ])
  assert.deepEqual(await daemon.signIn(WORK_PLAN, RILEY_AT_WORK), { hint: "r…@example.org", alike: [] })
  await daemon.plan(WORK_PLAN, signedIn)

  // Each has its own login, for the same daemon.
  const [home, work] = [daemon.read(HOME_PLAN), daemon.read(WORK_PLAN)]
  assert.notEqual(home.client, work.client)
  assert.notEqual(home.tokens.refresh, work.tokens.refresh)
  const hosts = new Set([...openai.clients].filter(([id]) => [home.client, work.client].includes(id)).map(([, { host }]) => host))
  assert.equal(hosts.size, 1)

  // Only this person's daemon can read them, and nothing in there says who they are.
  assert.equal(statSync(daemon.folder).mode & 0o777, 0o700)
  assert.deepEqual(daemon.files(), [`${HOME_PLAN}.json`, `${WORK_PLAN}.json`, "host"])
  for (const name of daemon.files()) {
    const file = join(daemon.folder, name)
    assert.equal(statSync(file).mode & 0o777, 0o600)
    assert.doesNotMatch(readFileSync(file, "utf8"), /example|riley|jones/i)
  }
  assert.doesNotMatch(daemon.log, /example\.(com|org)|riley/i)
  for (const { headers } of openai.requests) assert.equal(headers["user-agent"], "opencode-swarm")

  // Both are still there after a restart.
  await daemon.kill()
  await daemon.start()
  await daemon.allow(HOME_PLAN, WORK_PLAN)
  for (const id of [HOME_PLAN, WORK_PLAN]) await daemon.plan(id, signedIn)
})

test("a link arrives as it was made, whatever keys and logins look like", async () => {
  // Its random parts can look like a login at GitHub by chance, about once in 60,000 links. The daemon's
  // own ID is in it too, so this one always does.
  await daemon.begin(HOME_PLAN)
  await daemon.kill()
  const host = `gho_${"a".repeat(36)}`
  writeFileSync(join(daemon.folder, "host"), host)
  await daemon.start()
  // Services without keys take any word, also one that is in every link.
  const service = { id: "one", provider: "compatible", address: "http://127.0.0.1:9/v1", key: "callback", models: ["test"] }
  await daemon.ask("connections", { services: [service], plan: false, chatgpt: [HOME_PLAN] })
  const { address } = await daemon.begin(HOME_PLAN, { port: 50_123 })
  const asked = new URL(address).searchParams
  assert.equal(asked.get("ext_agent_host_id"), host)
  assert.equal(asked.get("redirect_uri"), "http://127.0.0.1:50123/auth/callback")
  // What turns the answer into a login stays in the daemon.
  assert.equal(asked.has("code_verifier"), false)
})

test("only the right answer signs in, and only once", async () => {
  const { address } = await daemon.begin(HOME_PLAN)
  const back = openai.signIn(address, RILEY)
  const change = (edit) => {
    const url = new URL(back)
    edit(url)
    return url.href
  }
  const refused = async (answer, why) => assert.match((await daemon.finish(HOME_PLAN, answer)).problem, why)
  await refused("hello", /isn't the address/)
  await refused(change((url) => (url.hostname = "localhost")), /isn't the address/)
  await refused(change((url) => (url.port = "50001")), /isn't the address/)
  await refused(change((url) => (url.pathname = "/callback")), /isn't the address/)
  await refused(change((url) => url.searchParams.set("state", "g".repeat(43))), /from an earlier sign-in/)
  await refused(change((url) => url.searchParams.delete("state")), /end of the address is missing/)
  // A new account can't do without the client that OpenAI issued, which is the last part here.
  await refused(change((url) => url.searchParams.delete("client_id")), /end of the address is missing/)
  await refused("http://127.0.0.1", /only the start/)
  await refused(address, /That's OpenAI's page/)
  // One plan can't take the answer for another.
  assert.match((await daemon.finish(WORK_PLAN, back)).problem, /from an earlier sign-in/)
  assert.deepEqual(openai.requests, [])

  // None of that ended it. Some browsers copy it without the start, and notes break it.
  const { problem } = await daemon.finish(HOME_PLAN, ` ${back.replace("http://", "").replace("&state", "\n &state")}\n`)
  assert.equal(problem, undefined)
  await refused(back, /already signed in/)
  await daemon.plan(HOME_PLAN, signedIn)
  assert.match((await daemon.begin(HOME_PLAN)).problem, /already signed in/)

  // A sign-in doesn't outlive the daemon.
  const other = openai.signIn((await daemon.begin(WORK_PLAN)).address, RILEY_AT_WORK)
  await daemon.kill()
  await daemon.start()
  assert.match((await daemon.finish(WORK_PLAN, other)).problem, /from an earlier sign-in/)
})

test("an address without its end only fails once", async () => {
  // Its last part is what OpenAI issued to this person. Any other text would look the same here.
  const whole = openai.signIn((await daemon.begin(HOME_PLAN)).address, RILEY)
  assert.match((await daemon.finish(HOME_PLAN, whole.slice(0, -5))).problem, /\(invalid_grant\).* copy all of it/)
  // Like the first link, or OpenCode would refuse it for a new account.
  const { address } = await daemon.begin(HOME_PLAN)
  assert.equal(new URL(address).searchParams.get("client_id"), "dynamic_agent_client")
  assert.equal((await daemon.finish(HOME_PLAN, openai.signIn(address, RILEY))).problem, undefined)
  await daemon.plan(HOME_PLAN, signedIn)
})

test("nobody is signed in without agreeing", async () => {
  assert.match((await daemon.signIn(HOME_PLAN, RILEY, { declines: true })).problem, /didn't allow this/)
  const without = await daemon.signIn(HOME_PLAN, RILEY, { scope: "openid profile email" })
  assert.match(without.problem, /didn't let agents use your ChatGPT plan/)
  assert.deepEqual(openai.open(), [])

  // OpenAI has to ask again, because it would remember the answer.
  const { address } = await daemon.begin(HOME_PLAN)
  assert.equal(new URL(address).searchParams.get("prompt"), "consent")
  assert.equal((await daemon.finish(HOME_PLAN, openai.signIn(address, RILEY))).problem, undefined)
  await daemon.plan(HOME_PLAN, signedIn)
})

test("a login that isn't for this sign-in is refused and ended, and the reason is shown", async () => {
  const now = Math.floor(Date.now() / 1000)
  const wrong = {
    nonce: { nonce: "another" },
    "no nonce": { nonce: undefined },
    audience: { aud: "another" },
    client: { azp: "another" },
    issuer: { iss: "https://another.example" },
    signature: { forged: true },
    key: { kid: "another" },
    expired: { exp: now - 60 },
    "too early": { nbf: now + 60 },
  }
  const refused = async (reason) => {
    const { problem } = await daemon.signIn(HOME_PLAN, RILEY)
    assert.ok(problem.startsWith(`OpenAI accepted this sign-in, but nothing was saved, because your agent couldn't check whose it is (${reason}). `), problem)
    assert.equal(problem.includes("clock"), ["expired", "too early"].includes(reason))
    await until(() => daemon.log.includes(`couldn't check whose login it is: ${reason}\n`), () => daemon.log)
    assert.deepEqual(openai.open(), [])
  }
  for (const [reason, claims] of Object.entries(wrong)) {
    openai.claims = claims
    await refused(reason)
  }
  Object.assign(openai, { claims: {}, lacks: { id_token: undefined } })
  await refused("no id_token")
  Object.assign(openai, { lacks: {}, trouble: { "/.well-known/jwks.json": 503 } })
  await refused("OpenAI's keys didn't arrive")
  assert.deepEqual(daemon.files(), ["host"])
})

test("each way that OpenAI refuses a sign-in has its own words", async () => {
  const says = async (words, how) => {
    const { problem } = await daemon.signIn(HOME_PLAN, RILEY, how)
    assert.ok(problem.startsWith(words), problem)
    return problem
  }
  const refusals = [
    [{ answer: { error: "invalid_grant" } }, "OpenAI didn't accept this sign-in (invalid_grant). It doesn't say why. Probably either the account has no ChatGPT Plus or Pro, or too much time passed"],
    [{ answer: { error: "invalid_client" } }, "OpenAI doesn't know the client in this address (invalid_client). Probably the end of the address was missing."],
    // Its other form. What it says besides the code stays out.
    [{ status: 403, answer: { error: { code: "policy_denied", message: SECRET } } }, "OpenAI refused this sign-in (policy_denied). "],
    [{ answer: { error: "invalid_scope", error_description: SECRET } }, "OpenAI refused this sign-in (invalid_scope). "],
    [{ status: 403, answer: `<html>${SECRET}</html>` }, "OpenAI refused this sign-in (403). "],
    [{ answer: { error: `Call us: ${SECRET}` } }, "OpenAI refused this sign-in (400). "],
    [{ answer: { error: "a".repeat(43) } }, "OpenAI refused this sign-in (400). "],
    [{ status: 503, answer: {} }, "OpenAI has a problem right now (503). "],
    [{ status: 429, answer: { error: "slow_down" } }, "OpenAI has a problem right now (slow_down). "],
  ]
  for (const [refuses, words] of refusals) {
    openai.refuses = refuses
    assert.ok(!(await says(words)).includes(SECRET))
  }
  openai.refuses = undefined

  // It was fine, but what came isn't a login.
  openai.lacks = { refresh_token: undefined }
  await says("OpenAI accepted this sign-in, but sent no login for your agents (no refresh_token). ")
  openai.lacks = { access_token: undefined }
  await says("OpenAI accepted this sign-in, but sent no login for your agents (no access_token). ")
  Object.assign(openai, { lacks: {}, breaksOff: true })
  await says("OpenAI accepted this sign-in, but its answer didn't arrive whole. ")
  openai.breaksOff = false
  openai.trouble = { [TOKEN]: "away" }
  await says("OpenAI can't be reached right now.")
  openai.trouble = {}

  // An error in the address is none of these, and nobody asks for a login then.
  openai.requests = []
  await says("OpenAI's page ended with an error (invalid_scope), so you aren't signed in. ", { error: "invalid_scope" })
  await says("OpenAI's page ended with an error, so you aren't signed in. ", { error: "Call us now" })
  await says("You didn't allow this in ChatGPT.", { error: "access_denied" })
  assert.deepEqual(openai.requests, [])
  assert.deepEqual(daemon.files(), ["host"])

  // None of it gets in the way of the next one.
  assert.equal((await daemon.signIn(HOME_PLAN, RILEY)).problem, undefined)
})

test("an address works as Safari copies it, but not from another issuer", async () => {
  const { address } = await daemon.begin(HOME_PLAN)
  const back = openai.signIn(address, RILEY).replace("http://", "")
  // What a real iPhone sent, in this order.
  assert.match(back, /^127\.0\.0\.1:\d+\/auth\/callback\?code=[^&]+&scope=openid\+[a-z._+]+&state=[\w-]{43}&iss=https%3A%2F%2Fauth\.openai\.com&client_id=oaiapp[\w-]+$/)
  openai.requests = []
  for (const other of ["https%3A%2F%2Fauth.openai.com.example", "https%3A%2F%2Fauth.openai.com%2F", ""]) {
    const { problem } = await daemon.finish(HOME_PLAN, back.replace(/(?<=&iss=)[^&]+/, other))
    assert.match(problem, /doesn't say that it comes from OpenAI.* Your sign-in is still open\./, other)
  }
  assert.deepEqual(openai.requests, [])
  assert.equal((await daemon.finish(HOME_PLAN, back)).problem, undefined)

  // OpenAI's guide shows it without.
  const other = openai.signIn((await daemon.begin(WORK_PLAN)).address, RILEY_AT_WORK)
  assert.equal((await daemon.finish(WORK_PLAN, other.replace(/&iss=[^&]+/, ""))).problem, undefined)
})

test("each account is renewed by itself", async () => {
  openai.lifetime = 1
  await daemon.signIn(HOME_PLAN, RILEY)
  openai.lifetime = 3600
  await daemon.signIn(WORK_PLAN, RILEY_AT_WORK)
  await daemon.plan(WORK_PLAN, signedIn)
  await daemon.plan(HOME_PLAN, signedIn)
  const before = daemon.read(HOME_PLAN)
  const work = daemon.read(WORK_PLAN)
  await daemon.lookAgain(HOME_PLAN, WORK_PLAN)
  await daemon.plan(HOME_PLAN, signedIn)
  const renewed = daemon.read(HOME_PLAN)
  assert.deepEqual(openai.open().sort(), [renewed.tokens.refresh, work.tokens.refresh].sort())
  assert.equal(renewed.client, before.client)
  assert.deepEqual(daemon.read(WORK_PLAN), work)
})

test("a login stays while OpenAI is away", async () => {
  openai.lifetime = 0
  await daemon.signIn(HOME_PLAN, RILEY)
  await daemon.plan(HOME_PLAN, (plan) => plan.signedIn)
  for (const trouble of [503, 429, "away"]) {
    openai.trouble = { [TOKEN]: trouble }
    const before = daemon.read(HOME_PLAN)
    await daemon.lookAgain(HOME_PLAN)
    const plan = await daemon.plan(HOME_PLAN, (plan) => plan.problem !== null)
    assert.match(plan.problem, /can't reach OpenAI right now/)
    assert.equal(plan.signedIn, true)
    assert.deepEqual(daemon.read(HOME_PLAN), before)
  }
  Object.assign(openai, { trouble: {}, lifetime: 3600 })
  await daemon.lookAgain(HOME_PLAN)
  await daemon.plan(HOME_PLAN, signedIn)
})

test("a login that is lost while it is renewed only ends that one", async () => {
  await daemon.signIn(WORK_PLAN, RILEY_AT_WORK)
  await daemon.plan(WORK_PLAN, signedIn)
  openai.lifetime = 0
  await daemon.signIn(HOME_PLAN, RILEY)
  await daemon.plan(HOME_PLAN, (plan) => plan.signedIn)
  // OpenAI replaces the login, but the daemon dies before it hears of the new one.
  openai.trouble = { [TOKEN]: "lost" }
  const old = daemon.read(HOME_PLAN)
  await daemon.lookAgain(HOME_PLAN, WORK_PLAN)
  await until(() => openai.sessions.get(old.tokens.refresh).over)
  await daemon.kill()
  assert.deepEqual(daemon.read(HOME_PLAN), old)

  Object.assign(openai, { trouble: {}, lifetime: 3600 })
  await daemon.start()
  await daemon.allow(HOME_PLAN, WORK_PLAN)
  const ended = await daemon.plan(HOME_PLAN, (plan) => !plan.signedIn)
  assert.match(ended.problem, /has ended. Sign in there again/)
  await daemon.plan(WORK_PLAN, signedIn)
  assert.equal(daemon.read(HOME_PLAN).tokens, undefined)

  // Signing in again is for the same account, with the client that it has.
  const other = await daemon.signIn(HOME_PLAN, RILEY_AT_WORK)
  assert.match(other.problem, /another ChatGPT account/)
  const { address } = await daemon.begin(HOME_PLAN)
  assert.equal(new URL(address).searchParams.get("client_id"), old.client)
  assert.equal((await daemon.finish(HOME_PLAN, openai.signIn(address, RILEY))).problem, undefined)
  await daemon.plan(HOME_PLAN, signedIn)
})

test("a prompt waits until a daemon that started again has what it needs", async () => {
  await daemon.kill()
  await daemon.start()
  const key = "44444444-4444-4444-8444-444444444444"
  const session = "55555555-5555-4555-8555-555555555555"
  // This daemon knows no such session, and says so once nothing else is missing.
  const prompt = (connection, model) =>
    daemon.ask(`sessions/${session}/prompts`, { id: "msg_1", text: "Hello", files: [], sandbox: session, connection, model, plan: false, first: false })
  const answers = async () => [(await prompt(key, "small")).status, (await prompt(HOME_PLAN, "gpt-6.2-sol")).status]
  const later = 425
  const gone = 410
  assert.deepEqual(await answers(), [later, later])
  const service = { id: key, provider: "compatible", address: "http://127.0.0.1:1/v1", key: "sk-of-riley" }
  const give = (models) => daemon.ask("connections", { services: [{ ...service, models }], plan: false, chatgpt: [HOME_PLAN] })
  await give(["large"])
  assert.deepEqual(await answers(), [later, later])
  await give(["large", "small"])
  await daemon.signIn(HOME_PLAN, RILEY)
  await daemon.plan(HOME_PLAN, signedIn)
  assert.deepEqual(await answers(), [gone, gone])
})

test("a prompt with a shared model waits only until a new daemon knows the connection", async () => {
  await daemon.kill()
  await daemon.start()
  const [shared, other] = ["66666666-6666-4666-8666-666666666666", "77777777-7777-4777-8777-777777777777"]
  const session = "55555555-5555-4555-8555-555555555555"
  const model = { id: "coder", name: "Coder", protocol: "chat-completions", context: 65536, longestAnswer: 8192, tools: true, pictures: false }
  const prompt = async () => {
    const more = { sandbox: session, connection: shared, model: model.id, plan: false, first: false }
    return (await daemon.ask(`sessions/${session}/prompts`, { id: "msg_1", text: "Hello", files: [], ...more })).status
  }
  const give = (shared) => daemon.ask("connections", { services: [], plan: false, chatgpt: [], shared })
  const later = 425
  // It knows no such session, and says so once nothing else is missing.
  const gone = 410
  assert.equal(await prompt(), later)
  await give(null)
  assert.equal(await prompt(), later)
  await give({ id: other, models: [model] })
  assert.equal(await prompt(), later)
  await give({ id: shared, models: [model] })
  assert.equal(await prompt(), gone)

  // Nobody gives a lost model to the next daemon. The server's answer to the agent says why.
  await daemon.kill()
  await daemon.start()
  await give({ id: shared, models: [] })
  assert.equal(await prompt(), gone)
})

test("a daemon that is about to stop finishes a renewal, and begins no other", async () => {
  openai.lifetime = 0
  await daemon.signIn(HOME_PLAN, RILEY)
  await daemon.plan(HOME_PLAN, (plan) => plan.signedIn)
  await daemon.signIn(WORK_PLAN, RILEY_AT_WORK)
  await daemon.plan(WORK_PLAN, (plan) => plan.signedIn)
  Object.assign(openai, { trouble: { [TOKEN]: "late" }, lifetime: 3600 })
  const old = daemon.read(HOME_PLAN)
  const work = daemon.read(WORK_PLAN)
  await daemon.lookAgain(HOME_PLAN, WORK_PLAN)
  await until(() => openai.sessions.get(old.tokens.refresh).over)
  // Twice, as when the worker ends while it stops an idle daemon.
  const ends = [daemon.ask("end", null), daemon.ask("end", null)]
  for (const { status } of await Promise.all(ends)) assert.equal(status, 204)
  const renewed = daemon.read(HOME_PLAN)
  assert.notEqual(renewed.tokens.refresh, old.tokens.refresh)
  assert.ok(openai.open().includes(renewed.tokens.refresh))
  // Nothing else gets through any more, or it could start another one.
  await assert.rejects(daemon.lookAgain(WORK_PLAN))
  assert.deepEqual(daemon.read(WORK_PLAN), work)

  openai.trouble = {}
  await daemon.kill()
  await daemon.start()
  await daemon.allow(HOME_PLAN, WORK_PLAN)
  for (const plan of [HOME_PLAN, WORK_PLAN]) await daemon.plan(plan, signedIn)
})

test("signing out ends one login, here and at OpenAI", async () => {
  // Also if they never got as far as signing in.
  assert.deepEqual(await daemon.signOut(THIRD_PLAN), { status: 200, body: { confirmed: true } })
  await daemon.signIn(HOME_PLAN, RILEY)
  await daemon.signIn(WORK_PLAN, RILEY_AT_WORK)
  const [home, work] = [daemon.read(HOME_PLAN), daemon.read(WORK_PLAN)]
  await daemon.allow(WORK_PLAN)
  assert.deepEqual(await daemon.signOut(HOME_PLAN), { status: 200, body: { confirmed: true } })
  assert.ok(isRevoked(home.tokens.refresh))
  assert.deepEqual(daemon.files(), [`${WORK_PLAN}.json`, "host"])
  // Again changes nothing, for example if the server didn't hear the answer.
  assert.deepEqual(await daemon.signOut(HOME_PLAN), { status: 200, body: { confirmed: true } })
  assert.ok(!isRevoked(work.tokens.refresh))

  // The login goes from here even if OpenAI can't hear that.
  openai.trouble = { [REVOKE]: 503 }
  assert.deepEqual(await daemon.signOut(WORK_PLAN), { status: 200, body: { confirmed: false } })
  // Nothing about the login or the account.
  assert.deepEqual(daemon.read(WORK_PLAN), { unsure: true })
  assert.deepEqual(daemon.files(), [`${WORK_PLAN}.json`, "host"])
  assert.ok(!isRevoked(work.tokens.refresh))
  // Riley has to hear that, also if the server didn't hear it the first time and OpenAI is back.
  openai.trouble = {}
  assert.deepEqual(await daemon.signOut(WORK_PLAN), { status: 200, body: { confirmed: false } })
  await daemon.kill()
  await daemon.start()
  assert.deepEqual(await daemon.signOut(WORK_PLAN), { status: 200, body: { confirmed: false } })
  assert.deepEqual(daemon.read(WORK_PLAN), { unsure: true })

  // Until the server says that it knows. That never touches a login.
  await daemon.signIn(HOME_PLAN, RILEY)
  for (const id of [WORK_PLAN, HOME_PLAN]) assert.equal((await daemon.ask(`chatgpt/${id}/settle`, null)).status, 204)
  assert.deepEqual(daemon.files(), [`${HOME_PLAN}.json`, "host"])
  assert.ok(daemon.read(HOME_PLAN).tokens)
})

test("a login that can't be read doesn't count as ended at OpenAI", async () => {
  await daemon.signIn(HOME_PLAN, RILEY)
  await daemon.kill()
  writeFileSync(join(daemon.folder, `${HOME_PLAN}.json`), "{")
  await daemon.start()
  assert.deepEqual(await daemon.signOut(HOME_PLAN), { status: 200, body: { confirmed: false } })
  await daemon.kill()
  await daemon.start()
  assert.deepEqual(await daemon.signOut(HOME_PLAN), { status: 200, body: { confirmed: false } })
})

test("the same account twice doesn't end the first", async () => {
  openai.knowsClients = true
  await daemon.signIn(HOME_PLAN, RILEY)
  await daemon.plan(HOME_PLAN, signedIn)
  // OpenAI issued the same client, so this is certainly the same account.
  assert.deepEqual(await daemon.signIn(WORK_PLAN, RILEY), { same: HOME_PLAN, hint: "r…@example.com" })
  assert.deepEqual(daemon.files(), [`${HOME_PLAN}.json`, "host"])
  await daemon.lookAgain(HOME_PLAN)
  await daemon.plan(HOME_PLAN, signedIn)

  // Also right after a restart, when nothing asked for the first one yet.
  await daemon.kill()
  await daemon.start()
  assert.equal((await daemon.signIn(WORK_PLAN, RILEY)).same, HOME_PLAN)

  // With another client, it can be another workspace of the same person. Both work by themselves.
  openai.knowsClients = false
  const both = await daemon.signIn(THIRD_PLAN, RILEY)
  assert.deepEqual(both.alike, [HOME_PLAN])
  await daemon.allow(HOME_PLAN, THIRD_PLAN)
  for (const id of [HOME_PLAN, THIRD_PLAN]) await daemon.plan(id, signedIn)
  await daemon.signOut(THIRD_PLAN)
  await daemon.lookAgain(HOME_PLAN)
  await daemon.plan(HOME_PLAN, signedIn)
})

/** What the daemon of another computer of the same person says about its login. */
async function elsewhere(account) {
  const other = new Daemon()
  await other.start()
  try {
    await other.allow(THIRD_PLAN)
    await other.signIn(THIRD_PLAN, account)
    await other.plan(THIRD_PLAN, signedIn)
    const { whose } = (await other.ask(`chatgpt/${THIRD_PLAN}/whose`, null)).body
    assert.ok(!other.log.includes(whose.account) && !other.log.includes(whose.host), other.log)
    return whose
  } finally {
    await other.kill()
    rmSync(other.home, { recursive: true, force: true })
  }
}

/** All that is kept in a daemon, and what it wrote. */
function everything() {
  const files = readdirSync(daemon.home, { recursive: true, withFileTypes: true }).filter((one) => one.isFile())
  return [daemon.log, ...files.map((one) => readFileSync(join(one.parentPath, one.name), "latin1"))]
}

test("on another computer, only the same account is taken, and nothing of the comparison stays", async () => {
  const whose = await elsewhere(RILEY)
  assert.match(whose.host, /^urn:uuid:/)
  assert.match(whose.account, /^[\w-]{43}$/)
  const finishAs = async (account) => {
    const { address } = await daemon.begin(HOME_PLAN)
    const back = openai.signIn(address, account)
    return (await daemon.ask(`chatgpt/${HOME_PLAN}/finish`, { address: back, whose })).body
  }
  const before = new Set(openai.sessions.keys())
  const refused = await finishAs(RILEY_AT_WORK)
  assert.equal(refused.another, true)
  assert.match(refused.problem, /^That is another ChatGPT account than on your other computer, so nothing was saved here\./)
  assert.deepEqual(daemon.files(), ["host"])
  const [ended] = [...openai.sessions.keys()].filter((one) => !before.has(one))
  assert.ok(isRevoked(ended))
  // The next try isn't bound to that one.
  assert.deepEqual(await finishAs(RILEY), { hint: "r…@example.com", alike: [], compared: true })
  await daemon.plan(HOME_PLAN, signedIn)
  assert.notEqual(daemon.read(HOME_PLAN).account, whose.account)
  for (const content of everything())
    for (const secret of [whose.host, whose.account]) assert.ok(!content.includes(secret), daemon.log)
})

test("two logins that are there already can be compared, but only for sure", async () => {
  const isFor = async (id, whose) => (await daemon.ask(`chatgpt/${id}/is-for`, { whose })).body.same
  const whose = await elsewhere(RILEY)
  const nobody = (await daemon.ask(`chatgpt/${HOME_PLAN}/whose`, null)).body
  assert.deepEqual(nobody, { whose: null })
  assert.equal(await isFor(HOME_PLAN, whose), null)
  await daemon.signIn(HOME_PLAN, RILEY)
  await daemon.signIn(WORK_PLAN, RILEY_AT_WORK)
  assert.equal(await isFor(HOME_PLAN, whose), true)
  assert.equal(await isFor(WORK_PLAN, whose), false)
  for (const content of everything())
    for (const secret of [whose.host, whose.account]) assert.ok(!content.includes(secret), daemon.log)

  // One that OpenAI ended still says whose it was. After signing out, nothing does.
  const said = async (id) => (await daemon.ask(`chatgpt/${id}/whose`, null)).body.whose
  const before = await said(WORK_PLAN)
  openai.sessions.get(daemon.read(WORK_PLAN).tokens.refresh).revoked = true
  await daemon.lookAgain(WORK_PLAN, HOME_PLAN)
  await daemon.plan(WORK_PLAN, (plan) => !plan.signedIn)
  assert.deepEqual(await said(WORK_PLAN), before)
  assert.equal(await isFor(WORK_PLAN, whose), null)
  await daemon.signOut(WORK_PLAN)
  assert.equal(await said(WORK_PLAN), null)

  // If a login says nothing about whose it is, or something else than when they signed in.
  await daemon.signOut(HOME_PLAN)
  openai.isOpaque = true
  await daemon.signIn(HOME_PLAN, RILEY)
  assert.equal(await isFor(HOME_PLAN, whose), null)
  await daemon.signOut(HOME_PLAN)
  openai.isOpaque = false
  openai.claims = { sub: "somebody-else" }
  await daemon.signIn(HOME_PLAN, RILEY)
  assert.equal(await isFor(HOME_PLAN, whose), null)
})

test("nothing of what OpenAI says instead of a code is written down", async () => {
  openai.repeats = true
  await daemon.signIn(HOME_PLAN, RILEY)
  await until(() => daemon.log.includes("refused a sign-in: 400\n"), () => daemon.log)
  assert.ok(!daemon.log.includes("I got"), daemon.log)

  Object.assign(openai, { repeats: false, lifetime: 0 })
  await daemon.signIn(HOME_PLAN, RILEY)
  openai.repeats = true
  await daemon.lookAgain(HOME_PLAN)
  await until(() => /didn't renew the login: 400\s/.test(daemon.log), () => daemon.log)
  assert.ok(!daemon.log.includes("I got"), daemon.log)
})
