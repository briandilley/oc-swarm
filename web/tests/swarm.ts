import { type ChildProcess, execFileSync, spawn } from "node:child_process"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { type AddressInfo, createServer } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"

const programs = new URL("../../target/debug/", import.meta.url).pathname

/** The real server and host worker. `./check` builds them and provides the database. */
export class Swarm {
  private readonly running: ChildProcess[] = []
  private folder = ""
  private host = ""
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
    // Where to find Docker.
    for (const name of ["HOME", "DOCKER_HOST"]) if (process.env[name]) env[name] = process.env[name]
    const joining = this.run("swarm-worker", ["join", this.url], env)
    joining.stdin?.end(`${code}\n`)
    const status = await new Promise((done) => joining.on("exit", done))
    if (status !== 0) throw new Error(`swarm-worker join failed with ${status}`)
    this.run("swarm-worker", ["run"], env)
  }

  async stop() {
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
