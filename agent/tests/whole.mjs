// What the whole agent daemon needs around it: a stand-in for the worker that runs its commands in
// folders of its own, one for an AI service, and what the server asks. The worker is the oldest one
// that this daemon still has to run on.

import assert from "node:assert/strict"
import { spawn } from "node:child_process"
import { createHash, randomUUID } from "node:crypto"
import { copyFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, statSync } from "node:fs"
import http from "node:http"
import net from "node:net"
import { tmpdir } from "node:os"
import { dirname, join, resolve } from "node:path"

import protobuf from "protobufjs"

const OLDEST = new URL("../oldest/", import.meta.url)
/** The only folder there, which `oldest.test.mjs` checks. */
const [VERSION] = readdirSync(OLDEST).filter((name) => /^\d+$/.test(name))
/** What such a worker gives a daemon. */
export const WORKER = JSON.parse(readFileSync(new URL(`${VERSION}/worker.json`, OLDEST), "utf8"))
/**
 * What the daemon also sends, although that worker skips it. Only for what it can do without: commands
 * then don't find programs in the home folder, as before.
 */
const SKIPPED = [["Run", new protobuf.Field("findsOwnPrograms", 6, "bool")]]
const root = messages()
const [HelperRequest, HelperReply] = ["HelperRequest", "HelperReply"].map((name) => root.lookupType(`swarm.v1.${name}`))
const withSkipped = messages()
for (const [type, field] of SKIPPED) withSkipped.lookupType(`swarm.v1.${type}`).add(field)

function messages() {
  const { root } = protobuf.parse(proto("sandbox"), new protobuf.Root())
  for (const name of ["terminal", "ports"]) protobuf.parse(proto(name), root)
  return root
}

function proto(name) {
  return readFileSync(new URL(`${VERSION}/swarm/v1/${name}.proto`, OLDEST), "utf8")
}

export const CONNECTION = "33333333-3333-4333-8333-333333333333"
export const KEY = "sk-of-riley-0123456789"
/** One dot. */
export const PICTURE = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64",
)
const PATIENCE = 60_000
/** Without what npm adds. That has programs of OpenCode, and daemons on hosts don't have those. */
export const PATH = process.env.PATH.split(":").filter((folder) => !folder.includes("node_modules")).join(":")

export async function until(condition, explain = () => "") {
  const end = Date.now() + PATIENCE
  while (true) {
    const found = await condition()
    if (found) return found
    if (Date.now() > end) throw new Error(`waited too long\n${explain().slice(-3000)}`)
    await new Promise((resolve) => setTimeout(resolve, 50))
  }
}

const listen = (server) => new Promise((resolve) => server.listen(0, "127.0.0.1", () => resolve(server.address().port)))

/**
 * Puts the program where the worker does, and returns that place. A daemon writes files next to its
 * program when it starts, and reads them later. With one program for all tests, which run side by
 * side, it would find those of another daemon half written.
 */
export function copyOf(program, home) {
  const own = join(home, ".swarm-daemon.mjs")
  copyFileSync(program, own)
  return own
}

/**
 * One person's daemon, with the one sandbox that it works in. Programs can take turns in it. If it is
 * `apart`, others use the same computer, so it gets sockets in its home folder instead of ports.
 */
export class Whole {
  constructor({ apart = false } = {}) {
    if (!apart) return
    this.sockets = { SWARM_AGENT_SOCKET: join(this.home, ".swarm-agent/socket"), SWARM_LOGINS: join(this.home, ".swarm-logins/socket") }
  }

  /** Holds everything, so that a copy of it is easy. */
  top = realpathSync(mkdtempSync(join(tmpdir(), "whole-")))
  home = join(this.top, "home")
  sandbox = randomUUID()
  folders = Object.fromEntries(["workspace", "home", "programs"].map((name) => [name, join(this.top, "sandbox", name)]))
  /** What arrived at the AI service, with the key that it had. */
  asked = []
  /** What it says to each request of an agent. */
  answer = says
  log = ""
  /** What the agents asked the person. */
  asks = []
  /** Set while the worker lets nobody into the sandbox. */
  isGone = false
  /** Which requests the helper got. */
  used = new Set()
  /** What this worker doesn't know. A real one would skip fields and say nothing. */
  unknown = []
  /** What runs in the sandbox, with its group. */
  running = new Map()
  /** The entries of each session that the server would have. */
  entries = new Map()
  settled = new Set()

  async open() {
    for (const folder of [this.home, ...Object.values(this.folders)]) mkdirSync(folder, { recursive: true })
    this.worker = net.createServer((socket) => void this.serve(socket).catch(() => socket.destroy()))
    this.service = http.createServer(async (request, response) => {
      let text = ""
      for await (const part of request) text += part
      const body = JSON.parse(text)
      this.asked.push({ key: request.headers.authorization, text, body })
      // Those without tools are for titles.
      await reply(response, body.tools ? await this.answer(body) : { text: "A title" })
    })
    if (this.sockets) {
      mkdirSync(dirname(this.sockets.SWARM_LOGINS))
      await new Promise((resolve) => this.worker.listen(this.sockets.SWARM_LOGINS, resolve))
    } else this.proxy = `http://127.0.0.1:${await listen(this.worker)}`
    this.address = `http://127.0.0.1:${await listen(this.service)}/v1`
    return this
  }

  async close() {
    await this.end()
    this.worker.close()
    this.service.closeAllConnections()
    this.service.close()
    for (const child of this.running.keys()) this.kill(child)
    rmSync(this.top, { recursive: true, force: true })
    assert.deepEqual(this.unknown, [], "the oldest worker doesn't know this, see oldest/README.md")
  }

  /** A command, and what it started. */
  kill(child) {
    try {
      process.kill(-child.pid, "SIGKILL")
    } catch {
      // It has ended.
    }
  }

  /** Like the sandbox's helper, as far as these tests need it. */
  async serve(socket) {
    socket.on("error", () => {})
    if (this.isGone) return void socket.destroy()
    let buffer = Buffer.alloc(0)
    const parts = socket[Symbol.asyncIterator]()
    const more = async () => {
      const { value, done } = await parts.next()
      if (done) throw new Error("it left")
      buffer = Buffer.concat([buffer, value])
    }
    const message = async (type) => {
      while (buffer.length < 4 || buffer.length < 4 + buffer.readUInt32BE()) await more()
      const end = 4 + buffer.readUInt32BE()
      const sent = buffer.subarray(4, end)
      const decoded = type.decode(sent)
      const known = withSkipped.lookupType(type.fullName)
      // Decoding leaves out what the type doesn't have.
      if (!sent.equals(known.encode(known.decode(sent)).finish())) this.unknown.push(`${type.name} ${JSON.stringify(decoded)} from ${sent.toString("hex")}`)
      buffer = buffer.subarray(end)
      return decoded
    }
    const say = (reply) => {
      const body = HelperReply.encode(HelperReply.create(reply)).finish()
      const size = Buffer.alloc(4)
      size.writeUInt32BE(body.length)
      socket.write(Buffer.concat([size, body]))
    }
    while (!buffer.includes("\r\n\r\n")) await more()
    buffer = buffer.subarray(buffer.indexOf("\r\n\r\n") + 4)
    socket.write("HTTP/1.1 200 Connection established\r\n\r\n")
    const request = await message(HelperRequest)
    const { askFolders, resolve: asked, run, readFile, listFiles, end } = request
    this.used.add(request.body)
    const { workspace } = this.folders
    if (askFolders) say({ folders: this.folders })
    else if (asked) {
      const path = resolve(workspace, asked.path)
      const found = statSync(path, { throwIfNoEntry: false })
      say({ resolved: { path: found ? realpathSync(path) : path, folder: found?.isDirectory() ?? false } })
    } else if (readFile) {
      say({ contents: readFileSync(Buffer.from(readFile.path).toString()) })
      say({ done: {} })
    } else if (listFiles) {
      for (const entry of readdirSync(listFiles.path, { recursive: true, withFileTypes: true })) {
        const [link, full] = [entry.isSymbolicLink(), join(entry.parentPath, entry.name)]
        if (!link && !entry.isFile()) continue
        const contents = link ? Buffer.from(readlinkSync(full)) : readFileSync(full)
        const version = createHash("sha256").update(contents).digest()
        const isSmall = link || contents.length <= listFiles.withContents
        const path = full.slice(listFiles.path.length + 1)
        say({ file: { path, kind: link ? 3 : 1, bytes: contents.length, version, ...(isSmall && { contents }) } })
      }
      say({ done: {} })
    } else if (end) {
      for (const [child, group] of this.running) if (end.groups.includes(group)) this.kill(child)
      say({ done: {} })
    } else if (run) {
      const [program, ...words] = run.command
      const child = spawn(program, words, { cwd: run.folder || workspace, env: { PATH, ...run.environment }, detached: true })
      this.running.set(child, run.group)
      socket.on("close", () => this.kill(child))
      child.stdin.on("error", () => {})
      for (const name of ["stdout", "stderr"]) child[name].on("data", (part) => say({ [name]: part }))
      child.on("error", ({ message }) => say({ problem: message }))
      child.on("close", (code) => (this.running.delete(child), say({ exit: code ?? 137 }), socket.end()))
      const FilePart = root.lookupType("swarm.v1.FilePart")
      for (let last = !run.input; !last; ) {
        const part = await message(FilePart)
        // An empty part is a list here, which nothing can write.
        if (part.contents.length) child.stdin.write(part.contents)
        last = part.last
      }
      return void child.stdin.end()
    } else say({ problem: "This sandbox is too old for that." })
    socket.end()
  }

  /** What a program next to the daemon gets, with the folders and ports of this test. */
  environment(port = 0) {
    const all = Object.entries(WORKER.environment).map(([name, value]) => [name, /^https?_proxy$/i.test(name) ? this.proxy : value])
    const given = all.filter(([, value]) => value !== undefined)
    return { ...Object.fromEntries(given), PATH, HOME: this.home, TMPDIR: this.top, PORT: String(port), ...this.sockets }
  }

  /** Runs this program as the person's daemon. */
  async start(program) {
    const port = await listen(this.free ??= net.createServer())
    await new Promise((resolve) => this.free.close(resolve))
    this.port = port
    const child = (this.daemon = spawn(process.execPath, [copyOf(program, this.home)], { env: this.environment(port), stdio: ["ignore", "pipe", "pipe"] }))
    this.ended = new Promise((resolve) => child.on("exit", resolve))
    let isReady = false
    for (const stream of [child.stdout, child.stderr])
      stream.on("data", (text) => {
        this.log += text
        isReady ||= /\bready\b/.test(String(text))
      })
    await until(() => isReady || child.exitCode !== null, () => this.log)
    if (!isReady) throw new Error(`it doesn't start\n${this.log.slice(-3000)}`)
    this.follow()
    await this.connect({ plan: false })
  }

  /** Says which AI connections its agents may use, besides the usual one. */
  connect(more) {
    const service = { id: CONNECTION, provider: "compatible", address: this.address, key: KEY, models: ["small"] }
    return this.ask("connections", { services: [service], ...more })
  }

  /** As the worker does it, or at once. */
  async end(isAtOnce = false) {
    if (!this.daemon) return
    if (!isAtOnce) await this.ask("end").catch(() => {})
    this.daemon.kill("SIGKILL")
    await this.ended
    this.daemon = undefined
  }

  async ask(path, body = null) {
    const answer = await new Promise((resolve, reject) => this.request(path, body, resolve).on("error", reject))
    let text = ""
    for await (const part of answer.setEncoding("utf8")) text += part
    return { status: answer.statusCode, body: text ? JSON.parse(text) : undefined }
  }

  request(path, body, heard) {
    const to = this.sockets ? { socketPath: this.sockets.SWARM_AGENT_SOCKET } : { host: "127.0.0.1", port: this.port }
    return http.request({ ...to, path: `/${path}`, method: "POST" }, heard).end(JSON.stringify(body))
  }

  /** Hears what the server would hear, from the last entry on that it has. */
  follow() {
    const after = Object.fromEntries([...this.entries].map(([id, all]) => [id, all.at(-1)?.n ?? 0]))
    const request = this.request("follow", after, (answer) => {
      let text = ""
      answer.on("error", () => {}).on("data", (part) => {
        const lines = (text += part).split("\n")
        text = lines.pop()
        for (const line of lines.map((one) => JSON.parse(one))) this.hear(line)
      })
    })
    request.on("error", () => {})
  }

  hear(line) {
    if (line.type === "asks") {
      this.asks.push(line)
      void this.allow(line)
    }
    if (line.n) this.entries.get(line.session).push(line)
  }

  /** The person allows everything. */
  allow = ({ session, id }) => this.ask(`sessions/${session}/answers`, { id, answer: "once" })

  /** Sends a prompt, and returns its ID once the daemon has it. `more` is for what differs from others. */
  async send(session, text, files = [], more = {}) {
    const first = !this.entries.has(session)
    if (first) this.entries.set(session, [])
    const id = `msg_${randomUUID()}`
    const { sandbox } = this
    const prompt = { id, text, message: null, files, sandbox, folder: session, connection: CONNECTION, model: "small", plan: false, first, ...more }
    const take = async () => (await this.ask(`sessions/${session}/prompts`, prompt)).status === 204
    await until(take, () => this.log)
    return id
  }

  /** The same, and waits until the agent is done. Returns what happened since. */
  async turn(session, text, files, more) {
    const before = this.entries.get(session)?.length ?? 0
    const id = await this.send(session, text, files, more)
    const since = () => this.entries.get(session).slice(before)
    const isOver = () => {
      const all = since()
      const at = all.findIndex((one) => one.type === "prompt" && one.id === id)
      return at >= 0 && all.slice(at).some(({ type }) => type === "ended")
    }
    await until(isOver, () => `${JSON.stringify(since())}\n${this.log}`)
    return since()
  }
}

/** Uses a tool if the last prompt says so, such as `tool: read {"path":"a"}`. Otherwise says how much it got. */
export function says({ messages }) {
  const last = messages.at(-1)
  const text = typeof last.content === "string" ? last.content : (last.content ?? []).map((part) => part.text ?? "").join("")
  const [, tool, input] = (last.role === "user" && /^tool: (\w+) (.*)/s.exec(text)) || []
  return tool ? { tool, input } : { text: `Heard ${messages.length} messages` }
}

async function reply(response, { text, tool, input, hangs, refused, used = 10 }) {
  const send = (delta, finish_reason = null) => {
    const usage = finish_reason ? { prompt_tokens: used, completion_tokens: 1, total_tokens: used + 1 } : undefined
    const choices = [{ index: 0, delta, finish_reason }]
    response.write(`data: ${JSON.stringify({ id: "x", created: 1, model: "small", object: "chat.completion.chunk", choices, usage })}\n\n`)
  }
  if (refused) return void response.writeHead(refused, { "content-type": "application/json" }).end(JSON.stringify({ error: { message: text } }))
  response.writeHead(200, { "content-type": "text/event-stream" })
  if (hangs) return
  if (tool) send({ tool_calls: [{ index: 0, id: `call-${randomUUID()}`, type: "function", function: { name: tool, arguments: input } }] })
  else send({ content: text })
  send({}, tool ? "tool_calls" : "stop")
  response.end("data: [DONE]\n\n")
}
