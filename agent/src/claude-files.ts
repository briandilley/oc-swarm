// Where Claude Code keeps this person's logins, each in a folder of its own. Only this daemon has
// them. A login never leaves its folder, and nothing here reads it.

import { ClaudeIO } from "@opencode/core/plugin/provider/claude-agent/claude/io"
import { type ChildProcess, spawn } from "node:child_process"
import { existsSync, writeFileSync } from "node:fs"
import { mkdir, readdir, rm, stat, writeFile } from "node:fs/promises"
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

const ID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}/
const ONLY_ID = new RegExp(`${ID.source}$`)
/** How deep below its folder Claude Code keeps things of one conversation. */
const DEEPEST = 3

const THREAD = join(dirname(fileURLToPath(import.meta.url)), "claude-copies.mjs")
/** Puts the thread for copies next to this program. */
export const addThread = () => writeFileSync(THREAD, copiesThread)

const running = new Map<ChildProcess, Folder>()
process.on("exit", () => running.forEach((_, child) => child.kill("SIGKILL")))

type Start = { command: string; args: string[]; env: Record<string, string | undefined>; signal: AbortSignal }

/** Everything that Claude Code writes for one plan, so that signing out can delete all of it. */
export class Folder {
  private readonly own: string
  private readonly config: string
  private readonly login: string
  /** Changes with each sign-in. Some kinds of accounts have no file of their own for the login. */
  private readonly signedIn: string
  /** It names its copies of conversations after the folder it runs in, so that never changes. */
  private readonly work: string
  private readonly home: string
  /** Where it has sockets and other files outside of its folders. Without this, plans would share
   * them. The path has to stay short, because Linux only takes 107 characters for a socket. */
  private readonly temporary: string | undefined

  /** Without an ID, this is the plan from before people could have several. It stays where it is. */
  constructor(id?: string) {
    // It becomes a path, and what comes after this deletes folders.
    if (id !== undefined && !ONLY_ID.test(id)) throw new Error("this is no ID of a plan")
    this.own = id === undefined ? join(DATA, "claude") : join(PLANS, id)
    this.config = join(this.own, "config")
    this.login = join(this.config, ".credentials.json")
    this.signedIn = join(this.own, "signed-in")
    this.work = join(this.own, "work")
    this.home = join(this.own, "home")
    this.temporary = id === undefined ? undefined : join(this.own, "tmp")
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
    const files = [this.login, this.signedIn].map((file) => stat(file).catch(() => undefined))
    const [login, signedIn] = await Promise.all(files)
    return `${await isInstalled()} ${login?.mtimeMs ?? "none"} ${signedIn?.mtimeMs ?? "none"}`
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
    const child = this.keep(spawn(PROGRAM, args, { cwd: this.work, env: this.environment(), stdio }))
    return new Promise<number>((resolve) => {
      child.on("exit", (code) => resolve(code ?? 1)).on("error", () => resolve(1))
    })
  }

  /**
   * What the worker runs in a terminal next to the daemon, for the person to sign in. The daemon
   * then looks again, but not after a try that failed, because that changed nothing.
   */
  signIn = async (args: string[]) => {
    const code = await this.byHand(args, "inherit")
    if (code === 0) await writeFile(this.signedIn, "").catch(() => {})
    return code
  }

  /** Deletes the login and everything else that Claude Code wrote. */
  deleteAll = async () => {
    await this.endAll()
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
