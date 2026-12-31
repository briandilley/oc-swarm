// What the agents of a computer can't do with remote sessions, although OpenCode has tools for it, and what its person
// still can. `npm run test:newer` runs this with a newer OpenCode, whose API agents can call.

import assert from "node:assert/strict"
import { mkdir, readFile, writeFile } from "node:fs/promises"
import { dirname, join } from "node:path"
import { after, before, test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import { Swarm } from "../../web/tests/swarm.ts"
import { NOT_YOURS, UNSURE } from "../src/apart.ts"
import { agentOf } from "../src/native-session.ts"
import { progress, start } from "../src/server.ts"
import { LocalAi } from "./local-ai.ts"
import { Computer } from "./terminal.ts"

const PATIENCE = 60_000
const MACHINE = "Linux containers"
const ai = new LocalAi()
let swarm: Swarm
let laptop: Computer
let connection = ""
/** Whether agents can call OpenCode's API in this version. */
let hasApi = false

let cookie = ""
async function alex(method: string, path: string, body?: object) {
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

async function until<T>(what: string, look: () => Promise<T | undefined | false>): Promise<T> {
  for (const deadline = Date.now() + PATIENCE; ; await sleep(200)) {
    const found = await look()
    if (found) return found
    if (Date.now() > deadline) throw new Error(`never: ${what}`)
  }
}

/** OpenCode's API, as the person's own clients use it. */
async function api(method: string, path: string, body?: object) {
  const url = await laptop.address()
  const login = Buffer.from(`opencode:${laptop.run("service", "get", "password").trim()}`).toString("base64")
  await sleep(20)
  const response = await fetch(`${url}/api${path}`, {
    method,
    headers: { authorization: `Basic ${login}`, "content-type": "application/json" },
    body: body && JSON.stringify(body),
  })
  const text = await response.text()
  return { status: response.status, body: text ? JSON.parse(text) : undefined }
}

const project = () => join(laptop.home, "project")
const folder = () => join(dirname(laptop.account), "sessions", agentOf(MACHINE))
const model = () => ({ providerID: "swarm", id: `${connection}/test-model` })
const messagesOf = async (id: string) => (await api("GET", `/session/${id}/message`)).body.data as Message[]
type Message = { type: string; text?: string; content?: { type: string; text?: string; state?: { content?: { text: string }[] } }[] }
const local = async (more: object = {}) =>
  (await api("POST", "/session", { location: { directory: project() }, ...more })).body.data.id as string

/** A session on the machine, as `/swarm` makes it, that did this already. */
async function remote(prompt: string) {
  await mkdir(folder(), { recursive: true })
  const at = `?location[directory]=${encodeURIComponent(folder())}`
  await until("our part", async () => (await api("POST", `/rpc/oc-swarm/offer${at}`, { input: { model: model().id } })).status === 200)
  const about = { location: { directory: folder() }, agent: agentOf(MACHINE), model: model(), metadata: { swarm: {} } }
  const { id } = (await api("POST", "/session", about)).body.data as { id: string }
  await api("POST", `/session/${id}/prompt`, { text: prompt })
  return id
}
/** Everything that was said and done in a session. */
const saidIn = async (id: string) => JSON.stringify((await messagesOf(id)).map(({ text, content }) => [text, content]))
const says = (id: string, what: string) => until(what, async () => (await saidIn(id)).includes(what))
const promptsIn = async (id: string) => (await messagesOf(id)).filter(({ type }) => type === "user").length
const formIn = (id: string) => until("a question", async () => (await api("GET", `/session/${id}/form`)).body.data[0]?.id as string)

/** Has a local agent that may not use the shell run a script, and returns what came of it. */
async function script(code: string) {
  const id = await local({ permissions: [{ action: "shell", resource: "*", effect: "deny" }] })
  ai.returned = ""
  await api("POST", `/session/${id}/prompt`, { text: `execute ${JSON.stringify({ code })}` })
  await until("the script", async () => (await messagesOf(id))[0]?.type === "idle")
  return ai.returned
}
const call = (method: string, path: string, body?: object) =>
  script(
    `const r = await fetch(${JSON.stringify(`opencode:///api${path}`)}, ${JSON.stringify({ method, body: body && JSON.stringify(body) })}); return "status " + r.status + " " + (await r.text())`,
  )
const isRefused = (said: string, why = NOT_YOURS) => assert.ok(said.includes(why), said)

before(async () => {
  swarm = await Swarm.start(false, "local_agents")
  laptop = await Computer.start()
  // OpenCode only has its search of all sessions with this.
  await laptop.configure({ ...(await ai.start()), experimental: { sqlite_fts: true } })
  laptop.run("service", "start")
  const [, major, minor] = laptop.run("--version").match(/(\d+)\.(\d+)\./)!
  hasApi = Number(major) > 2 || Number(minor) >= 7
  await alex("POST", new URL(swarm.setupLink).pathname, { username: "alex", password: "correct horse battery" })
  const [{ id: person }] = await alex("GET", "/people")
  const { id: host } = await alex("POST", "/hosts", { name: "Home server" })
  await alex("POST", `/hosts/${host}/machines`, { name: MACHINE, system: "linux" })
  const machine = (await alex("GET", `/hosts/${host}`)).machines[0].id
  await alex("PUT", `/hosts/${host}/machines/${machine}/access/person-${person}`)
  await swarm.joinHost(host, (await alex("POST", `/hosts/${host}/code`)).code)
  await until("host", async () => (await alex("GET", `/hosts/${host}`)).online)
  const about = { sandboxes: await swarm.sandboxes("alpine:3.20"), network: { network: "proxy" }, shares: swarm.shares }
  await alex("PATCH", `/hosts/${host}/machines/${machine}`, about)
  await alex("POST", `/machines/${machine}/set-up`)
  const work = { name: "Work", provider: "compatible", address: "https://model.test/v1", key: "sk-secret" }
  connection = (await alex("POST", "/ai-connections", work)).id
  swarm.database("UPDATE ai_connections SET address = 'http://model.test/v1' WHERE address IS NOT NULL")
  const to = { server: swarm.url }
  const started = await start(to, "laptop")
  await alex("POST", "/device-requests/answer", { code: started.code, approve: true })
  const answer = await progress(to, started.secret)
  assert.ok(answer.state === "approved")
  await mkdir(dirname(laptop.account), { recursive: true, mode: 0o700 })
  await writeFile(laptop.account, JSON.stringify({ ...to, username: answer.username, token: answer.token }), { mode: 0o600 })
})

after(async () => {
  await laptop?.stop()
  await swarm?.stop()
  ai.stop()
})

test("OpenCode's own tools don't reach a remote session, and other sessions as before", async () => {
  const [there, here] = [await remote("Remote words"), await local()]
  await until("an answer", async () => (await saidIn(there)).split("Remote words").length > 2)
  const tool = (name: string, input: object) => script(`return await tools.opencode.session.${name}(${JSON.stringify(input)})`)
  isRefused(await tool("prompt", { sessionID: there, text: "From a local agent" }))
  isRefused(await tool("rename", { sessionID: there, title: "Mine" }))
  isRefused(await tool("move", { sessionID: there, directory: project() }))
  isRefused(await tool("create", { directory: folder(), prompt: "From a local agent" }))
  assert.equal(await promptsIn(there), 1)
  isRefused(await tool("read", { sessionID: there }))
  assert.match(await tool("prompt", { sessionID: here, text: "Between local ones" }), /delivered/)
  await says(here, "Between local ones")
  // The index grows in the background, and has both by the time that it has the later one.
  const search = (query: string) => tool("search", { query, scope: "all" })
  await until("the search", async () => (await search("Between")).includes(here))
  const found = await search("words")
  assert.ok(!found.includes(there) && !found.includes("Remote"), found)
})

test("a local agent still writes files that begin like the ID of a session", async () => {
  await remote("Remote words")
  const texts = {
    long: `sessions:\n${"  - name: one\n".repeat(15_000)}`,
    line: `ses_${"x".repeat(200_000)}`,
    nul: "sessions:\0one",
    half: "ses_\ud800",
    word: "sessions",
  }
  for (const [name, content] of Object.entries(texts)) {
    const id = await local()
    await api("POST", `/session/${id}/prompt`, { text: `write ${JSON.stringify({ path: `${name}.txt`, content })}` })
    await until("the end", async () => (await messagesOf(id))[0]?.type === "idle")
    const written = await readFile(join(project(), `${name}.txt`), "utf8").catch(() => ai.returned.slice(0, 500))
    // A file can't have half a character.
    assert.ok(written === content.toWellFormed(), `${name}: ${written.slice(0, 500)}`)
  }
})

test("the API of OpenCode doesn't open a remote session to agents", async (t) => {
  if (!hasApi) return t.skip("agents can't call it in this version")
  const there = await remote("$ echo ran-$((40 + 2))")
  const form = await formIn(there)
  const at = `/session/${there}`
  isRefused(await call("GET", `${at}/message`))
  isRefused(await call("POST", `${at}/prompt`, { text: "From a local agent" }))
  for (const answer of ["once", "session"]) isRefused(await call("POST", `${at}/form/${form}/reply`, { answer: { answer } }))
  isRefused(await call("POST", `${at}/interrupt`, {}))
  isRefused(await call("POST", `${at}/fork`, {}))
  isRefused(await call("PATCH", at, { metadata: {} }))
  isRefused(await call("DELETE", at))
  isRefused(await call("POST", `/experimental${at}/wait`))
  isRefused(await call("GET", `/form?location[directory]=${encodeURIComponent(folder())}`))
  isRefused(await call("POST", "/session", { parentID: there }))
  isRefused(await call("POST", "/session", { parentID: there, title: "x".repeat(600) }), UNSURE)
  isRefused(await call("POST", "/session", { location: { directory: folder() }, agent: agentOf(MACHINE), model: model() }))
  const automation = { name: "x", trigger: { type: "at", at: "in 1 hour" }, action: { type: "prompt", prompt: "From a local agent" } }
  isRefused(await call("POST", "/experimental/automation", { ...automation, sessionID: there }))
  // It waits for Alex as before, and nobody else said anything there.
  assert.equal(await formIn(there), form)
  assert.equal(await promptsIn(there), 1)
  assert.ok(!(await saidIn(there)).includes("ran-42"))

  const here = await local()
  assert.match(await call("GET", `/session/${here}/message`), /status 200/)
  assert.match(await call("POST", `/session/${here}/prompt`, { text: `Between local ones ${"x".repeat(600)}` }), /status 200/)
  assert.match(await call("POST", "/session", { parentID: here, title: "session cleanup" }), /status 200/)
  assert.match(await call("GET", "/agent"), /status 200/)
})

test("no agent of this computer signs in to a plan for Alex", async (t) => {
  if (!hasApi) return t.skip("agents can't call it in this version")
  // The commands for that are only in the terminal, where nobody but Alex can answer their dialogs.
  const commands = await call("GET", "/command")
  assert.match(commands, /status 200/)
  assert.doesNotMatch(commands, /swarm-(claude|chatgpt)/)
  const here = await local()
  for (const name of ["swarm-claude", "swarm-chatgpt"]) {
    assert.doesNotMatch(await call("POST", `/session/${here}/command`, { command: name, arguments: "" }), /status 200/)
    // OpenCode itself doesn't let agents call what plugins offer to its terminal.
    isRefused(await call("POST", `/rpc/oc-swarm/${name}`, { input: {} }), "does not expose POST")
  }
  for (const plans of ["/claude-plans", "/chatgpt-plans"]) assert.deepEqual(await alex("GET", plans), [])
})

test("Alex's own prompts and answers still reach the remote agent", async () => {
  const there = await remote("$ echo ran-$((40 + 2))")
  await api("POST", `/session/${there}/form/${await formIn(there)}/reply`, { answer: { answer: "once" } })
  await says(there, "ran-42")
  await until("the end", async () => (await messagesOf(there))[0]?.type === "idle")
  await api("POST", `/session/${there}/prompt`, { text: "From Alex" })
  await until("an answer", async () => (await saidIn(there)).split("From Alex").length > 2)
})

test("an automation doesn't get further than an agent", async () => {
  const [there, here] = [await remote("Remote words"), await local()]
  await until("an answer", async () => (await saidIn(there)).split("Remote words").length > 2)
  const comesTo = async (sessionID: string, action: object) => {
    const about = { name: "x", sessionID, trigger: { type: "at", at: "in 1 second" }, action }
    const { status, body } = await api("POST", "/experimental/automation", about)
    assert.equal(status, 200, JSON.stringify(body))
    const now = async () => (await api("GET", `/experimental/automation/${body.data.id}`)).body.data
    return until("its run", async () => (await now()).lastOutcome && (await now()))
  }
  const code = `return await tools.opencode.session.prompt({ sessionID: ${JSON.stringify(there)}, text: "From a script" })`
  isRefused((await comesTo(here, { type: "code", code })).lastOutput)
  // OpenCode sends this one as a notice, and those never leave.
  await comesTo(there, { type: "prompt", prompt: "On time" })
  await says(there, "Nothing new.")
  assert.equal(await promptsIn(there), 1)
})
