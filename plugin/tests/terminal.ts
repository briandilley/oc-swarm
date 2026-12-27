import pty, { type IPty } from "@lydell/node-pty"
import xterm from "@xterm/headless"
import { execFileSync } from "node:child_process"
import { cp, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises"
import { type AddressInfo, createServer } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { setTimeout as sleep } from "node:timers/promises"

const plugin = new URL("..", import.meta.url).pathname
const opencode = join(plugin, "node_modules/.bin/opencode")
const captures = join(plugin, "../web/test-results")
const [COLUMNS, ROWS] = [110, 34]
const PATIENCE = 30_000
/** OpenCode wants a provider before it does anything. No test sends it a prompt. */
const SETTINGS = {
  update: "disable",
  model: "nobody/test",
  providers: {
    nobody: {
      name: "Nobody",
      package: "@opencode/ai/providers/openai-compatible",
      settings: { baseURL: "http://127.0.0.1:9/v1", apiKey: "none" },
      models: { test: { name: "Test" } },
    },
  },
}

/** Someone's computer with stock OpenCode and our plugin. Nothing of it is shared with
 * the person who runs the tests. */
export class Computer {
  readonly home: string
  readonly account: string
  private readonly env: Record<string, string>
  private readonly open: Terminal[] = []

  private constructor(home: string) {
    this.home = home
    this.account = join(home, ".local/share/oc-swarm/device.json")
    this.env = {
      HOME: home,
      TMPDIR: home,
      PATH: `${join(process.execPath, "..")}:/usr/bin:/bin`,
      SHELL: "/bin/sh",
      TERM: "xterm-256color",
      OPENCODE_DISABLE_FREE_MODELS: "1",
    }
  }

  static async start() {
    const computer = new Computer(await mkdtemp(join(tmpdir(), "oc-laptop-")))
    const config = join(computer.home, ".config/opencode")
    await mkdir(join(computer.home, "project"))
    await mkdir(config, { recursive: true })
    // What someone gets from the repository, without anything installed.
    for (const part of ["package.json", "src"]) await cp(join(plugin, part), join(computer.home, "plugin", part), { recursive: true })
    await writeFile(join(config, "cli.json"), JSON.stringify({ plugins: [join(computer.home, "plugin")] }))
    await writeFile(join(config, "opencode.json"), JSON.stringify(SETTINGS))
    // The usual port may belong to the person who runs the tests.
    computer.run("service", "set", "port", String(await freePort()))
    return computer
  }

  run(...args: string[]) {
    return execFileSync(opencode, args, { cwd: this.home, env: this.env, encoding: "utf8", timeout: PATIENCE })
  }

  /** Runs plain `opencode`. */
  async opencode() {
    const terminal = new Terminal(pty.spawn(opencode, [], {
      cwd: join(this.home, "project"),
      env: this.env,
      name: "xterm-256color",
      cols: COLUMNS,
      rows: ROWS,
    }))
    this.open.push(terminal)
    // The model appears once OpenCode is ready to work.
    await terminal.shows(/Ask anything.*Build · Test Nobody/)
    return terminal
  }

  async stop() {
    for (const terminal of this.open) await terminal.close()
    this.run("service", "stop")
    await rm(this.home, { recursive: true, force: true, maxRetries: 5 })
  }
}

export class Terminal {
  private readonly screen = new xterm.Terminal({ cols: COLUMNS, rows: ROWS, allowProposedApi: true })
  private readonly program: IPty
  private readonly exited: Promise<void>
  /** Everything that OpenCode sent to the terminal, with its control sequences. */
  raw = ""

  constructor(program: IPty) {
    this.program = program
    this.exited = new Promise((resolve) => program.onExit(() => resolve()))
    program.onData((data) => {
      this.raw += data
      this.screen.write(data)
    })
    // Answers what OpenCode asks the terminal.
    this.screen.onData((data) => program.write(data))
  }

  text() {
    const { active } = this.screen.buffer
    const lines = Array.from({ length: ROWS }, (_, y) => active.getLine(active.viewportY + y)?.translateToString(true))
    return lines.join("\n")
  }

  /** Waits until the screen has a text, ignoring how the lines are broken. */
  async shows(expected: string | RegExp, patience = PATIENCE): Promise<RegExpMatchArray> {
    const pattern = typeof expected === "string" ? new RegExp(expected.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")) : expected
    const deadline = Date.now() + patience
    for (;;) {
      const found = this.text().replace(/\s+/g, " ").match(pattern)
      if (found) return found
      if (Date.now() > deadline) throw new Error(`the screen never showed ${pattern}:\n${this.text()}`)
      await sleep(50)
    }
  }

  async hides(text: string) {
    const deadline = Date.now() + PATIENCE
    while (this.text().includes(text)) {
      if (Date.now() > deadline) throw new Error(`the screen still shows ${text}:\n${this.text()}`)
      await sleep(50)
    }
  }

  /** Saves the screen for people to look at. */
  async capture(name: string) {
    await mkdir(captures, { recursive: true })
    await writeFile(join(captures, `opencode-${name}.txt`), `${this.text()}\n`)
  }

  async type(text: string) {
    this.program.write(text)
    // OpenCode treats keys that arrive together as pasted.
    await sleep(300)
  }

  enter = () => this.type("\r")
  escape = () => this.type("\x1b")
  tab = () => this.type("\t")

  async command(name: string) {
    await this.type(name)
    await this.enter()
  }

  async close() {
    this.program.kill()
    await this.exited
  }
}

export function freePort() {
  return new Promise<number>((found) => {
    const server = createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address() as AddressInfo
      server.close(() => found(port))
    })
  })
}
