// Models that Alex shares in the swarm, in ordinary sessions of a stock OpenCode on Riley's computer.

import assert from "node:assert/strict"
import { mkdir, readdir, readFile, rm, writeFile } from "node:fs/promises"
import { dirname, join } from "node:path"
import { after, afterEach, before, test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import { Swarm } from "../../web/tests/swarm.ts"
import { progress, start } from "../src/server.ts"
import { Cable } from "./cable.ts"
import { Models, PATHS } from "./model-server.ts"
import { Computer } from "./terminal.ts"

const PATIENCE = 30_000
/** What Alex calls them, what the model server calls them, and what they speak. */
const SHARED = [
  ["Coder", "org/real-coder", "chat-completions"],
  ["Thinker", "org/real-thinker", "messages"],
  ["Writer", "org/real-writer", "responses"],
  ["Helper", "real-helper:7b", "ollama"],
] as const
const PROVIDER = "swarm-models"
const NO_ACCESS = "You can't use this shared model any more. Choose another model."

const models = new Models()
let swarm: Swarm
let laptop: Computer
let cable: Cable
let token = ""
/** Paths in the API. */
let tower = ""
let riley = ""
const shared: { id: string; path: string }[] = []

let cookie = ""
async function browser(method: string, path: string, body?: object) {
  const response = await fetch(`${swarm.url}/api${path}`, {
    method,
    headers: { cookie, "content-type": "application/json", "sec-fetch-site": "same-origin" },
    body: body && JSON.stringify(body),
  })
  const text = await response.text()
  assert.ok(response.ok, `${method} ${path}: ${response.status} ${text}`)
  cookie = response.headers.get("set-cookie")?.split(";")[0] ?? cookie
  return text && JSON.parse(text)
}

async function until<T>(what: string, look: () => T | false | Promise<T | false>, patience = PATIENCE) {
  for (const deadline = Date.now() + patience; ; await sleep(50)) {
    const found = await look()
    if (found) return found as NonNullable<T>
    if (Date.now() > deadline) throw new Error(`never: ${what}`)
  }
}

/** OpenCode's public API. */
let opencode = { url: "", login: "" }
async function api(method: string, path: string, body?: object) {
  const response = await fetch(`${opencode.url}/api${path}`, {
    method,
    headers: { authorization: `Basic ${opencode.login}`, "content-type": "application/json" },
    body: body && JSON.stringify(body),
  })
  const text = await response.text()
  assert.ok(response.ok, `${method} ${path}: ${response.status} ${text}`)
  return text ? JSON.parse(text) : undefined
}

const project = () => join(laptop.home, "project")
type Offered = { id: string; name: string; providerID: string }
const offered = async () =>
  ((await api("GET", `/model?location[directory]=${encodeURIComponent(project())}`)).data as Offered[])
    .filter(({ providerID }) => providerID === PROVIDER)
    .map(({ name }) => name)
    .sort()

type Message = { type: string; text?: string; error?: { message: string }; content?: Part[] }
type Part = { type: string; text?: string; name?: string; state?: { content?: { text: string }[] } }

/** A session that uses the shared model with this number. */
async function session(number: number) {
  const model = { providerID: PROVIDER, id: shared[number]!.id }
  const { data } = await api("POST", "/session", { location: { directory: project() }, model })
  const at = `/session/${data.id}`
  const messages = async () => ((await api("GET", `${at}/message`)).data as Message[]).toReversed()
  const story = async () =>
    (await messages()).flatMap(({ type, text, content, error }) => {
      const said = (content ?? []).flatMap((part) =>
        part.type === "text" ? [part.text] : part.type === "tool" ? [`[${part.name}: ${part.state!.content?.[0]?.text}]`] : [],
      )
      if (type === "user") return [`Riley: ${text}`]
      if (type === "assistant") return said.length ? [said.join(" ")] : []
      return error ? [`Problem: ${error.message}`] : []
    })
  return {
    story,
    send: (text: string) => api("POST", `${at}/prompt`, { text }),
    stop: () => api("POST", `${at}/interrupt`),
    idle: () => until("idle", async () => (await messages()).at(-1)?.type === "idle" && story()),
  }
}

/** The request that the model works on right now. */
const running = () => until("a request at the model", () => models.asked.find((one) => one.running))

/** Takes a place at the model server, as someone else would. */
async function takePlace(number: number) {
  const left = new AbortController()
  const response = await fetch(`${swarm.url}/api/device/shared-models${PATHS[number]}`, {
    method: "POST",
    headers: { authorization: `Bearer ${token}` },
    body: JSON.stringify({
      model: shared[number]!.id,
      stream: true,
      messages: [{ role: "user", content: "take long" }],
      tools: [{ type: "function", function: { name: "read", parameters: {} } }],
    }),
    signal: left.signal,
  })
  assert.equal(response.status, 200)
  await running()
  models.asked = []
  return () => {
    left.abort()
    // Node ends a request as soon as nothing refers to its response any more.
    return response
  }
}

const placesAtOnce = (mostRequests: number) =>
  browser("PATCH", tower, { name: "Tower", address: swarm.modelServer, hostId: null, mostRequests })

const signIn = (server: string) =>
  writeFile(laptop.account, JSON.stringify({ server, username: "alex", token, version: 7 }), { mode: 0o600 })

before(async () => {
  swarm = await Swarm.start(false, "models")
  swarm.askModel = models.ask
  await browser("POST", new URL(swarm.setupLink).pathname, { username: "alex", password: "correct horse battery" })
  const [{ id }] = await browser("GET", "/people")
  riley = `person-${id}`
  const server = { name: "Tower", address: swarm.modelServer, key: "model-secret", mostRequests: 4, hostId: null }
  tower = `/model-servers/${(await browser("POST", "/model-servers", server)).id}`
  for (const [name, model, protocol] of SHARED) {
    const numbers = { context: 65536, longestAnswer: 8192, mostRequests: null }
    const { id } = await browser("POST", `${tower}/models`, { name, model, protocol, ...numbers, tools: true, pictures: true, everyone: false })
    const path = `${tower}/models/${id}`
    await browser("PUT", `${path}/access/${riley}`)
    shared.push({ id, path })
  }
  laptop = await Computer.start()
  await writeFile(join(project(), "a.txt"), "INSIDE")
  await laptop.configure({ permissions: [{ action: "*", resource: "*", effect: "allow" }] })
  laptop.run("service", "start")
  const url = laptop.run("service", "status").match(/http:\/\/\S+/)![0]!
  const login = Buffer.from(`opencode:${laptop.run("service", "get", "password").trim()}`).toString("base64")
  opencode = { url, login }
  await sleep(20)
  cable = await Cable.to(swarm.url)
})

after(async () => {
  await laptop?.stop()
  await cable?.stop()
  await swarm?.stop()
})

afterEach(async () => {
  models.asked = []
  models.down = false
  await placesAtOnce(4)
})

test("shared models are there as soon as someone signs in", async () => {
  assert.deepEqual(await offered(), [])
  const started = await start({ server: swarm.url }, "laptop")
  await browser("POST", "/device-requests/answer", { code: started.code, approve: true })
  const answer = await progress({ server: swarm.url }, started.secret)
  assert.ok(answer.state === "approved")
  token = answer.token
  await mkdir(dirname(laptop.account), { recursive: true, mode: 0o700 })
  await signIn(cable.url)
  await until("the list", async () => (await offered()).length > 0)
  assert.deepEqual(await offered(), ["Coder", "Helper", "Thinker", "Writer"])

  const terminal = await laptop.opencode()
  await terminal.command("/models")
  await terminal.shows("Shared local models")
  await terminal.capture("shared-models")
  await terminal.type("Coder")
  await terminal.enter()
  await terminal.shows("Coder Shared local models")
  await terminal.command("use a tool")
  await terminal.shows("All done")
  await terminal.capture("shared-model")
  await laptop.closeAll()
})

test("shared models use tools with every protocol, and nothing says where they are", async () => {
  for (const [number, path] of PATHS.entries()) {
    models.asked = []
    const chat = await session(number)
    await chat.send("use a tool")
    const [prompt, read, done, ...more] = await chat.idle()
    assert.equal(prompt, "Riley: use a tool")
    assert.match(read!, /^\[read: .*INSIDE/s, path)
    assert.deepEqual([done, ...more], ["All done"], path)
    assert.deepEqual(models.asked.map(({ path, model }) => [path, model]), [[path, SHARED[number]![1]], [path, SHARED[number]![1]]])
  }
  assert.match(models.asked[1]!.body, /"num_ctx":65536/)

  const secrets = ["model-secret", new URL(swarm.modelServer).host, "org/real-", "real-helper"]
  let read = 0
  for (const file of await readdir(laptop.home, { recursive: true, withFileTypes: true })) {
    if (!file.isFile()) continue
    const found = await readFile(join(file.parentPath, file.name))
    for (const secret of secrets) assert.ok(!found.includes(secret), `${secret} is in ${file.name}`)
    read++
  }
  assert.ok(read > 10)
})

test("a stopped session frees its place right away", async () => {
  for (const [number, path] of PATHS.entries()) {
    const chat = await session(number)
    await chat.send("take long")
    const one = await running()
    assert.equal(one.path, path)
    await until("its first word", async () => (await chat.story()).at(-1)?.startsWith("All"))
    await chat.stop()
    await until(`${path} ends`, () => !one.running, 2_000)
    models.asked = []
  }

  // The same for one that is still in line.
  await placesAtOnce(1)
  const leave = await takePlace(0)
  const [first, second] = [await session(0), await session(0)]
  await first.send("only answer first")
  await second.send("only answer second")
  await sleep(1_000)
  assert.equal(models.asked.length, 0)
  await first.stop()
  await first.idle()
  await sleep(500)
  leave()
  assert.equal((await second.idle()).at(-1), "All done")
  assert.deepEqual(models.asked.map(({ body }) => /answer (first|second)/.exec(body)![1]), ["second"])
})

test("OpenCode says that a session is in line, and how far", async () => {
  await placesAtOnce(1)
  const leave = await takePlace(0)
  const before = await session(0)
  const limits = `${tower}/models/${shared[0]!.id}/limits/${riley}`
  try {
    await before.send("only answer before")
    await sleep(500)
    const terminal = await laptop.opencode()
    await terminal.command("/models")
    await terminal.shows("Shared local models")
    await terminal.type("Coder")
    await terminal.enter()
    await terminal.shows("Coder Shared local models")
    await terminal.command("only answer")
    await terminal.shows("Waiting for a free place (2nd)")
    await terminal.capture("shared-model-in-line")
    await before.stop()
    await terminal.shows("Waiting for a free place (1st)")
    // With room for both, only the person's own limit is why.
    await browser("PUT", limits, { atOnce: 1, perMinute: null })
    await placesAtOnce(2)
    await terminal.shows("Waiting because of your limit for this model")
    await terminal.capture("shared-model-limited")
    await placesAtOnce(1)
    await terminal.shows("Waiting for a free place (1st)")
    leave()
    await terminal.shows("All done")
    await terminal.hides("Waiting for a free place")
  } finally {
    leave()
    await browser("DELETE", limits)
    await before.stop()
    await laptop.closeAll()
  }
})

test("a request in line survives a lost connection, and gets to the model once", async () => {
  await placesAtOnce(1)
  const leave = await takePlace(0)
  const chat = await session(0)
  await chat.send("only answer")
  await sleep(1_000)
  await cable.unplug()
  await sleep(500)
  await cable.plugIn()
  await sleep(3_000)
  assert.deepEqual(await chat.story(), ["Riley: only answer"])
  leave()
  assert.equal((await chat.idle()).at(-1), "All done")
  assert.equal(models.asked.length, 1)
})

test("a session says why there is no answer, keeps its work and goes on later", async () => {
  const chat = await session(3)
  models.down = true
  await chat.send("only answer")
  const problem = "Problem: The server of this model doesn't answer. Try again, or choose another model."
  assert.deepEqual(await chat.idle(), ["Riley: only answer", problem])
  models.down = false
  assert.equal(models.asked.length, 0)
  await chat.send("go on")
  assert.equal((await chat.idle()).at(-1), "All done")
  // The same model, which still sees everything.
  assert.deepEqual(models.asked.map(({ model }) => model), [SHARED[3][1]])
  assert.match(models.asked[0]!.body, /only answer.*go on/s)

  await cable.unplug()
  await chat.send("go on")
  assert.match((await chat.idle()).at(-1)!, /^Problem: Can't reach the swarm/)
  // Also when the list was asked for again.
  await sleep(5_000)
  assert.equal((await offered()).length, 4)
  await cable.plugIn()
  await chat.send("go on")
  assert.equal((await chat.idle()).at(-1), "All done")
})

test("running requests end with someone's access, and with their sign-in", async () => {
  const chat = await session(1)
  await chat.send("take long")
  const one = await running()
  await browser("DELETE", `${shared[1]!.path}/access/${riley}`)
  await until("it ends", () => !one.running)
  assert.match((await chat.idle()).at(-1)!, new RegExp(`^Problem: .*${NO_ACCESS}`))
  models.asked = []
  await chat.send("go on")
  assert.match((await chat.idle()).at(-1)!, /^Problem: This shared model doesn't exist, or you can't use it/)
  assert.equal(models.asked.length, 0)
  await until("it's gone", async () => (await offered()).length === 3)

  const other = await session(2)
  await other.send("take long")
  const two = await running()
  const signIns = (await browser("GET", "/sign-ins")) as { id: string; device: string | null }[]
  await browser("DELETE", `/sign-ins/${signIns.find(({ device }) => device)!.id}`)
  await until("it ends", () => !two.running)
  assert.match((await other.idle()).at(-1)!, /^Problem: .*You are signed out of the swarm/)
  await other.send("go on")
  assert.match((await other.idle()).at(-1)!, /^Problem: This computer isn't signed in to a swarm/)
  await until("they are gone", async () => (await offered()).length === 0)
  await rm(laptop.account)
})
