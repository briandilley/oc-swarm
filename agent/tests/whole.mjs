// What the whole agent daemon needs around it: a stand-in for the worker that runs its commands in
// folders of its own, one for an AI service, and what the server asks.

import { spawn } from "node:child_process"
import { randomUUID } from "node:crypto"
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync } from "node:fs"
import http from "node:http"
import net from "node:net"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { fileURLToPath } from "node:url"

import protobuf from "protobufjs"

const { root } = protobuf.parse(proto("sandbox"))
for (const name of ["terminal", "ports"]) protobuf.parse(proto(name), root)
const [HelperRequest, HelperReply] = ["HelperRequest", "HelperReply"].map((name) => root.lookupType(`swarm.v1.${name}`))

function proto(name) {
  return readFileSync(fileURLToPath(new URL(`../../crates/protocol/proto/swarm/v1/${name}.proto`, import.meta.url)), "utf8")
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

/** One person's daemon, with the one sandbox that it works in. Programs can take turns in it. */
export class Whole {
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
    this.proxy = `http://127.0.0.1:${await listen(this.worker)}`
    this.address = `http://127.0.0.1:${await listen(this.service)}/v1`
    return this
  }

  async close() {
    await this.end()
    this.worker.close()
    this.service.closeAllConnections()
    this.service.close()
    rmSync(this.top, { recursive: true, force: true })
  }

  /** Like the sandbox's helper, as far as these tests need it. */
  async serve(socket) {
    socket.on("error", () => {})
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
      const decoded = type.decode(buffer.subarray(4, end))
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
    const { askFolders, resolve: asked, run, readFile } = await message(HelperRequest)
    const { workspace } = this.folders
    if (askFolders) say({ folders: this.folders })
    else if (asked) {
      const path = resolve(workspace, asked.path)
      const found = statSync(path, { throwIfNoEntry: false })
      say({ resolved: { path: found ? realpathSync(path) : path, folder: found?.isDirectory() ?? false } })
    } else if (readFile) {
      say({ contents: readFileSync(Buffer.from(readFile.path).toString()) })
      say({ done: {} })
    } else if (run) {
      const [program, ...words] = run.command
      const child = spawn(program, words, { cwd: run.folder || workspace, env: { PATH, ...run.environment } })
      socket.on("close", () => child.kill("SIGKILL"))
      child.stdin.on("error", () => {})
      for (const name of ["stdout", "stderr"]) child[name].on("data", (part) => say({ [name]: part }))
      child.on("error", ({ message }) => say({ problem: message }))
      child.on("close", (code) => (say({ exit: code ?? 137 }), socket.end()))
      const FilePart = root.lookupType("swarm.v1.FilePart")
      for (let last = !run.input; !last; ) {
        const part = await message(FilePart)
        child.stdin.write(part.contents)
        last = part.last
      }
      return void child.stdin.end()
    } else say({ done: {} })
    socket.end()
  }

  /** Runs this program as the person's daemon. */
  async start(program) {
    const port = await listen(this.free ??= net.createServer())
    await new Promise((resolve) => this.free.close(resolve))
    this.at = `http://127.0.0.1:${port}`
    const env = { PATH, HOME: this.home, TMPDIR: this.top, PORT: String(port), http_proxy: this.proxy }
    const child = (this.daemon = spawn(process.execPath, [program], { env, stdio: ["ignore", "pipe", "pipe"] }))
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
    await this.ask("connections", {
      services: [{ id: CONNECTION, provider: "compatible", address: this.address, key: KEY, models: ["small"] }],
      plan: false,
    })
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
    const answer = await fetch(`${this.at}/${path}`, { method: "POST", body: JSON.stringify(body) })
    const text = await answer.text()
    return { status: answer.status, body: text ? JSON.parse(text) : undefined }
  }

  /** Hears what the server would hear, from the last entry on that it has. */
  follow() {
    const after = Object.fromEntries([...this.entries].map(([id, all]) => [id, all.at(-1)?.n ?? 0]))
    const request = http.request(`${this.at}/follow`, { method: "POST" }, (answer) => {
      let text = ""
      answer.on("error", () => {}).on("data", (part) => {
        const lines = (text += part).split("\n")
        text = lines.pop()
        for (const line of lines.map((one) => JSON.parse(one))) this.hear(line)
      })
    })
    request.on("error", () => {}).end(JSON.stringify(after))
  }

  hear(line) {
    if (line.type === "asks") void this.allow(line)
    if (line.n) this.entries.get(line.session).push(line)
  }

  /** The person allows everything. */
  allow = ({ session, id }) => this.ask(`sessions/${session}/answers`, { id, answer: "once" })

  /** Sends a prompt, and returns its ID once the daemon has it. */
  async send(session, text, files = []) {
    const first = !this.entries.has(session)
    if (first) this.entries.set(session, [])
    const id = `msg_${randomUUID()}`
    const { sandbox } = this
    const prompt = { id, text, message: null, files, sandbox, folder: session, connection: CONNECTION, model: "small", plan: false, first }
    const take = async () => (await this.ask(`sessions/${session}/prompts`, prompt)).status === 204
    await until(take, () => this.log)
    return id
  }

  /** The same, and waits until the agent is done. Returns what happened since. */
  async turn(session, text, files) {
    const before = this.entries.get(session)?.length ?? 0
    const id = await this.send(session, text, files)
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

async function reply(response, { text, tool, input, hangs, used = 10 }) {
  const send = (delta, finish_reason = null) => {
    const usage = finish_reason ? { prompt_tokens: used, completion_tokens: 1, total_tokens: used + 1 } : undefined
    const choices = [{ index: 0, delta, finish_reason }]
    response.write(`data: ${JSON.stringify({ id: "x", created: 1, model: "small", object: "chat.completion.chunk", choices, usage })}\n\n`)
  }
  response.writeHead(200, { "content-type": "text/event-stream" })
  if (hangs) return
  if (tool) send({ tool_calls: [{ index: 0, id: `call-${randomUUID()}`, type: "function", function: { name: tool, arguments: input } }] })
  else send({ content: text })
  send({}, tool ? "tool_calls" : "stop")
  response.end("data: [DONE]\n\n")
}
