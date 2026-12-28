// Stands in for the agent daemon of this version. See README.md.
import { randomUUID } from "node:crypto"
import http from "node:http"

const say = (text) => console.error(text)
const text = (value) => typeof value === "string"
const number = Number.isInteger
const flag = (value) => typeof value === "boolean"
const maybe = (is) => (value) => value === null || is(value)
const many = (is) => (value) => Array.isArray(value) && value.every(is)
const numbers = (value) => typeof value === "object" && value !== null && Object.values(value).every(number)
const like = (fields) => (value) =>
  typeof value === "object" && value !== null && Object.entries(fields).every(([name, is]) => is(value[name]))

const object = (value) => typeof value === "object" && value !== null && !Array.isArray(value)

const prompt = like({
  id: text,
  text,
  // Missing until they are all in the sandbox.
  files: maybe(many(like({ name: text, path: text, bytes: number }))),
  sandbox: text,
  folder: maybe(text),
  connection: text,
  model: text,
  plan: flag,
  first: flag,
})

// Everything that this version reads. It ignores anything else.
const REQUESTS = {
  tools: like({
    tools: many(like({ name: text, description: text, input: object, device: text, server: text, tool: text })),
  }),
  calls: like({ failed: flag, content: many(like({ type: text })) }),
  connections: like({
    services: many(like({ id: text, provider: text, address: maybe(text), key: text, models: many(text) })),
    plan: flag,
    chatgpt: many(text),
  }),
  logins: () => true,
  follow: numbers,
  "plan/sign-out": () => true,
  prompts: prompt,
  "prompts-with-files": prompt,
  answers: like({ id: text, answer: (value) => ["once", "session", "refuse"].includes(value), reason: text }),
  stop: like({ sandbox: maybe(text), prompts: many(text), after: number }),
  usage: like({ counted: numbers, end: flag }),
  changes: like({ sandbox: text, folder: maybe(text) }),
  remove: like({ sandbox: maybe(text), folder: maybe(text) }),
}

const sessions = new Map()
/** The calls of shared tools that wait for the server, with their sessions. */
const calls = new Map()
let follower
const tell = (line) => follower?.write(`${JSON.stringify(line)}\n`)

class Session {
  entries = []
  prompts = new Set()
  open

  constructor(id) {
    this.id = id
  }

  add(entry) {
    this.entries.push(entry)
    tell({ session: this.id, n: this.entries.length, ...entry })
  }

  take({ id, text, files, connection, model }) {
    if (this.prompts.has(id)) return
    this.prompts.add(id)
    const added = files.map(({ name, bytes }) => ({ name, bytes }))
    this.add({ type: "prompt", id, text, ...(added.length ? { files: added } : {}) })
    if (this.prompts.size === 1) this.add({ type: "title", title: "The oldest" })
    this.add({ type: "started" })
    this.used = { connection, model }
    this.tool = `tool-${id}`
    if (text === "use a shared tool") return this.call()
    this.add({ type: "tool", id: this.tool, name: "shell" })
    this.add({ type: "input", id: this.tool, input: { command: text } })
    this.open = { type: "asks", id: `asks-${id}`, tool: this.tool, name: "shell", input: { command: text }, similar: ["ls *"], subagent: false }
    tell({ session: this.id, ...this.open })
  }

  /** The server asks about shared tools itself. This one is on no device. */
  call() {
    const input = { page: 1 }
    this.add({ type: "tool", id: this.tool, name: "notes_read" })
    this.add({ type: "input", id: this.tool, input })
    const [device, server] = [randomUUID(), randomUUID()]
    const wanted = { device, server, tool: "read", call: this.tool, name: "notes_read", input, subagent: false }
    const [id, over] = [randomUUID(), randomUUID()]
    calls.set(id, this)
    tell({ session: this.id, type: "call", id, ...wanted })
    tell({ session: this.id, type: "call", id: over, ...wanted })
    tell({ session: this.id, type: "call-over", id: over })
  }

  give({ failed, content }) {
    this.add({ type: "result", id: this.tool, failed, text: content.map(({ text }) => text).join() })
    this.add({ type: "ended" })
  }

  settle(answer) {
    if (!this.open) return
    tell({ session: this.id, type: "settled", id: this.open.id, ...answer })
    this.open = undefined
  }

  answer({ id, answer, reason }) {
    if (this.open?.id !== id) return
    this.settle({ answer, ...(reason ? { reason } : {}) })
    this.add({ type: "result", id: this.tool, failed: false, text: "ran" })
    const written = `text-${id}`
    tell({ session: this.id, type: "helping", helping: true })
    tell({ session: this.id, type: "helping", helping: false })
    tell({ session: this.id, type: "writing", texts: [{ id: written, text: "Still " }] })
    tell({ session: this.id, type: "more", id: written, text: "here" })
    this.add({ type: "retry", problem: "Try again" })
    this.add({ type: "thinking", id: `thinking-${id}`, text: "Hm" })
    this.add({ type: "text", id: written, text: "Still here" })
    this.add({ type: "ended" })
    tell({ session: this.id, type: "used" })
  }

  usage({ counted }) {
    const log = `ses_${this.id}`
    const last = this.entries.length
    const done = (counted[log] ?? 0) >= last || !this.used
    const at = Date.now()
    const used = { at, ...this.used, plan: false, input: 1000, output: 100, reasoning: 7, cacheRead: 10, cacheWrite: 0, cost: 0, unfinished: false }
    return {
      counted: done ? {} : { [log]: last },
      used: done ? [] : [used],
      worked: done ? [] : [{ from: at - 1000, to: at }],
      tools: done ? [] : [{ at, result: "ran" }],
      more: false,
    }
  }

  stop({ prompts }) {
    if (this.open) {
      this.settle({ answer: "none" })
      this.add({ type: "ended", stopped: true })
    }
    return { missing: prompts.filter((id) => !this.prompts.has(id)), last: this.entries.length }
  }
}

function follow(positions, response) {
  response.writeHead(200, { "content-type": "application/x-ndjson" }).flushHeaders()
  follower = response
  tell({ type: "plan", signedIn: null, login: null, models: [], limitedUntil: null, problem: null })
  tell({ type: "calling", ids: [...calls.keys()] })
  for (const [id, after] of Object.entries(positions)) {
    const session = sessions.get(id)
    tell({ session: id, type: "asking", ids: session?.open ? [session.open.id] : [] })
    for (const [index, entry] of (session?.entries ?? []).entries())
      if (index >= after) tell({ session: id, n: index + 1, ...entry })
    tell({ session: id, type: session || !after ? "synced" : "lost" })
  }
  const alive = setInterval(() => tell({ type: "alive" }), 5_000)
  response.on("close", () => clearInterval(alive))
}

function serve(url, body, response) {
  const [, kind, id, more] = url.split("/")
  const name = kind === "sessions" ? more : kind === "calls" ? kind : url.slice(1)
  if (!REQUESTS[name]?.(body)) {
    say(`wrong request: ${url} ${JSON.stringify(body)}`)
    return response.writeHead(400).end()
  }
  say(`understood ${name}`)
  const send = (value) => response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(value))
  const session = sessions.get(id)
  switch (name) {
    case "follow":
      return follow(body, response)
    case "calls":
      calls.get(id)?.give(body)
      calls.delete(id)
      break
    case "prompts":
    case "prompts-with-files":
      if (session) {
        if (!body.files) return response.writeHead(428).end()
        session.take(body)
      } else if (!body.first) return response.writeHead(410).end()
      else {
        // It copies the workspace first.
        sessions.set(id, new Session(id))
        tell({ session: id, type: "synced" })
        setTimeout(() => tell({ session: id, type: "copied" }), 100)
        return response.writeHead(425).end()
      }
      break
    case "answers":
      session?.answer(body)
      break
    case "stop":
      return send(session ? session.stop(body) : { missing: body.prompts, last: 0 })
    case "usage":
      return send(session ? session.usage(body) : { counted: {}, used: [], worked: [], tools: [], more: false })
    case "logins":
      return send({ claude: false, chatgpt: [] })
    case "changes":
      return send({
        files: [
          { path: "new.txt", kind: "new", added: 1, removed: 0, patch: "+new" },
          { path: "large.bin", kind: "changed", added: 0, removed: 0, note: "It is too large." },
        ],
        more: 1,
        ignored: 2,
      })
    case "remove":
      sessions.delete(id)
  }
  response.writeHead(204).end()
}

const server = http.createServer(async (request, response) => {
  let body = ""
  for await (const part of request) body += part
  serve(request.url, JSON.parse(body || "null"), response)
})
server.requestTimeout = 0
server.listen(Number(process.env.PORT), "127.0.0.1", () => say("ready"))
