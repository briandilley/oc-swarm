// Where Claude Code is, and where it keeps this person's login. Only this daemon has
// either. The login never leaves its folder, and nothing here reads it.

import { type ChildProcess, spawn } from "node:child_process"
import { constants, existsSync } from "node:fs"
import { access, mkdir, readdir, rm, stat, writeFile } from "node:fs/promises"
import { homedir } from "node:os"
import { join } from "node:path"

import * as memory from "./memory"

/** The worker puts both here, unchanged and checked. The program comes last. */
const PROGRAMS = join(homedir(), ".swarm-claude")
export const PROGRAM = join(PROGRAMS, "claude")
export const SDK = join(PROGRAMS, "sdk.mjs")

/** Everything that Claude Code writes, so that signing out can delete all of it. */
const OWN = join(homedir(), ".swarm-daemon", "claude")
const CONFIG = join(OWN, "config")
const LOGIN = join(CONFIG, ".credentials.json")
/** Changes with each sign-in. Some kinds of accounts have no file of their own for the login. */
const SIGNED_IN = join(OWN, "signed-in")
/** It names its copies of conversations after the folder it runs in, so that never changes. */
const WORK = join(OWN, "work")
const HOME = join(OWN, "home")

const ID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}/
/** How deep below its folder Claude Code keeps things of one conversation. */
const DEEPEST = 3

// Its package reads this for the copies of conversations.
process.env.CLAUDE_CONFIG_DIR = CONFIG

/** Nothing else of this daemon's environment, and nothing that isn't needed for the plan. */
export const environment = (): Record<string, string | undefined> => ({
  ...Object.fromEntries(Object.entries(process.env).filter(([name]) => /^(path|term|lang|\w+_proxy)$/i.test(name))),
  HOME,
  CLAUDE_CONFIG_DIR: CONFIG,
  CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
  DISABLE_AUTOUPDATER: "1",
  DISABLE_ERROR_REPORTING: "1",
  DISABLE_TELEMETRY: "1",
})

export const prepare = async () => {
  for (const folder of [OWN, CONFIG, WORK, HOME]) await mkdir(folder, { recursive: true, mode: 0o700 })
}

export const isInstalled = () =>
  access(PROGRAM, constants.X_OK).then(
    () => existsSync(SDK),
    () => false,
  )

export const hasLogin = async () => existsSync(LOGIN)

/** Whether anything is left of a plan, also if its login doesn't work any more. */
export const hasAnything = () => existsSync(OWN)

/** Changes when the programs arrive, and when somebody signs in or out. */
export async function look() {
  const [login, signedIn] = await Promise.all([LOGIN, SIGNED_IN].map((file) => stat(file).catch(() => undefined)))
  return `${await isInstalled()} ${login?.mtimeMs ?? "none"} ${signedIn?.mtimeMs ?? "none"}`
}

const running = new Set<ChildProcess>()

/** Ends every Claude Code, whatever it does. */
export const endAll = () =>
  Promise.all(
    [...running].map((child) => {
      const ended = new Promise((resolve) => child.on("exit", resolve).on("error", resolve))
      child.kill("SIGKILL")
      return ended
    }),
  )
process.on("exit", () => void endAll())

const keep = (child: ChildProcess) => {
  running.add(child)
  const forget = () => running.delete(child)
  return child.on("exit", forget).on("error", forget)
}

/** Which conversations the running ones write down. */
const written = () => {
  const ids = new Set<string>()
  for (const { spawnargs } of running)
    for (const argument of spawnargs) {
      const id = argument.replace(/^--[\w-]+=/, "")
      if (ID.test(id)) ids.add(id)
    }
  return ids
}

type Start = { command: string; args: string[]; env: Record<string, string | undefined>; signal: AbortSignal }

/** For OpenCode. The project's folder only exists in the sandbox, so this runs elsewhere. */
export const start = ({ command, args, env, signal }: Start) => {
  const child = keep(spawn(command, args, { cwd: WORK, env, signal, stdio: ["pipe", "pipe", "ignore"] }))
  memory.endFirst(child)
  return child
}

/**
 * Runs Claude Code itself with this person's login, and returns its exit code. Signing in is
 * `claude auth login`, which has to run unchanged and be shown to the person as it is.
 */
export async function byHand(args: string[], stdio: "inherit" | "ignore") {
  await prepare()
  const child = keep(spawn(PROGRAM, args, { cwd: WORK, env: environment(), stdio }))
  return new Promise<number>((resolve) => {
    child.on("exit", (code) => resolve(code ?? 1)).on("error", () => resolve(1))
  })
}

/**
 * What the worker runs in a terminal next to the daemon, for the person to sign in. The daemon
 * then looks again, but not after a try that failed, because that changed nothing.
 */
export async function signIn(args: string[]) {
  const code = await byHand(args, "inherit")
  if (code === 0) await writeFile(SIGNED_IN, "").catch(() => {})
  return code
}

/** Deletes the login and everything else that Claude Code wrote. */
export async function deleteAll() {
  await endAll()
  await rm(OWN, { recursive: true, force: true, maxRetries: 5 })
}

/**
 * Deletes Claude Code's own copies of conversations, except these and those it works on.
 * It leaves old ones behind, for example when a conversation goes on differently.
 */
export async function deleteCopies(except: Set<string>) {
  const kept = new Set([...written(), ...except])
  const clean = async (folder: string, depth: number) => {
    for (const entry of await readdir(folder, { withFileTypes: true }).catch(() => [])) {
      const path = join(folder, entry.name)
      const id = ID.exec(entry.name)?.[0]
      if (id && !kept.has(id)) await rm(path, { recursive: true, force: true })
      else if (!id && entry.isDirectory() && depth < DEEPEST) await clean(path, depth + 1)
    }
  }
  await clean(CONFIG, 1)
}
