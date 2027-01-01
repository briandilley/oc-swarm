import pty, { type IPty } from "@lydell/node-pty"
import xterm from "@xterm/headless"
import { execFile, execFileSync } from "node:child_process"
import { cp, mkdir, mkdtemp, readdir, readFile, realpath, rm, stat, symlink, writeFile } from "node:fs/promises"
import { type AddressInfo, createServer } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { setTimeout as sleep } from "node:timers/promises"
import { promisify } from "node:util"

import { opencode } from "./opencode.ts"

const plugin = new URL("..", import.meta.url).pathname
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
  /** Where OpenCode learns about plugins. */
  readonly settings: string
  private readonly env: Record<string, string>
  private readonly open: Terminal[] = []

  private constructor(home: string, more: Record<string, string>) {
    this.home = home
    this.account = join(home, ".local/share/oc-swarm/device.json")
    this.settings = join(home, ".config/opencode/opencode.json")
    this.env = {
      HOME: home,
      TMPDIR: home,
      PATH: `${join(home, "bin")}:${join(process.execPath, "..")}:/usr/bin:/bin`,
      SHELL: "/bin/sh",
      TERM: "xterm-256color",
      OPENCODE_DISABLE_FREE_MODELS: "1",
      // Otherwise OpenCode writes no links to this terminal, and no test could find one that shouldn't be there.
      FORCE_HYPERLINK: "1",
      ...more,
    }
  }

  static async start(more: Record<string, string> = {}) {
    // On a Mac, that folder has two names, and OpenCode uses the real one.
    const computer = new Computer(await realpath(await mkdtemp(join(tmpdir(), "oc-laptop-"))), more)
    const config = join(computer.home, ".config/opencode")
    await mkdir(join(computer.home, "project"))
    await mkdir(config, { recursive: true })
    // What systems use to open a browser. This only writes down what it should show.
    await mkdir(join(computer.home, "bin"))
    const opener = '#!/bin/sh\n[ ! -e "$HOME/no-browser" ] && echo "$1" >> "$HOME/opened"\n'
    for (const name of ["open", "xdg-open"]) await writeFile(join(computer.home, "bin", name), opener, { mode: 0o755 })
    await symlink(opencode, join(computer.home, "bin/opencode"))
    // What someone gets from the repository, without anything installed.
    for (const part of ["package.json", "src"]) await cp(join(plugin, part), join(computer.home, "plugin", part), { recursive: true })
    await computer.notifies(true)
    await computer.configure()
    // The usual port may belong to the person who runs the tests.
    computer.run("service", "set", "port", String(await freePort()))
    return computer
  }

  /** The pages that the browser was asked to show, which are then forgotten. */
  async opened() {
    const file = join(this.home, "opened")
    const pages = await readFile(file, "utf8").catch(() => "")
    if (pages) await rm(file)
    return pages.split("\n").filter(Boolean)
  }

  /** Waits for the next ones. OpenCode closes its dialog before the browser has even started. */
  async opens() {
    const end = Date.now() + PATIENCE
    for (;;) {
      const pages = await this.opened()
      if (pages.length) return pages
      if (Date.now() > end) throw new Error("the browser never opened")
      await sleep(50)
    }
  }

  /** Has OpenCode use our plugin, and whatever else a test needs. */
  configure(more: object = {}) {
    return writeFile(this.settings, JSON.stringify({ ...SETTINGS, plugins: [join(this.home, "plugin")], ...more }))
  }

  /** Whether OpenCode shows notifications of the system. It reads this when it starts. */
  notifies(notifications: boolean) {
    return writeFile(join(this.home, ".config/opencode/cli.json"), JSON.stringify({ attention: { notifications } }))
  }

  /** Closes everything, and gives OpenCode its usual settings again. Not the other way round: OpenCode 2.6.7 takes a
   * lock when any file next to its settings changes. If it ends just then, the lock stays, and OpenCode can't start for
   * a minute. */
  async reset() {
    await this.closeAll()
    await this.notifies(true)
    await this.configure()
  }

  /** Gives OpenCode MCP servers, for everything or only in a folder. */
  async serves(servers: object, folder?: string) {
    const mcp = { mcp: { servers } }
    if (folder === undefined) return this.configure(mcp)
    await mkdir(join(this.home, folder), { recursive: true })
    await writeFile(join(this.home, folder, "opencode.json"), JSON.stringify(mcp))
  }

  run(...args: string[]) {
    return this.runIn("", ...args)
  }

  runIn(folder: string, ...args: string[]) {
    return execFileSync(opencode, args, { cwd: join(this.home, folder), env: this.env, encoding: "utf8", timeout: PATIENCE })
  }

  /** Where OpenCode's server is. OpenCode doesn't say that if it doesn't answer within two seconds, as on a busy computer. */
  async address() {
    for (let tries = 1; ; tries++) {
      const status = this.run("service", "status")
      const [url] = status.match(/http:\/\/\S+/) ?? []
      if (url) return url
      if (tries === 5) throw new Error(`OpenCode's server is gone: ${status}`)
      await sleep(500)
    }
  }

  /** Runs what the person copied into another terminal, and returns everything that it says. */
  shell(command: string) {
    return execFileSync("/bin/sh", ["-c", `{ ${command}; } 2>&1`], { cwd: this.home, env: this.env, encoding: "utf8", timeout: PATIENCE })
  }

  /** The same in a folder, for commands that need something from the test's own process meanwhile. */
  async shellIn(folder: string, command: string) {
    const options = { cwd: join(this.home, folder), env: this.env, timeout: 2 * PATIENCE }
    return (await promisify(execFile)("/bin/sh", ["-c", `{ ${command}; } 2>&1`], options)).stdout
  }

  /** Saves accounts in OpenCode, in the form that it exports them. */
  async saveAccounts(accounts: object[]) {
    const file = join(this.home, "accounts.json")
    await writeFile(file, JSON.stringify(accounts))
    try {
      this.run("auth", "import", file)
    } finally {
      await rm(file)
    }
  }

  /** Stops OpenCode's server as when someone closes the laptop, and returns how to open it again. */
  async sleeps() {
    const { pid } = JSON.parse(await readFile(join(this.home, ".local/state/opencode/service.json"), "utf8")) as { pid: number }
    process.kill(pid, "SIGSTOP")
    return () => process.kill(pid, "SIGCONT")
  }

  /** Runs Git in a folder, as the person does. */
  git(folder: string, ...args: string[]) {
    const own = ["-c", "user.name=Alex", "-c", "user.email=alex@swarm.test", "-c", "init.defaultBranch=main"]
    return execFileSync("git", [...own, "-C", join(this.home, folder), ...args], { env: this.env, encoding: "utf8" })
  }

  /** Runs plain `opencode` in a folder. */
  async opencode(folder = "project", ...args: string[]) {
    const terminal = new Terminal(pty.spawn(opencode, args, {
      cwd: join(this.home, folder),
      env: this.env,
      name: "xterm-256color",
      cols: COLUMNS,
      rows: ROWS,
    }), () => this.whyNot())
    this.open.push(terminal)
    // The model appears once OpenCode is ready to work.
    const ready = async () => {
      const [found] = await terminal.shows(/What's new in|Build · Test Nobody|Linux Containers · /i)
      if (!found.startsWith("What's")) return
      // OpenCode shows that once, over its first screen.
      await terminal.enter()
      await terminal.hides("What's new in")
      await terminal.shows(/Build · Test Nobody|Linux Containers · /i)
    }
    await ready().catch(async (error: Error) => {
      throw new Error(`${error.message}\n${await this.whyNot().catch(String)}`)
    })
    return terminal
  }

  /** What may have kept OpenCode from starting, or from loading a plugin. Its log, which its service writes to too, is
   * kept with the screens. */
  private async whyNot() {
    const log = await readFile(join(this.home, ".local/share/opencode/log/opencode.log"), "utf8").catch(() => "")
    const kept = join(captures, `opencode-${Date.now()}.log`)
    await mkdir(captures, { recursive: true })
    await writeFile(kept, log)
    const locks = join(this.home, ".local/state/opencode/locks")
    const held = (await readdir(locks).catch(() => [])).map(async (name) => {
      const { mtimeMs } = await stat(join(locks, name))
      const by = await readFile(join(locks, name, "meta.json"), "utf8").catch(() => "nobody known")
      return `lock ${name}, ${Math.round((Date.now() - mtimeMs) / 1000)} s old, of ${by.replace(/\s+/g, " ")}`
    })
    const last = log.trimEnd().split("\n").slice(-15).map((line) => line.slice(0, 300))
    const has = JSON.parse(await readFile(this.settings, "utf8")) as { plugins?: unknown }
    return [`plugins ${JSON.stringify(has.plugins)}`, ...(await Promise.all(held)), `The end of ${kept}:`, ...last].join("\n")
  }

  /** Also what a failed test left open, which would go on asking the server. */
  async closeAll() {
    for (const terminal of this.open.splice(0)) await terminal.close()
  }

  async stop() {
    await this.closeAll()
    this.run("service", "stop")
    await rm(this.home, { recursive: true, force: true, maxRetries: 5 })
  }
}

export class Terminal {
  private readonly screen = new xterm.Terminal({ cols: COLUMNS, rows: ROWS, allowProposedApi: true })
  private readonly program: IPty
  private readonly exited: Promise<void>
  private readonly whyNot: () => Promise<string>
  /** Everything that OpenCode sent to the terminal, with its control sequences. */
  raw = ""

  constructor(program: IPty, whyNot = async () => "") {
    this.program = program
    this.whyNot = whyNot
    this.exited = new Promise((resolve) => program.onExit(() => resolve()))
    program.onData((data) => {
      this.raw += data
      // Says that it can show notifications, in the way that kitty does.
      if (data.includes("\x1b]99;i=opentui-notifications:p=?")) program.write("\x1b]99;i=opentui-notifications:p=?;p=title,body\x1b\\")
      this.screen.write(data)
    })
    // Answers what OpenCode asks the terminal.
    this.screen.onData((data) => program.write(data))
  }

  /** Makes the window smaller or larger. */
  resize(columns: number, rows: number) {
    this.screen.resize(columns, rows)
    this.program.resize(columns, rows)
  }

  text() {
    const { active } = this.screen.buffer
    const lines = Array.from({ length: this.screen.rows }, (_, y) => active.getLine(active.viewportY + y)?.translateToString(true))
    return lines.join("\n")
  }

  /** Everything on the screen in one line, however it is broken there, without bars. */
  line = () => this.text().replace(/[\s█▀▄│┃]+/g, " ")

  /** How often the screen shows a text. */
  count = (text: string) => this.line().split(text).length - 1

  /** Watches the screen until something is done, and fails if it ever shows a text. */
  async neverShows(text: string, meanwhile: Promise<unknown>) {
    let over = false
    void meanwhile.catch(() => {}).then(() => (over = true))
    while (!over) {
      if (this.line().includes(text)) throw new Error(`the screen shows ${text}:\n${this.text()}`)
      await sleep(20)
    }
    await meanwhile
  }

  /** Closes the laptop, which stops every program on it, and opens it again. */
  sleeps = () => process.kill(this.program.pid, "SIGSTOP")
  wakes = () => process.kill(this.program.pid, "SIGCONT")

  /** Ends it without a chance to do anything. */
  dies = () => process.kill(this.program.pid, "SIGKILL")

  /** Waits until the screen has a text, ignoring how the lines are broken. */
  async shows(expected: string | RegExp, patience = PATIENCE): Promise<RegExpMatchArray> {
    const pattern = typeof expected === "string" ? new RegExp(expected.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")) : expected
    const deadline = Date.now() + patience
    for (;;) {
      const found = this.line().match(pattern)
      if (found) return found
      if (Date.now() > deadline) throw new Error(`the screen never showed ${pattern}:\n${this.text()}`)
      await sleep(50)
    }
  }

  /** Waits until the dialog with a title says something. What is beside it on the screen doesn't count. */
  async says(title: string, expected: string) {
    const deadline = Date.now() + PATIENCE
    for (;;) {
      const lines = this.text().split("\n")
      const top = lines.findIndex((line) => new RegExp(`${title} +esc`).test(line))
      const [from, to] = [lines[top]?.indexOf(title), (lines[top]?.indexOf(" esc") ?? 0) + 4]
      const dialog = lines.slice(Math.max(top, 0)).map((line) => line.slice(from, to))
      if (top >= 0 && dialog.join(" ").replace(/\s+/g, " ").includes(expected)) return
      if (Date.now() > deadline) throw new Error(`the dialog ${title} never said ${expected}:\n${this.text()}`)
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

  /** What the system showed while the person was in another window. */
  notifications() {
    const all = this.raw.matchAll(/\x1b\]99;[^;]*p=body[^;]*;([^\x1b]*)/g)
    return [...all].map(([, body]) => Buffer.from(body!, "base64").toString())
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

  /** What a terminal also does with the paths of files that are dropped on it. */
  paste = (text: string) => this.type(`\x1b[200~${text}\x1b[201~`)

  enter = () => this.type("\r")
  /** Presses keys for a question in a remote session, or for the list of /swarm, once someone could have read it. */
  async answer(...keys: string[]) {
    await sleep(1_200)
    for (const key of keys) await this.type(key)
  }
  escape = () => this.type("\x1b")
  tab = () => this.type("\t")
  pageDown = () => this.type("\x1b[6~")
  end = () => this.type("\x1b[F")
  /** Holds Control and presses a letter. */
  control = (letter: string) => this.type(String.fromCharCode(letter.charCodeAt(0) & 31))
  /** Where a text starts on the screen, counted from zero. */
  find(text: string) {
    const lines = this.text().split("\n")
    const y = lines.findIndex((line) => line.includes(text))
    if (y < 0) throw new Error(`the screen doesn't show ${text}:\n${this.text()}`)
    return { x: lines[y]!.indexOf(text), y }
  }
  /** Uses the left mouse button. */
  mouse = (what: "press" | "drag" | "release", { x, y }: { x: number; y: number }) =>
    this.type(`\x1b[<${what === "drag" ? 32 : 0};${x + 1};${y + 1}${what === "release" ? "m" : "M"}`)
  /** Goes to another window. */
  leave = () => this.type("\x1b[O")

  async command(name: string) {
    await this.type(name)
    if (/^\/(swarm|models|plugins)/.test(name)) await this.lists(name)
    await this.enter()
  }

  /** Waits until OpenCode offers a command that was typed. Ours are there a moment after the screen, and Enter would
   * send the name as a prompt until then. While they arrive, OpenCode can also lose an Enter for its own. */
  private async lists(name: string) {
    const listed = new RegExp(`${name} {2,}\\S`)
    const comes = async (patience: number) => {
      const deadline = Date.now() + patience
      while (!listed.test(this.text())) {
        if (Date.now() > deadline) return false
        await sleep(50)
      }
      return true
    }
    if (await comes(PATIENCE)) return
    const before = this.text()
    // Tells a list that is out of date from a plugin that isn't there.
    await this.control("u")
    await this.type(name)
    const again = (await comes(5_000)) ? "only after typing it again" : "also not after typing it again"
    throw new Error(`OpenCode never offered ${name}, ${again}:\n${before}\n${await this.whyNot().catch(String)}`)
  }

  /** Chooses something in a list that opens, once its search found that. An empty search shows `hint`. */
  async pick(title: string, hint: string) {
    await this.shows(hint)
    await this.type(title)
    await this.hides(hint)
    await this.enter()
  }

  async close() {
    this.program.kill()
    // While it is stopped, it wouldn't end.
    try {
      this.wakes()
    } catch {
      // It has ended already.
    }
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
