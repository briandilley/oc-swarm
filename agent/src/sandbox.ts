// Runs OpenCode's tools in sandboxes. OpenCode only needs a way to start a command,
// and builds everything else on that, such as reading files.

import { execDefaults } from "@opencode/core/environment/exec-defaults"
import { type EnvironmentDriver, EnvironmentFiles, WorkspaceDriver } from "@opencode/sdk/effect"
import { Effect, PlatformError, Redacted, Sink, Stream } from "effect"
import { type ChildProcess, ChildProcessSpawner } from "effect/process"

import { endGroups, resolvePath, type Running, run } from "./helper"
import { AGENTS_FILE, isIn, WORKSPACE } from "./ids"

/** Where the worker puts its programs in every sandbox. */
const SEARCH = "/.swarm/rg"
/** How much normal output, and how many errors, may wait for OpenCode to read them. */
const MOST_WAITING = 1024 * 1024
/** OpenCode gives every command of an agent this variable. */
const SESSION = "OPENCODE_SESSION_ID"
/** What a shell reports for a command that was killed. */
const KILLED = 137
/** How OpenCode's own scripts say that a file is missing. */
const NOT_FOUND = 44
/** Those in the folder of a session that shares its sandbox. */
const INSTRUCTIONS = new RegExp(`^(${WORKSPACE}/[0-9a-f-]{36})/(?:[^\0]*/)?${AGENTS_FILE.replace(".", "\\.")}$`)

const failed = (error: unknown) =>
  PlatformError.systemError({
    _tag: "Unknown",
    module: "Sandbox",
    method: "run",
    description: error instanceof Error ? error.message : String(error),
  })

const attempt = <T>(work: () => Promise<T>) => Effect.tryPromise({ try: work, catch: failed })

let started = 0

const spawnIn = (sandbox: string) => (command: ChildProcess.Command) =>
  Effect.gen(function* () {
    if (command._tag !== "StandardCommand") return yield* Effect.fail(failed("Sandboxes can't connect commands."))
    const { options } = command
    const line = [command.command, ...command.args].map((word) =>
      Redacted.isRedacted(word) ? Redacted.value(word) : word,
    )
    if (yield* attempt(() => leadsAway(sandbox, line))) line.splice(0, line.length, "sh", "-c", `exit ${NOT_FOUND}`)
    const shell = typeof options.shell === "string" ? options.shell : "sh"
    const input = Stream.isStream(options.stdin) ? options.stdin : undefined
    const running = yield* Effect.acquireRelease(
      attempt(() =>
        run(sandbox, {
          command: options.shell ? [shell, "-c", line.join(" ")] : line,
          folder: options.cwd ?? WORKSPACE,
          environment: Object.fromEntries(
            Object.entries(options.env ?? {}).filter((entry): entry is [string, string] => entry[1] !== undefined),
          ),
          input: input !== undefined,
          group: String(options.env?.[SESSION] ?? ""),
        }),
      ),
      (running) => Effect.sync(running.close),
    )
    if (input) {
      const send = (contents: Uint8Array, last: boolean) => attempt(() => running.send(contents, last))
      // A command may end without reading everything, which is up to the command.
      const feed = Stream.runForEach(input, (contents) => send(contents, false)).pipe(
        Effect.andThen(send(new Uint8Array(), true)),
        Effect.ignore,
      )
      yield* Effect.forkScoped(feed)
    }
    const output = new Output(running)
    const read = (...kinds: Kind[]) => Stream.suspend(() => Stream.fromAsyncIterable(output.read(kinds), failed))
    return ChildProcessSpawner.makeHandle({
      pid: ChildProcessSpawner.ProcessId(++started),
      exitCode: attempt(() => output.exit).pipe(Effect.map(ChildProcessSpawner.ExitCode)),
      isRunning: Effect.sync(() => !output.ended),
      kill: () => Effect.sync(() => output.kill()),
      stdin: Sink.drain,
      stdout: read("stdout"),
      stderr: read("stderr"),
      all: read("stdout", "stderr"),
      getInputFd: () => Sink.drain,
      getOutputFd: () => Stream.empty,
      unref: Effect.succeed(Effect.void),
    })
  })

/**
 * Whether OpenCode is about to read instructions that aren't really in the folder of the
 * session. It does that by itself after an agent read something near them, and asks nobody. A
 * repository could have a link there to someone's sign-ins.
 */
async function leadsAway(sandbox: string, line: string[]) {
  const at = line.findIndex((word) => INSTRUCTIONS.test(word))
  const path = line[at]
  const folder = path && INSTRUCTIONS.exec(path)?.[1]
  // Its script for reading gets more after the path, such as how much. That for writing doesn't.
  if (!path || !folder || at === line.length - 1) return false
  return !isIn(folder, (await resolvePath(sandbox, path)).path)
}

type Kind = "stdout" | "stderr"

/**
 * Keeps what a command prints until OpenCode reads it, either apart or in the order it arrived.
 * Nothing goes missing without an error, however late or often OpenCode asks.
 */
class Output {
  readonly exit: Promise<number>
  ended = false
  private waiting: { kind: Kind; contents: Uint8Array }[] = []
  private readonly size = { stdout: 0, stderr: 0 }
  private readonly taken = new Set<Kind>()
  private readonly unwanted = new Set<Kind>()
  private news = Promise.withResolvers<void>()
  private killed = false

  constructor(private readonly running: Running) {
    this.exit = this.pump()
    // Whoever needs the exit code or the output also gets the failure.
    this.exit.catch(() => {})
  }

  async *read(kinds: Kind[]) {
    if (kinds.some((kind) => this.taken.has(kind))) throw new Error("Something already read this output.")
    for (const kind of kinds) this.taken.add(kind)
    try {
      while (true) {
        const next = this.take(kinds)
        if (next.length) yield* next
        else if (!this.ended) await this.news.promise
        else return void (await this.exit)
      }
    } finally {
      for (const kind of kinds) this.unwanted.add(kind)
      this.take(kinds)
    }
  }

  kill() {
    this.killed = true
    this.running.close()
    this.changed()
  }

  private take(kinds: Kind[]) {
    const { true: taken = [], false: rest = [] } = Object.groupBy(this.waiting, ({ kind }) => `${kinds.includes(kind)}`)
    this.waiting = rest
    for (const kind of kinds) this.size[kind] = 0
    // Not otherwise, or two readers would wake each other forever.
    if (taken.length) this.changed()
    return taken.map(({ contents }) => contents)
  }

  private changed() {
    this.news.resolve()
    this.news = Promise.withResolvers()
  }

  private async pump() {
    try {
      for await (const { stdout, stderr, exit, problem } of this.running.replies) {
        if (exit !== undefined) return exit
        if (problem !== undefined) throw new Error(problem)
        const kind = stderr ? "stderr" : "stdout"
        const contents = stdout ?? stderr
        if (!contents || this.unwanted.has(kind)) continue
        this.waiting.push({ kind, contents })
        this.size[kind] += contents.length
        this.changed()
        while (this.size[kind] >= MOST_WAITING && !this.killed) await this.news.promise
      }
      throw new Error("The sandbox sent something damaged.")
    } catch (error) {
      if (this.killed) return KILLED
      throw error
    } finally {
      this.ended = true
      this.changed()
    }
  }
}

/**
 * OpenCode's own way to read a file, which knows how large the file is but doesn't compare. An
 * agent would take the start of a file for all of it, and could save that.
 */
const readWhole = (spawner: EnvironmentDriver.Driver["spawner"]): EnvironmentFiles.Files["read"] => {
  const { read } = execDefaults(spawner)
  return (path, range) =>
    Effect.flatMap(read(path, range), (result) => {
      const left = Math.max(0, result.info.size - (range?.offset ?? 0))
      // Linux makes up the size of its own files there.
      const whole = result.bytes.length >= Math.min(left, range?.length ?? left) || path.startsWith("/sys/")
      const cause = new Error(`${path} became shorter while it was read.`)
      return whole ? Effect.succeed(result) : Effect.fail(new EnvironmentFiles.Failed({ path, cause }))
    })
}

/** Ends what these sessions left running in the background, which no command waits for. */
export async function endLeftovers(sandbox: string, sessions: string[]) {
  const problem = await endGroups(sandbox, sessions).catch((error: unknown) => error)
  // Something in there may have ended the helper that kept track of it, or an older helper
  // started the command. Then this finds what kept its environment.
  const find = `grep -qa ${sessions.map((id) => `-e ${SESSION}=${id}`).join(" ")} "$process/environ"`
  const each = (signal: string) =>
    `for process in /proc/[0-9]*; do ${find} && kill -${signal} "\${process#/proc/}"; done 2>/dev/null`
  const command = ["sh", "-c", `${each("KILL")}; ${each("KILL")}; true`]
  const { replies } = await run(sandbox, { command, folder: WORKSPACE, environment: {}, input: false, group: "" })
  for await (const { problem } of replies) if (problem) throw new Error(problem)
  if (problem) throw problem
}

/** The sandbox already exists. The server and the worker decide when it runs. */
export const sandboxes = WorkspaceDriver.make({
  options: { shell: "/bin/sh", home: Effect.succeed("/home/agent"), rg: Effect.succeed(SEARCH) },
  create: () => Effect.die("sandboxes are only attached"),
  connect: ({ binding }) => {
    const spawner = ChildProcessSpawner.make(spawnIn(String(binding.sandbox)))
    return Effect.succeed({ spawner, overrides: { read: readWhole(spawner) } })
  },
  suspendForIdle: () => Effect.void,
  destroy: () => Effect.void,
})
