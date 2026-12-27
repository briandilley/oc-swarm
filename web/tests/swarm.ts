import { type ChildProcess, execFileSync, spawn } from "node:child_process"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { createServer as createWebServer, type Server } from "node:http"
import { type AddressInfo, createServer } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"

const programs = new URL("../../target/debug/", import.meta.url).pathname

/** The real server and host worker. `./check` builds them and provides the database. */
export class Swarm {
  private readonly running: ChildProcess[] = []
  private folder = ""
  private host = ""
  private service?: Server
  /** Lets the AI service finish its reply. */
  finishReply = () => {}
  url = ""
  setupLink = ""

  static async start() {
    const database = process.env.TEST_PAGES_DATABASE
    if (!database) throw new Error("run the tests with ./check, which starts PostgreSQL")
    const swarm = new Swarm()
    swarm.folder = await mkdtemp(join(tmpdir(), "swarm-pages-"))
    const port = await freePort()
    swarm.url = `http://localhost:${port}`
    const key = join(swarm.folder, "encryption-key")
    await writeFile(key, "5e".repeat(32))
    const server = swarm.run("swarm-server", [], {
      DATABASE_URL: database,
      SWARM_ENCRYPTION_KEY_FILE: key,
      SWARM_LISTEN: `127.0.0.1:${port}`,
      SWARM_URL: swarm.url,
    })
    swarm.setupLink = await printed(server, /http\S+\/setup\/\S+/)
    return swarm
  }

  private run(program: string, args: string[], env: Record<string, string>) {
    const child = spawn(programs + program, args, { env, stdio: ["pipe", "pipe", "inherit"] })
    this.running.push(child)
    return child
  }

  /** Joins a host with a code and keeps its worker running. */
  async joinHost(id: string, code: string) {
    this.host = id
    const env: Record<string, string> = { SWARM_STATE_DIR: join(this.folder, "worker") }
    env.SWARM_TEST_SERVICE = `model.test=127.0.0.1:${await this.startService()}`
    // Where to find Docker.
    for (const name of ["HOME", "DOCKER_HOST"]) if (process.env[name]) env[name] = process.env[name]
    const joining = this.run("swarm-worker", ["join", this.url], env)
    joining.stdin?.end(`${code}\n`)
    const status = await new Promise((done) => joining.on("exit", done))
    if (status !== 0) throw new Error(`swarm-worker join failed with ${status}`)
    this.run("swarm-worker", ["run"], env)
  }

  /** An AI service that does what the prompt says. Each line is a command or a reply. */
  private async startService() {
    this.service = createWebServer(async (request, response) => {
      let body = ""
      for await (const part of request) body += part
      const { messages, tools } = JSON.parse(body)
      const last = messages.findLastIndex((message: { role: string }) => message.role === "user")
      const done = messages.slice(last).filter((message: { role: string }) => message.role === "tool").length
      const { content } = messages[last]
      const lines = (typeof content === "string" ? content : content[0].text).split("\n")
      const line: string = tools ? lines.slice(done, done + 1)[0] : "Checking the kernel"
      const send = (delta: object, finish_reason: string | null = null) => {
        const chunk = { id: "x", created: 1, model: "test", object: "chat.completion.chunk" }
        response.write(`data: ${JSON.stringify({ ...chunk, choices: [{ index: 0, delta, finish_reason }] })}\n\n`)
      }
      response.writeHead(200, { "content-type": "text/event-stream" })
      if (tools && line.startsWith("$ ")) {
        const call = { name: "shell", arguments: JSON.stringify({ command: line.slice(2) }) }
        send({ tool_calls: [{ index: 0, id: `call-${done}`, type: "function", function: call }] })
        send({}, "tool_calls")
      } else {
        const [start, rest] = line.split(" ... ")
        send({ content: start })
        if (rest) {
          await new Promise<void>((finish) => (this.finishReply = finish))
          send({ content: ` ${rest}` })
        }
        send({}, "stop")
      }
      response.end("data: [DONE]\n\n")
    })
    await new Promise<void>((ready) => this.service?.listen(0, "127.0.0.1", ready))
    return (this.service.address() as AddressInfo).port
  }

  /** Changes something in the database that nobody can change on the pages. */
  database(change: string) {
    const { port, pathname } = new URL(process.env.TEST_PAGES_DATABASE!)
    const all = execFileSync("docker", ["ps", "--format", "{{.ID}} {{.Ports}}"], { encoding: "utf8" }).split("\n")
    const container = all.find((line) => line.includes(`:${port}->`))?.split(" ")[0]
    if (!container) throw new Error("PostgreSQL isn't running in Docker")
    execFileSync("docker", ["exec", container, "psql", "-qU", "postgres", "-d", pathname.slice(1), "-c", change])
  }

  async stop() {
    this.service?.closeAllConnections()
    this.service?.close()
    for (const child of this.running) child.kill()
    // A failed test may leave sandboxes behind.
    const list = ["ps", "-aq", "--filter", `label=swarm.host=${this.host}`]
    const left = this.host ? execFileSync("docker", list, { encoding: "utf8" }).split("\n").filter(Boolean) : []
    if (left.length) execFileSync("docker", ["rm", "-f", ...left])
    await rm(this.folder, { recursive: true, force: true })
  }
}

function freePort() {
  return new Promise<number>((found) => {
    const server = createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address() as AddressInfo
      server.close(() => found(port))
    })
  })
}

/** Waits for a program to print something, and returns the part that matched. */
function printed(child: ChildProcess, pattern: RegExp) {
  return new Promise<string>((found, failed) => {
    let output = ""
    child.stdout?.on("data", (data) => {
      output += data
      const match = pattern.exec(output)
      if (match) found(match[0])
    })
    child.on("exit", () => failed(new Error(`stopped after printing:\n${output}`)))
  })
}
