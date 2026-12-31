import { type ChildProcess, spawn } from "node:child_process"
import { chmod, mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises"
import { createServer, type Server, type Socket } from "node:net"
import { join } from "node:path"

/** Stands in for the program with root rights that makes accounts on a Mac. Its accounts are only folders, and
 * all programs in them run as whoever runs the tests. The helper is the real one, which has macOS confine agents. */
export class Accounts {
  /** What it was asked to make, such as `agent`. */
  readonly made = new Map<string, { folder: string; isAgent: boolean }>()
  private next = 70_000
  private readonly running = new Map<string, ChildProcess>()

  private constructor(
    private readonly folder: string,
    private readonly server: Server,
  ) {}

  static async start() {
    // Without links, because macOS goes by where a file really is. Not in the usual folder for such things, whose name
    // is so long on a Mac that no socket fits below it.
    const folder = await realpath(await mkdtemp("/tmp/swarm-accounts-"))
    const server = createServer()
    const accounts = new Accounts(folder, server)
    server.on("connection", (socket) => {
      socket.on("error", () => {})
      accounts.answer(socket).catch((error) => {
        console.error("accounts:", error)
        socket.destroy()
      })
    })
    await new Promise<void>((ready) => server.listen(accounts.socket, ready))
    return accounts
  }

  get socket() {
    return join(this.folder, "socket")
  }

  async stop() {
    this.server.close()
    for (const id of this.running.keys()) await this.end(id)
    await rm(this.folder, { recursive: true, force: true })
  }

  private async end(id: string) {
    const child = this.running.get(id)
    this.running.delete(id)
    if (!child || child.exitCode !== null || child.signalCode !== null) return
    const ended = new Promise((done) => child.on("exit", done))
    child.kill("SIGKILL")
    await ended
  }

  private async answer(socket: Socket) {
    const take = reader(socket)
    let line = ""
    while (!line.endsWith("\n")) line += (await take(1)).toString()
    const [, request, id = "", ...rest] = line.trimEnd().split(" ")
    const say = (...lines: string[]) => socket.end(["1 ok", ...lines, ""].join("\n"))
    const each = (about: (id: string, folder: string) => string) => [...this.made].map(([id, { folder }]) => about(id, folder))
    switch (request) {
      case "check":
        return say("most-accounts 5", "all-memory 16384", "all-processes 4000", "all-processors 800", "sandboxes ok", "agents ok", "end")
      case "list":
        return say(...each((id, folder) => `${id} ready folder=${folder}`), "end")
      case "measure":
        return say(...each((id) => `${id} 4096`), "end")
      case "make": {
        // At once, because the next one may be asked for meanwhile.
        const folder = this.made.get(id)?.folder ?? join(this.folder, String(this.next++))
        this.made.set(id, { folder, isAgent: rest[1] === "agent" })
        for (const name of ["home", "workspace", "programs/bin"]) await mkdir(join(folder, name), { recursive: true })
        return say()
      }
      case "stop":
        await this.end(id)
        return say()
      case "delete":
        await this.end(id)
        await rm(this.made.get(id)?.folder ?? join(this.folder, "nothing"), { recursive: true, force: true })
        this.made.delete(id)
        return say()
      case "start": {
        const files: Buffer[] = []
        for (const length of rest.slice(-3)) files.push(await take(Number(length)))
        return this.run(id, files, socket)
      }
      default:
        throw new Error(`an unknown request: ${line}`)
    }
  }

  /** From then on, the worker talks to the helper through the same connection. */
  private async run(id: string, files: Buffer[], socket: Socket) {
    await this.end(id)
    const { folder, isAgent } = this.made.get(id)!
    for (const [index, name] of ["helper", "rg", "gitconfig"].entries()) {
      const file = join(folder, "programs", name)
      // macOS remembers what it knows about a program, so never write into an old one.
      await rm(file, { force: true })
      await writeFile(file, files[index]!)
      await chmod(file, 0o755)
    }
    // The answer comes from there too. Otherwise this could still read what is meant for the helper.
    const script = `printf '1 ok\\n'; exec "$0" "$@"`
    const helper = [join(folder, "programs/helper"), "serve", "shares-computer", ...(isAgent ? ["agent-daemon"] : [])]
    const child = spawn("/bin/sh", ["-c", script, ...helper], {
      cwd: join(folder, "workspace"),
      env: { PATH: "/usr/bin:/bin:/usr/sbin:/sbin", HOME: join(folder, "home"), SWARM_WORKSPACE: join(folder, "workspace") },
      stdio: [socket, socket, "inherit"],
    })
    this.running.set(id, child)
    socket.destroy()
  }
}

/** Takes exactly as many bytes as asked for, once they are here. */
function reader(socket: Socket) {
  let all = Buffer.alloc(0)
  let hasEnded = false
  let wake = () => {}
  socket.on("data", (part: Buffer) => {
    all = Buffer.concat([all, part])
    wake()
  })
  socket.on("close", () => {
    hasEnded = true
    wake()
  })
  return async (length: number) => {
    while (all.length < length) {
      if (hasEnded) throw new Error("the worker went away")
      await new Promise<void>((done) => (wake = done))
    }
    const taken = all.subarray(0, length)
    all = all.subarray(length)
    return taken
  }
}
