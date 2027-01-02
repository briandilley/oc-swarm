import assert from "node:assert/strict"
import { type ChildProcess, spawn } from "node:child_process"
import { randomBytes } from "node:crypto"
import { cp, mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { after, before, test } from "node:test"
import { setTimeout as sleep } from "node:timers/promises"

import type { Entry } from "../src/conversation.ts"
import { NOT_YET } from "../src/native-session.ts"
import { historyOf } from "../src/phones-history.ts"
import { opencode } from "./opencode.ts"
import { PhonesServer } from "./phones-server.ts"

const plugin = new URL("..", import.meta.url).pathname

/** One person's OpenCode, as the keeper of the container starts it. */
class Phones {
  readonly home: string
  readonly server: PhonesServer
  private readonly password = randomBytes(16).toString("hex")
  private child: ChildProcess | undefined
  private address = ""

  private constructor(home: string) {
    this.home = home
    this.server = new PhonesServer(join(home, "s"))
  }

  static async make() {
    // Sockets only have room for a short path.
    const phones = new Phones(await realpath(await mkdtemp(join(process.platform === "darwin" ? "/tmp" : tmpdir(), "ph-"))))
    await mkdir(join(phones.home, "start"))
    for (const part of ["package.json", "src"]) await cp(join(plugin, part), join(phones.home, "plugin", part), { recursive: true })
    await writeFile(join(phones.home, "opencode.json"), JSON.stringify({ update: "disable", plugins: [join(phones.home, "plugin")] }))
    return phones
  }

  /** Returns once the list is complete. */
  async start() {
    const { home } = this
    const at = (name: string) => join(home, name)
    this.child = spawn(opencode, ["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"], {
      cwd: at("start"),
      stdio: ["pipe", "pipe", process.env.SWARM_TEST_SHOW ? "inherit" : "ignore"],
      env: {
        HOME: home,
        TMPDIR: at("start"),
        PATH: `${join(process.execPath, "..")}:/usr/bin:/bin`,
        XDG_CONFIG_HOME: at("config"),
        XDG_DATA_HOME: at("data"),
        XDG_STATE_HOME: at("state"),
        XDG_CACHE_HOME: at("cache"),
        OPENCODE_CONFIG: at("opencode.json"),
        OPENCODE_DISABLE_MODELS_FETCH: "1",
        OPENCODE_DISABLE_FREE_MODELS: "1",
        OPENCODE_PASSWORD: this.password,
        SWARM_PHONES_PASSWORD: this.password,
        SWARM_PHONES_SOCKET: at("s"),
      },
    })
    const said = await new Promise<string>((done) => this.child!.stdout!.once("data", (text) => done(String(text))))
    this.address = JSON.parse(said).url
    const fill = () => this.ask("POST", `/api/rpc/oc-swarm-phones/fill${within(at("start"))}`, { input: { address: this.address } })
    for (const end = Date.now() + 30_000; (await fill()).status !== 200; await sleep(50)) assert.ok(Date.now() < end, "it never filled")
  }

  async stop() {
    const ended = new Promise((done) => this.child?.once("exit", done))
    this.child?.stdin?.end()
    await ended
  }

  async close() {
    await this.stop()
    this.server.close()
    await rm(this.home, { recursive: true })
  }

  folder = (machine: string) => join(this.home, "data/oc-swarm/sessions", machine)

  ask(method: string, path: string, body?: object) {
    const authorization = `Basic ${Buffer.from(`opencode:${this.password}`).toString("base64")}`
    return fetch(this.address + path, {
      method,
      headers: { authorization, "content-type": "application/json" },
      ...(body && { body: JSON.stringify(body) }),
    })
  }

  async get(path: string) {
    const response = await this.ask("GET", path)
    assert.ok(response.ok, `${path}: ${response.status} ${await response.clone().text()}`)
    return (await response.json()).data
  }

  async post(path: string, body: object) {
    const response = await this.ask("POST", path, body)
    const text = await response.text()
    assert.ok(response.ok, `${path}: ${response.status} ${text}`)
    return text && JSON.parse(text).data
  }

  /** The one that shows this remote session. */
  async local(remote: string) {
    const all: any[] = await this.get("/api/session?limit=200")
    const found = all.filter(({ metadata }) => metadata?.swarm?.remote === remote)
    assert.ok(found.length < 2, `${remote} is there ${found.length} times`)
    return found[0]
  }

  /** What someone sees in a session, the oldest first. */
  async shown(local: string) {
    const messages: any[] = await this.get(`/api/session/${local}/message?limit=200&order=asc`)
    return messages.flatMap(({ type, text, content }) =>
      type === "user" ? [`> ${text}`] : (content ?? []).flatMap((part: any) => (part.type === "text" ? [part.text] : [])),
    )
  }
}

const within = (directory: string) => `?${new URLSearchParams({ "location[directory]": directory })}`

async function eventually<T>(what: string, look: () => Promise<T | undefined | false>): Promise<T> {
  for (const end = Date.now() + 30_000; Date.now() < end; await sleep(100)) {
    const found = await look()
    if (found) return found
  }
  throw new Error(`this never happened: ${what}`)
}

let phones: Phones
before(async () => {
  phones = await Phones.make()
  const { server } = phones
  for (let at = 0; at < 55; at++) {
    server.start(`old-${at}`)
    server.turn(`old-${at}`, `Prompt ${at}`, `Answer ${at}`)
  }
  server.start("office", {}, server.machines[1])
  server.turn("office", "In the office", "Yes")
  await phones.start()
})
after(() => phones?.close())

test("the newest sessions are there before the first answer, and older ones if their agent works", async () => {
  const all: any[] = await phones.get("/api/session?limit=200")
  assert.equal(all.length, 50)
  assert.equal(await phones.local("old-0"), undefined)
  const newest = await phones.local("old-54")
  assert.equal(newest.title, "About old-54")
  assert.equal(newest.location.directory, phones.folder("Linux Containers"))
  assert.deepEqual(await phones.shown(newest.id), ["> Prompt 54", "Answer 54"])
  assert.match((await phones.local("office")).location.directory, /\/B-ro\.[0-9a-f]{12}$/)
  phones.server.happens("old-0", { type: "prompt", id: "again", text: "Still there?" }, { type: "started" })
  const working = await eventually("the one at work comes", () => phones.local("old-0"))
  await eventually("its prompt shows", async () => (await phones.shown(working.id)).includes("> Still there?"))
  phones.server.happens("old-0", { type: "text", id: "text-again", text: "I am." }, { type: "ended" })
  await eventually("its answer shows", async () => (await phones.shown(working.id)).at(-1) === "I am.")
  assert.deepEqual(await phones.shown(working.id), ["> Prompt 0", "Answer 0", "> Still there?", "I am."])
})

test("a session that starts elsewhere appears by itself, and one that is deleted goes", async () => {
  const { server } = phones
  server.start("web")
  server.turn("web", "From the web page", "Done")
  const { id } = await eventually("it appears", () => phones.local("web"))
  assert.deepEqual(await phones.shown(id), ["> From the web page", "Done"])
  server.turn("web", "One more", "Done again")
  await eventually("it goes on", async () => (await phones.shown(id)).length === 4)
  server.sessions.splice(server.sessions.findIndex((one) => one.id === "web"), 1)
  await eventually("it goes", async () => !(await phones.local("web")))
})

test("the app says which sessions work without asking, and where to change that", async () => {
  const { server } = phones
  const starts: Entry = { type: "without-asking", on: true, by: "default" }
  server.start("free")
  server.happens("free", starts)
  server.turn("free", "Begin", "Done")
  const { id } = await eventually("it appears", () => phones.local("free"))
  const line = (who: string) =>
    `From now on, the agent works without asking. You chose that ${who}. Change it at https://swarm.example/sessions/free`
  assert.deepEqual(await phones.shown(id), [line("for all new sessions"), "> Begin", "Done"])
  // The app hears of this with what the agent does next.
  server.happens("free", { type: "without-asking", on: false, by: "owner", device: "Laptop" })
  server.turn("free", "Go on", "Done again")
  await eventually("it goes on", async () => (await phones.shown(id)).at(-1) === "Done again")
  assert.deepEqual((await phones.shown(id)).slice(3), [
    "> Go on",
    "From now on, the agent asks before each command. You chose that on “Laptop”.",
    "Done again",
  ])
})

test("the app says that a prompt woke the sandbox, and what ended there", async () => {
  const { server } = phones
  const woke: Entry = { type: "woke", ended: "These ended when it fell asleep: node." }
  const says = "Your sandbox was asleep. It wakes up first, and then the agent starts by itself. These ended when it fell asleep: node."
  server.start("slept")
  server.happens("slept", woke)
  server.turn("slept", "Begin", "Done")
  const { id } = await eventually("it appears", () => phones.local("slept"))
  assert.deepEqual(await phones.shown(id), [says, "> Begin", "Done"])
  server.happens("slept", woke)
  server.turn("slept", "Go on", "Done again")
  await eventually("it goes on", async () => (await phones.shown(id)).at(-1) === "Done again")
  assert.deepEqual((await phones.shown(id)).slice(3), ["> Go on", says, "Done again"])
})

test("a session that can't be read keeps no other one away, and comes later", async () => {
  const { server } = phones
  server.broken.add("broken")
  server.start("fine")
  server.turn("fine", "One", "Two")
  server.start("broken")
  server.turn("broken", "Three", "Four")
  await eventually("the other one comes", () => phones.local("fine"))
  assert.equal(await phones.local("broken"), undefined)
  server.broken.clear()
  const { id } = await eventually("it comes too", () => phones.local("broken"))
  assert.deepEqual(await phones.shown(id), ["> Three", "Four"])
})

test("someone goes on with a session, and its agent asks something", async () => {
  const { server } = phones
  const { id } = await phones.local("old-50")
  await phones.post(`/api/session/${id}/prompt`, { text: "Go on" })
  await eventually("it arrives", async () => server.asked.some(({ path, body }) => path === "/sessions/old-50/prompts" && body.text === "Go on"))
  server.happens("old-50", { type: "tool", id: "tool-1", name: "shell" }, { type: "input", id: "tool-1", input: { command: "make" } })
  server.happens("old-50", { type: "asks", id: "q-1", tool: "tool-1", name: "shell", input: { command: "make" }, similar: [], subagent: false })
  const [form] = await eventually("the question", async () => {
    const forms: any[] = await phones.get(`/api/session/${id}/form`)
    return forms.length > 0 && forms
  })
  assert.match(form.fields[0].description, /\$ make/)
  await phones.post(`/api/session/${id}/form/${form.id}/reply`, { answer: { answer: "once" } })
  await eventually("the answer arrives", async () => server.asked.some(({ path, body }) => path === "/sessions/old-50/questions/q-1" && body.answer === "once"))
  server.happens("old-50", { type: "result", id: "tool-1", failed: false, text: "built" }, { type: "text", id: "text-1", text: "It works." }, { type: "ended" })
  await eventually("the end", async () => (await phones.shown(id)).at(-1) === "It works.")
})

test("a new session in the folder of a machine starts there, and is there once", async () => {
  const { server } = phones
  const directory = phones.folder("Linux Containers")
  const id = "ses_fromphone000000000000001"
  const model = { providerID: "swarm", id: "work/small" }
  const prompt = { id: "msg_fromphone000000000000001", text: "Something new", delivery: "steer" }
  // The app sends both again if an answer got lost.
  for (let twice = 0; twice < 2; twice++) await phones.post("/api/session", { id, location: { directory }, model })
  for (let twice = 0; twice < 2; twice++) await phones.post(`/api/session/${id}/prompt`, prompt)
  const started = await eventually("it starts", async () => server.asked.find(({ path }) => path === "/sessions"))
  assert.equal(started.body.machineId, "m-1")
  assert.equal(started.body.sandboxId, "s-1")
  assert.equal(started.body.model, "small")
  // Notifications have to open this one.
  assert.equal(started.body.appSession, id)
  const remote = server.sessions[0]!.id
  await eventually("it belongs to it", async () => (await phones.local(remote))?.id === id)
  // Long enough for the list to be looked at again.
  await sleep(4_000)
  assert.equal((await phones.local(remote)).id, id)
  assert.equal(server.asked.filter(({ path }) => path === "/sessions").length, 1)
  server.sessions[0]!.title = "Building something"
  await eventually("its name", async () => (await phones.local(remote)).title === "Building something")
  await phones.post(`/api/session/${id}/prompt`, { ...prompt, id: "msg_fromphone000000000000002", text: "And more" })
  await phones.post(`/api/session/${id}/prompt`, { ...prompt, id: "msg_fromphone000000000000002", text: "And more" })
  await eventually("the next prompt", async () => server.asked.some(({ body }) => body?.text === "And more"))
  await phones.post(`/api/session/${id}/interrupt`, {})
  await eventually("it stops", async () => server.asked.some(({ path }) => path === `/sessions/${remote}/stop`))
  // OpenCode would now make a name of its own.
  await sleep(1_000)
  assert.equal((await phones.local(remote)).title, "Building something")
  assert.equal(server.asked.filter(({ body }) => body?.text === "And more").length, 1)
})

test("files that the phone sent go with their prompt, and the agent reads nothing of where they were", async () => {
  const { server } = phones
  const ids = ["0b6e3c1e-7a53-4a4c-9d0c-0f6f3f0b7a11", "5f0f4b5e-0d0b-4b0e-8a55-6d1d1b7f3c22", "9a1c2d3e-0d0b-4b0e-8a55-6d1d1b7f3c33"]
  const path = (at: number, name: string) => `/tmp/uploads/${ids[at]}/${name}`
  const prompt = (at: number, name: string, text = "") => ({
    text: `${text && `${text}\n`}Attached file: \`${path(at, name)}\``,
    metadata: { attachments: [{ name, mime: "video/quicktime", path: path(at, name) }] },
  })
  const uploads = () => server.asked.filter((one) => one.path.startsWith("/prompt-files/")).length
  const before = uploads()
  const directory = phones.folder("Linux Containers")
  const { id } = await phones.post("/api/session", { location: { directory } })
  const uri = `data:image/png;base64,${Buffer.from("a picture").toString("base64")}`
  await phones.post(`/api/session/${id}/prompt`, { ...prompt(0, "clip.mov", "Watch this"), files: [{ uri, name: "shot.png" }] })
  const started = await eventually("it starts", async () => server.asked.find(({ body }) => body?.text === "Watch this"))
  assert.equal(started.body.files.length, 2)
  assert.equal(started.body.files[0], ids[0])
  // One while the agent works, and one after it.
  await phones.post(`/api/session/${id}/prompt`, { ...prompt(1, "notes.pdf", "And this"), delivery: "steer" })
  const next = await eventually("the next", async () => server.asked.find(({ body }) => body?.text === "And this"))
  assert.deepEqual(next.body.files, [ids[1]])
  const remote = server.sessions[0]!.id
  server.happens(remote, { type: "text", id: "seen", text: "Seen." }, { type: "ended" })
  await eventually("the end", async () => (await phones.shown(id)).at(-1) === "Seen.")
  await eventually("its name", async () => (await phones.local(remote))?.title === "Watch this")
  await phones.post(`/api/session/${id}/prompt`, prompt(2, "only.txt"))
  const alone = await eventually("one without words", async () => server.asked.find(({ body }) => body?.text === "only.txt"))
  assert.deepEqual(alone.body.files, [ids[2]])
  server.happens(remote, { type: "ended" })
  // Only the picture came through here.
  assert.equal(uploads(), before + 1)
  // The app shows the files by this, instead of the lines.
  const messages: any[] = await phones.get(`/api/session/${id}/message?limit=200&order=asc`)
  const shown = messages.filter(({ type }) => type === "user").map(({ metadata }) => metadata.attachments?.[0].name)
  assert.deepEqual(shown, ["clip.mov", "notes.pdf", "only.txt"])
})

test("without a name from the server, a new session is called like its prompt, and no AI is asked", async () => {
  const { server } = phones
  const { directory } = (await phones.local("office")).location
  const { id } = await phones.post("/api/session", { location: { directory } })
  const uri = `data:image/png;base64,${Buffer.from("a picture").toString("base64")}`
  await phones.post(`/api/session/${id}/prompt`, { text: "Water the plants", files: [{ uri, name: "plants.png" }] })
  const started = await eventually("it starts", async () => server.asked.find(({ body }) => body?.text === "Water the plants"))
  assert.equal(started.body.machineId, "m-2")
  const [file] = started.body.files
  assert.equal(server.asked.find(({ path }) => path === `/prompt-files/${file}`)?.body, "a picture")
  const remote = server.sessions[0]!.id
  server.happens(remote, { type: "text", id: "plants", text: "Done." }, { type: "ended" })
  await eventually("its name", async () => (await phones.local(remote))?.title === "Water the plants")
  assert.equal((await phones.local(remote)).id, id)
})

test("a machine that nobody set up says what to do, and works after that", async () => {
  const { server } = phones
  const { id } = await phones.post("/api/session", { location: { directory: phones.folder("Attic") } })
  const answers = async () => ((await phones.get(`/api/session/${id}/message?limit=200&order=asc`)) as any[]).filter(({ type }) => type === "assistant")
  await phones.post(`/api/session/${id}/prompt`, { text: "Look around" })
  const [refused] = await eventually("a reason", async () => {
    const all = await answers()
    return all.some(({ error }) => error) && all
  })
  assert.match(refused.error.message, /^Not sent\. Set up “Attic” on the swarm's web page first, then send this again\.$/)
  assert.ok(!server.asked.some(({ body }) => body?.text === "Look around"))
  server.machines[2]!.personal.push({ id: "s-3", unavailable: null })
  await phones.post(`/api/session/${id}/prompt`, { text: "Look around again" })
  const started = await eventually("it starts", async () => server.asked.find(({ body }) => body?.text === "Look around again"))
  assert.equal(started.body.sandboxId, "s-3")
})

test("an archived session stays archived, and a name from the phone stays", async () => {
  const { server } = phones
  const change = async (remote: string, body: object) => {
    const { id } = await phones.local(remote)
    assert.ok((await phones.ask("PATCH", `/api/session/${id}`, body)).ok)
    return id
  }
  const archived = await change("old-40", { archived: true })
  await change("old-41", { title: "Mine" })
  server.sessions.find(({ id }) => id === "old-42")!.title = "The AI's name for it"
  await eventually("the new title", async () => (await phones.local("old-42")).title === "The AI's name for it")
  for (const id of ["old-40", "old-41"]) server.turn(id, "Later", "Yes")
  await phones.stop()
  for (const id of ["old-40", "old-41"]) server.turn(id, "Even later", "Yes")
  await phones.start()
  assert.ok((await phones.local("old-40")).time.archived)
  assert.equal((await phones.local("old-41")).title, "Mine")
  assert.equal((await phones.shown(archived)).at(-2), "> Even later")
})

test("a question from before, and an agent at work, are there after a start", async () => {
  const { server } = phones
  await phones.stop()
  const shell = (id: string) => [
    { type: "tool", id, name: "shell" },
    { type: "input", id, input: { command: "make" } },
  ] as Entry[]
  server.start("asks")
  server.turn("asks", "First", "Done")
  server.happens("asks", { type: "prompt", id: "p-asks", text: "Second" }, { type: "started" }, ...shell("t-asks"))
  server.happens("asks", { type: "asks", id: "q-asks", tool: "t-asks", name: "shell", input: { command: "make" }, similar: [], subagent: false })
  server.start("works")
  server.happens("works", { type: "prompt", id: "p-works", text: "Work" }, { type: "started" }, { type: "text", id: "x-works", text: "I begin." })
  await phones.start()
  const asks = await phones.local("asks")
  const [form] = await eventually("the question", async () => {
    const forms: any[] = await phones.get(`/api/session/${asks.id}/form`)
    return forms.length > 0 && forms
  })
  await phones.post(`/api/session/${asks.id}/form/${form.id}/reply`, { answer: { answer: "once" } })
  await eventually("the answer arrives", async () => server.asked.some(({ path }) => path === "/sessions/asks/questions/q-asks"))
  server.happens("asks", { type: "result", id: "t-asks", failed: false, text: "built" }, { type: "text", id: "x-asks", text: "It works." }, { type: "ended" })
  const works = await phones.local("works")
  // OpenCode ends while the agent works, such as because nobody looks.
  await eventually("it follows", async () => (await phones.shown(works.id)).includes("I begin."))
  await phones.stop()
  server.happens("works", { type: "text", id: "y-works", text: "I am done." }, { type: "ended" })
  await phones.start()
  await eventually("the rest", async () => (await phones.shown(works.id)).at(-1) === "I am done.")
  assert.deepEqual(await phones.shown(works.id), ["> Work", "I begin.", "I am done."])
  await eventually("the end", async () => (await phones.shown(asks.id)).at(-1) === "It works.")
  assert.deepEqual(await phones.shown(asks.id), ["> First", "Done", "> Second", "It works."])
})

test("a stop from the phone that got lost arrives later, also after a restart", async () => {
  const { server } = phones
  server.start("stopped")
  server.turn("stopped", "First", "Done")
  const { id } = await eventually("the session", () => phones.local("stopped"))
  await phones.post(`/api/session/${id}/prompt`, { text: "Work" })
  await eventually("the work", async () => server.asked.some(({ path }) => path === "/sessions/stopped/prompts"))
  const stops = () => server.asked.filter(({ path }) => path === "/sessions/stopped/stop").map(({ body }) => body)
  server.losesStops = true
  await sleep(1_000)
  await phones.post(`/api/session/${id}/interrupt`, {})
  await eventually("that it isn't known", async () => (await phones.shown(id)).at(-1) === NOT_YET)
  await phones.stop()
  await phones.start()
  server.losesStops = false
  const last = await eventually("the end", async () => {
    const all = await phones.shown(id)
    return all.some((text) => text.startsWith("Your stop from")) && all
  })
  assert.match(last.join("\n"), /Your stop from 1 minute ago has arrived now, and the agent stopped\./)
  const [first, ...more] = stops()
  assert.equal(first.ifNothingAfter, undefined)
  assert.ok(more.length)
  for (const one of more) assert.deepEqual(one, { lastPrompt: first.lastPrompt, ifNothingAfter: { seen: one.ifNothingAfter.seen, prompts: [first.lastPrompt] } })
})

test("after a restart, each session is the same one with what happened meanwhile", async () => {
  const { server } = phones
  const before = await phones.local("old-54")
  await phones.stop()
  server.turn("old-54", "Meanwhile", "Yes")
  await phones.start()
  const now = await phones.local("old-54")
  assert.equal(now.id, before.id)
  assert.deepEqual(await phones.shown(now.id), ["> Prompt 54", "Answer 54", "> Meanwhile", "Yes"])
})

test("nothing runs or answers here", async () => {
  const start = join(phones.home, "start")
  const { id } = await phones.post("/api/session", { location: { directory: start } })
  await phones.ask("POST", `/api/session/${id}/prompt`, { text: "Hello" })
  await sleep(1_000)
  assert.deepEqual(await phones.shown(id), ["> Hello"])
  assert.deepEqual([...phones.server.paths].sort(), [
    "GET /address",
    "GET /ai-connections",
    "GET /ai-connections/work/models",
    "GET /machines",
    "GET /prompts/…",
    "GET /sessions",
    "GET /sessions/…",
    "GET /sessions/…/entries",
    "POST /sessions",
    "POST /sessions/…/prompts",
    "POST /sessions/…/questions/…",
    "POST /sessions/…/stop",
    "PUT /prompt-files/…",
  ])
})

test("a history ends before a turn that still goes on", () => {
  const about = { local: "ses_1", agent: "Linux", model: { providerID: "swarm", id: "a/b" }, at: 1_000_000 }
  const entries: Entry[] = [
    { number: 1, type: "prompt", id: "p1", text: "One", files: [{ name: "a.png", bytes: 3 }] },
    { number: 2, type: "started" },
    { number: 3, type: "tool", id: "t1", name: "shell" },
    { number: 4, type: "input", id: "t1", input: { command: "ls" } },
    { number: 5, type: "result", id: "t1", failed: true, text: "no" },
    { number: 6, type: "ended", problem: "The service is away." },
    { number: 7, type: "prompt", id: "p2", text: "Two" },
    { number: 8, type: "started" },
  ]
  const done = historyOf(entries, { ...about, working: true })
  assert.equal(done.seen, 6)
  assert.equal(done.prompt?.entry, "p1")
  const [prompt, answer, ...rest] = done.messages as any[]
  assert.equal(prompt.files[0].name, "a.png")
  assert.equal(answer.error.message, "The service is away.")
  assert.equal(answer.content[0].state.error.message, "no")
  assert.equal(rest.length, 1)
  const all = historyOf(entries, { ...about, working: false })
  assert.equal(all.seen, 8)
  assert.equal(all.prompt?.entry, "p2")
  assert.deepEqual(historyOf([], { ...about, working: true }), { messages: [], seen: 0 })
})
