// Where Claude Code keeps this person's logins, each in a folder of its own. Only this daemon has
// them. A login gets there once it is finished, never leaves it, and nothing here reads it.

import { ClaudeIO } from "@opencode/core/plugin/provider/claude-agent/claude/io"
import { type ChildProcess, spawn, type StdioOptions } from "node:child_process"
import { existsSync, rmSync, writeFileSync } from "node:fs"
import { mkdir, mkdtemp, open, readdir, rename, rm, stat, writeFile } from "node:fs/promises"
import { homedir } from "node:os"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { Worker } from "node:worker_threads"
import copiesThread from "swarm:claude-copies"

import { isInstalled, PROGRAM } from "./claude-programs"
import * as memory from "./memory"

const DATA = join(homedir(), ".swarm-daemon")
/** Has a folder for each plan, except the one from before people could have several. */
const PLANS = join(DATA, "claude-plans")
/** Has a folder for each sign-in that isn't finished. The name is short because of `temporary`. */
const UNFINISHED = join(DATA, "new")

/** How a sign-in ends that worked, but with an account that agents here can't use. The page knows
 * this number. */
const PAYS = 64

const ID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}/
const ONLY_ID = new RegExp(`${ID.source}$`)
/** How deep below its folder Claude Code keeps things of one conversation. */
const DEEPEST = 3
/** In milliseconds. Has to fit into the 40 seconds that the worker waits for a daemon to end. */
const LONGEST_RENEWAL = 10_000

const THREAD = join(dirname(fileURLToPath(import.meta.url)), "claude-copies.mjs")
/** Puts the thread for copies next to this program. */
export const addThread = () => writeFileSync(THREAD, copiesThread)

/** For a daemon that starts. No sign-in outlives the one before. */
export const deleteUnfinished = () => rmSync(UNFINISHED, { recursive: true, force: true, maxRetries: 5 })

const running = new Map<ChildProcess, Folder>()
process.on("exit", () => running.forEach((_, child) => child.kill("SIGKILL")))

type Start = { command: string; args: string[]; env: Record<string, string | undefined>; signal: AbortSignal }

const ended = (child: ChildProcess, event: "exit" | "close" = "exit") =>
  new Promise<number>((resolve) => {
    child.on(event, (code: number | null) => resolve(code ?? 1)).on("error", () => resolve(1))
  })

/** Returns once a file, or the names in a folder, would survive a power cut. Never reads it. */
async function saved(path: string) {
  const file = await open(path)
  try {
    await file.sync()
  } finally {
    await file.close()
  }
}

/** Everything that Claude Code writes for one plan, so that signing out can delete all of it. */
export class Folder {
  private readonly own: string
  private readonly config: string
  private readonly login: string
  /** Claude Code has this from before it asks for a new login until that is saved. */
  private readonly renewing: string
  /** Changes when an account that has no file of its own for the login is signed out. */
  private readonly signedOut: string
  /** It names its copies of conversations after the folder it runs in, so that never changes. */
  private readonly work: string
  private readonly home: string
  /** Where it has sockets and other files outside of its folders. Without this, plans would share
   * them. The path has to stay short, because Linux only takes 107 characters for a socket. */
  private readonly temporary: string | undefined

  /**
   * Without an ID, this is the plan from before people could have several. It stays where it is.
   * With a second folder, this is a sign-in to the plan that isn't finished.
   */
  constructor(
    private readonly id?: string,
    unfinished?: string,
  ) {
    // It becomes a path, and what comes after this deletes folders.
    if (id !== undefined && !ONLY_ID.test(id)) throw new Error("this is no ID of a plan")
    this.own = unfinished ?? (id === undefined ? join(DATA, "claude") : join(PLANS, id))
    this.config = join(this.own, "config")
    this.login = join(this.config, ".credentials.json")
    this.renewing = join(this.config, ".oauth_refresh.lock")
    this.signedOut = join(this.own, "signed-out")
    this.work = join(this.own, "work")
    this.home = join(this.own, "home")
    this.temporary = id === undefined && !unfinished ? undefined : join(this.own, "tmp")
  }

  /** Nothing else of this daemon's environment, and nothing that isn't needed for the plan. */
  environment = (): Record<string, string | undefined> => ({
    ...Object.fromEntries(Object.entries(process.env).filter(([name]) => /^(path|term|lang|\w+_proxy)$/i.test(name))),
    HOME: this.home,
    ...(this.temporary ? { TMPDIR: this.temporary } : {}),
    CLAUDE_CONFIG_DIR: this.config,
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
    DISABLE_AUTOUPDATER: "1",
    DISABLE_ERROR_REPORTING: "1",
    DISABLE_TELEMETRY: "1",
  })

  prepare = async () => {
    const all = [this.own, this.config, this.work, this.home, this.temporary]
    for (const folder of all) if (folder) await mkdir(folder, { recursive: true, mode: 0o700 })
  }

  hasLogin = () => existsSync(this.login)

  /** Whether anything is left of a plan, also if its login doesn't work any more. */
  hasAnything = () => existsSync(this.own)

  /** Changes when the programs arrive, and when somebody signs in or out. */
  look = async () => {
    const files = [this.login, this.signedOut].map((file) => stat(file).catch(() => undefined))
    const [login, signedOut] = await Promise.all(files)
    return `${await isInstalled()} ${login?.mtimeMs ?? "none"} ${signedOut?.mtimeMs ?? "none"}`
  }

  /**
   * Returns once no Claude Code of this plan renews its login. Anthropic may end the old one with
   * that, so one that is killed before it has saved the new one could lose it.
   */
  renewed = async () => {
    const isRenewing = async () => {
      // One that was killed leaves it behind, usually with an earlier daemon.
      const lock = await stat(this.renewing).catch(() => undefined)
      return !!lock && lock.mtimeMs > performance.timeOrigin && this.running().length > 0
    }
    for (const end = Date.now() + LONGEST_RENEWAL; Date.now() < end && (await isRenewing()); )
      await new Promise((resolve) => setTimeout(resolve, 50))
  }

  /** Ends every Claude Code of this plan, whatever it does. */
  endAll = () =>
    Promise.all(
      this.running().map((child) => {
        const ended = new Promise((resolve) => child.on("exit", resolve).on("error", resolve))
        child.kill("SIGKILL")
        return ended
      }),
    )

  private running = () => [...running].filter(([, folder]) => folder === this).map(([child]) => child)

  private keep = (child: ChildProcess) => {
    running.set(child, this)
    const forget = () => running.delete(child)
    return child.on("exit", forget).on("error", forget)
  }

  /** Which conversations the running ones write down. */
  private written = () => {
    const ids = new Set<string>()
    for (const { spawnargs } of this.running())
      for (const argument of spawnargs) {
        const id = argument.replace(/^--[\w-]+=/, "")
        if (ID.test(id)) ids.add(id)
      }
    return ids
  }

  /** For OpenCode. The project's folder only exists in the sandbox, so this runs elsewhere. */
  start = ({ command, args, env, signal }: Start) => {
    // An update of OpenCode may put this together in another way.
    if (env.CLAUDE_CONFIG_DIR !== this.config) throw new Error("this would use the login of another plan")
    const child = this.keep(spawn(command, args, { cwd: this.work, env, signal, stdio: ["pipe", "pipe", "ignore"] }))
    memory.endFirst(child)
    return child
  }

  /**
   * Runs Claude Code itself with this person's login, and returns its exit code. Signing in is
   * `claude auth login`, which has to run unchanged and be shown to the person as it is.
   */
  byHand = async (args: string[], stdio: "inherit" | "ignore") => {
    await this.prepare()
    return ended(this.spawn(args, stdio))
  }

  private spawn = (args: string[], stdio: StdioOptions) =>
    this.keep(spawn(PROGRAM, args, { cwd: this.work, env: this.environment(), stdio }))

  /**
   * What the worker runs in a terminal next to the daemon, for the person to sign in. Claude Code
   * can delete the old login before it has saved another, and can be stopped at any moment. So it
   * works in a new folder, and only a login that is finished gets to its place, in one step. The
   * daemon notices that.
   */
  signIn = async (args: string[]) => {
    await this.prepare()
    await this.deleteSignIns()
    await mkdir(UNFINISHED, { recursive: true, mode: 0o700 })
    const folder = await mkdtemp(join(UNFINISHED, this.prefix()))
    try {
      const unfinished = new Folder(this.id, folder)
      const code = await unfinished.byHand(args, "inherit")
      return code === 0 ? await this.take(unfinished, args.includes("--console")) : code
    } finally {
      await rm(folder, { recursive: true, force: true, maxRetries: 5 })
    }
  }

  /** Puts a new login in the place of the old one, and returns the exit code of the sign-in. */
  private take = async (from: Folder, pays: boolean) => {
    if (pays) {
      console.log("Agents here can't use an account that pays for each use, so nothing was changed.")
      return PAYS
    }
    // Claude Code can say that it worked although it couldn't save the login.
    if (!(await from.hasFinishedLogin())) {
      console.log("Claude Code saved no login. The disk of this computer may be full.")
      return 1
    }
    if (await this.hasKey()) {
      // Claude Code could go on with the key, which costs money. This has no plan to lose.
      await this.byHand(["auth", "logout"], "ignore")
      await writeFile(this.signedOut, "")
      if (await this.hasKey()) {
        console.log("Claude Code can't sign out of the account that pays for each use. Sign out of Claude first.")
        return 1
      }
    }
    try {
      // Fails if someone signed out in the meantime, because then its folder is gone.
      await rename(from.login, this.login)
    } catch {
      console.log("The new login couldn't be saved. Try again.")
      return 1
    }
    await saved(this.config).catch(() => {})
    return 0
  }

  /** Also makes sure that it is on the disk, before it takes the place of another one. */
  private hasFinishedLogin = async () => {
    const found = await stat(this.login).catch(() => undefined)
    if (!found?.isFile() || found.size === 0) return false
    return saved(this.login).then(
      () => true,
      () => false,
    )
  }

  /** Whether this has an account that pays for each use, from when that could still get here. Only
   * Claude Code knows, because it keeps the key between its own settings. */
  private hasKey = async () => {
    const child = this.spawn(["auth", "status"], ["ignore", "pipe", "ignore"])
    let said = ""
    child.stdout?.setEncoding("utf8").on("data", (text: string) => (said += text))
    if ((await ended(child, "close")) !== 0) return false
    try {
      const { authMethod } = JSON.parse(said)
      return typeof authMethod === "string" && !["claude.ai", "none"].includes(authMethod)
    } catch {
      // Then the old login stays until the new one takes its place.
      return false
    }
  }

  private prefix = () => `${this.id ?? "first"}-`

  /** Deletes what sign-ins left behind that were stopped. */
  private deleteSignIns = async () => {
    const left = (await readdir(UNFINISHED).catch(() => [])).filter((name) => name.startsWith(this.prefix()))
    for (const name of left) await rm(join(UNFINISHED, name), { recursive: true, force: true, maxRetries: 5 })
  }

  /** Deletes the login and everything else that Claude Code wrote. */
  deleteAll = async () => {
    await this.endAll()
    await this.deleteSignIns()
    await rm(this.own, { recursive: true, force: true, maxRetries: 5 })
  }

  /** Whether Claude Code has a copy of this conversation. */
  hasCopy = (id: string) => ClaudeIO.real.sessionExists(id, this.config)
  fork = (id: string, upTo: string): ReturnType<typeof ClaudeIO.real.fork> => this.apart("fork", [id, upTo])
  remove = (id: string): Promise<void> => this.apart("remove", [id])

  /** Anthropic's package finds these copies by the environment of the whole program, which is the
   * same for all plans. So this runs in a thread with an environment of its own. */
  private apart = async <T>(name: keyof typeof ClaudeIO.helpers, args: string[]): Promise<T> => {
    const env = { ...process.env, CLAUDE_CONFIG_DIR: this.config }
    const thread = new Worker(THREAD, { env, workerData: { name, args } })
    try {
      return await new Promise<T>((resolve, reject) => {
        thread.once("message", ({ problem, value }) => (problem ? reject(new Error(problem)) : resolve(value)))
        thread.once("error", reject).once("exit", () => reject(new Error("the thread for copies ended early")))
      })
    } finally {
      void thread.terminate()
    }
  }

  /**
   * Deletes Claude Code's own copies of conversations, except these and those it works on.
   * It leaves old ones behind, for example when a conversation goes on differently.
   */
  deleteCopies = async (except: Set<string>) => {
    const kept = new Set([...this.written(), ...except])
    const clean = async (folder: string, depth: number) => {
      for (const entry of await readdir(folder, { withFileTypes: true }).catch(() => [])) {
        const path = join(folder, entry.name)
        const id = ID.exec(entry.name)?.[0]
        if (id && !kept.has(id)) await rm(path, { recursive: true, force: true })
        else if (!id && entry.isDirectory() && depth < DEEPEST) await clean(path, depth + 1)
      }
    }
    await clean(this.config, 1)
  }
}

/** The IDs of all plans that have a folder here, also of those that the server doesn't know. */
export const savedPlans = async () => (await readdir(PLANS).catch(() => [])).filter((name) => ONLY_ID.test(name))
