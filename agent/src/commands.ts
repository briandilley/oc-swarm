// Commands that agents left in the background. OpenCode wakes an agent once one ends, but only if
// this daemon and the sandbox still run then. So the server hears about all of them.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import type { OpenCode, Session } from "@opencode/sdk/effect"
import { DateTime, Effect, Exit, Stream } from "effect"
import { randomUUID } from "node:crypto"

import { idOf } from "./ids"
import * as memory from "./memory"
import { rootOf } from "./questions"

export type Command = {
  id: string
  /** Only the beginning, for people to recognize it. */
  command: string
  /** Whether the agent wanted it there, such as a server. Otherwise it only took too long. */
  onPurpose: boolean
}

/** All of a session and its subagents, the oldest first. */
export type Commands = {
  type: "commands"
  commands: Command[]
  /** This run of the daemon. Those from before ended with the one before it. */
  daemon: string
  /** Whether that one ended because its memory ran out. */
  outOfMemory: boolean
}

export type Running = Command & {
  /** The server's session that it belongs to. */
  session: string
  /** Who started it: the agent of that session, or a subagent. */
  owner: Session.ID
  /** As the agent wrote it. */
  whole: string
}

/** Says to an agent how a command ended. */
export type Notice = {
  text: string
  description?: string | undefined
  metadata?: Readonly<Record<string, unknown>> | undefined
}

/** What an agent was told that still runs, by the ID of the command. */
type Believed = Map<string, { whole: string; at: number }>

const LONGEST_COMMAND = 200
/** How long an agent's prompt or stop waits for this, in milliseconds. */
const LONGEST_SAID = 3000
/** Nobody reads more, and the server saves each of them. */
const MOST_TOLD = 100
/** How many to remember. */
const MOST_ENDED = 1000
const STARTED = performance.timeOrigin
const DAEMON = randomUUID()

/** "restarted" is for those that ended with an earlier daemon. */
type How = "completed" | "error" | "cancelled" | "restarted"
/** OpenCode's own. */
const WORDS: Record<How, string> = {
  completed: "Command completed",
  error: "Command failed",
  cancelled: "Command cancelled",
  restarted: "Command cancelled because the server restarted",
}
/** Marks what waits for the next prompt, and wakes nobody. */
export const QUIET = { waits: true }

/** How OpenCode ends the report of a subagent that left commands running. */
const STILL_RUNNING = "\n\nBackground work still running:\n"
const ONE_RUNNING = /^- shell \((sh_\w+)(?:, in ses_\w+)?\): (.*)$/

export class Background {
  /** In the order in which they went there. */
  private readonly running = new Map<string, Running>()
  /** Those that agents want in the background, from their start on. */
  private readonly wanted = new Set<string>()
  /** How the last ones ended that this daemon saw. */
  private readonly ended = new Map<string, "completed" | "error" | "cancelled">()
  /** What agents still have to hear, by the ID of the command. */
  private readonly untold = new Map<Session.ID, Map<string, Notice>>()

  constructor(
    private readonly opencode: OpenCode.Interface,
    private readonly redact: (text: string) => string,
    private readonly tell: (session: string, commands: Commands) => void,
    private readonly log: (message: string) => void,
  ) {}

  of = (session: string): Commands => {
    const all = [...this.running.values()].filter((one) => one.session === session)
    // Those that an agent waits for matter more.
    const told = [...all.filter((one) => !one.onPurpose), ...all.filter((one) => one.onPurpose)].slice(0, MOST_TOLD)
    const commands = told.map(({ id, command, onPurpose }) => ({ id, command, onPurpose }))
    return { type: "commands", commands, daemon: DAEMON, outOfMemory: memory.endedLast }
  }

  /** Whether an agent waits for one, and goes on by itself after that. */
  isAwaited = (session: string) =>
    [...this.running.values()].some((one) => one.session === session && !one.onPurpose)

  watch = () =>
    Stream.runForEach(
      this.opencode.events.subscribe({ types: ["shell.created", "shell.exited", "experimental.job.updated"] }),
      (event) => {
        switch (event.type) {
          case "shell.created":
            // Only this event says so.
            if (event.data.info.metadata.background === true) this.wanted.add(event.data.info.id)
            return Effect.void
          case "shell.exited":
            this.wanted.delete(event.data.id)
            return Effect.void
          case "experimental.job.updated": {
            const { info } = event.data
            if (info.kind !== "shell") return Effect.void
            if (info.status === "running") return this.add(info.id, info.sessionID, info.command)
            const ended = this.running.get(info.id)
            if (!ended) return Effect.void
            this.running.delete(info.id)
            this.ended.set(info.id, info.status)
            if (this.ended.size > MOST_ENDED) this.ended.delete([...this.ended.keys()][0] ?? "")
            this.tell(ended.session, this.of(ended.session))
            return Effect.void
          }
        }
        return Effect.void
      },
    )

  private add = (id: string, owner: Session.ID, whole: string) =>
    rootOf(this.opencode, owner).pipe(
      Effect.map((root) => {
        const session = idOf(root)
        const command = shortened(whole, this.redact)
        this.running.set(id, { id, command, onPurpose: this.wanted.has(id), session, owner, whole })
        this.tell(session, this.of(session))
      }),
      // It was just deleted.
      Effect.ignore,
    )

  /** What runs there now for these agents. Get it before you end them, for `sayEnded`. */
  ownedBy = (tree: Session.ID[]) => [...this.running.values()].filter(({ owner }) => tree.includes(owner))

  /** Something that OpenCode said about a command, but that its agent hasn't read yet. */
  keep = (sessionID: Session.ID, id: string, notice: Notice) => {
    const kept = this.untold.get(sessionID) ?? new Map<string, Notice>()
    const { text, metadata } = isLost(notice.metadata)
      ? { text: asCancelled(notice.text), metadata: { ...notice.metadata, state: "cancelled" } }
      : notice
    this.untold.set(sessionID, kept.set(id, { ...notice, text, metadata: { ...metadata, ...QUIET } }))
  }

  /**
   * Has an agent hear of commands that it believes to run, and that ended without a word from OpenCode.
   * That only tells an agent about its own commands, and not if someone else ended them. The agent
   * reads this right before its next prompt.
   *
   * `canceled` are those that someone just ended along with all agents of this session. Without them,
   * a subagent may still be about to say how its command ended, so this leaves that to it.
   *
   * No prompt and no stop may fail or wait because of this. What couldn't be said stays for the next
   * time, as long as this daemon runs.
   */
  sayEnded = (root: Session.ID, canceled: Running[] = [], isStopped = false) =>
    Effect.suspend(() => {
      for (const { id, owner, whole } of canceled) if (owner === root) this.keepEnded(root, id, whole, "cancelled")
      return atMost(LONGEST_SAID, this.sayAll(root, canceled, isStopped), this.log)
    })

  private sayAll = (root: Session.ID, canceled: Running[], isStopped: boolean) =>
    Effect.gen({ self: this }, function* () {
      const isCanceled = (id: string) => canceled.some((one) => one.id === id)
      const { believed, told } = yield* this.conversation(root)
      for (const [id, { whole, at }] of believed) {
        if (this.running.has(id) && !isCanceled(id)) continue
        const how = isCanceled(id) ? "cancelled" : (this.ended.get(id) ?? (at < STARTED ? "restarted" : undefined))
        if (how && (isStopped || how === "cancelled" || how === "restarted")) this.keepEnded(root, id, whole, how)
      }
      const kept = this.untold.get(root)
      for (const [id, notice] of kept ?? []) {
        if (!told.has(id)) yield* this.opencode.sessions.synthetic({ ...notice, sessionID: root, resume: false })
        kept?.delete(id)
      }
      if (!kept?.size) this.untold.delete(root)
    })

  /** In the same form as OpenCode, so that models read only one. Neither wakes the agent nor counts as use. */
  private keepEnded(root: Session.ID, id: string, command: string, how: How) {
    const state = how === "restarted" ? "cancelled" : how
    this.keep(root, id, {
      text: `<background-result kind="shell" id="${id}" state="${state}" command="${command}">\n${WORDS[how]}\n</background-result>`,
      description: command,
      metadata: { source: "shell", shellID: id, jobID: id, state },
    })
  }

  /**
   * What an agent believes to run, because the last report of a subagent said so and it heard of no end
   * since. And of which commands it was told how they ended, or will be with its next prompt.
   */
  private conversation = (sessionID: Session.ID) =>
    Effect.gen({ self: this }, function* () {
      const reports = new Map<string, Believed>()
      const told = new Set<unknown>()
      let page = yield* this.opencode.message.list({ sessionID, type: "synthetic", limit: 200, order: "asc" })
      while (true) {
        for (const message of page.data) {
          if (message.type !== "synthetic") continue
          const { source, childID, shellID } = message.metadata ?? {}
          if (source === "shell") told.add(shellID)
          if (source === "subagent")
            reports.set(String(childID), stillRunning(message.text, DateTime.toEpochMillis(message.time.created)))
        }
        const cursor = page.cursor.next
        if (!cursor) break
        page = yield* this.opencode.message.list({ sessionID, cursor, limit: 200 })
      }
      // It reads these next.
      for (const item of yield* this.opencode.sessions.inbox.list({ sessionID }))
        if (isOfCommand(item)) told.add(item.payload.metadata?.shellID)
      const believed: Believed = new Map([...reports.values()].flatMap((report) => [...report]))
      for (const id of told) believed.delete(String(id))
      return { believed, told }
    })
}

/**
 * Whether OpenCode lost a command, such as one whose sandbox went away before anyone heard of the stop.
 * It calls that completed as well, but without an exit code. The command doesn't go on: the helper ends
 * each one whose connection closes.
 */
const isLost = ({ source, state, exit, signal }: Readonly<Record<string, unknown>> = {}) =>
  source === "shell" && state === "completed" && exit === undefined && signal === undefined

/** Keeps what the command printed until then. */
const asCancelled = (text: string) =>
  text
    .replace(/^(<background-result kind="shell" id="[^"]*" state=)"completed"/, '$1"cancelled"')
    .replace(/(\n\nCommand was killed[^\n]*)?\n<\/background-result>$/, `\n\n${WORDS.cancelled}\n</background-result>`)

/** Corrects what already woke an agent, each time before a model reads it. */
export const lostCommands: Plugin = {
  id: "swarm-lost-commands",
  effect: (context) =>
    Effect.gen(function* () {
      for (const kind of ["context", "compaction"] as const)
        yield* context.session.hook(kind, (event) =>
          Effect.sync(() => {
            event.messages = event.messages.map((message) =>
              message.role === "user" && isLost(message.metadata)
                ? {
                    ...message,
                    content: message.content.map((part) =>
                      part.type === "text" ? { ...part, text: asCancelled(part.text) } : part,
                    ),
                  }
                : message,
            )
          }),
        )
    }),
}

/**
 * Goes on after this time, whatever happens. OpenCode doesn't let others interrupt what it does here, and
 * a limit of time alone would wait for that. So this goes on by itself.
 */
export const atMost = (milliseconds: number, work: Effect.Effect<unknown, unknown>, log: (message: string) => void) =>
  Effect.callback<void>((resume) => {
    const over = (problem?: unknown) => {
      clearTimeout(timer)
      if (problem !== undefined) log(`can't say how a command ended: ${problem}`)
      resume(Effect.void)
    }
    const timer = setTimeout(over, milliseconds, "it takes too long")
    void Effect.runPromiseExit(work).then((exit) => over(Exit.isFailure(exit) ? exit.cause : undefined))
  })

/** Cutting it first could leave a part of a key, which nothing recognizes any more. */
const shortened = (whole: string, redact: (text: string) => string) => redact(whole).slice(0, LONGEST_COMMAND)

/** The command of something that wakes an agent because that ended. */
export function wakesFor(item: { type: string }, redact: (text: string) => string) {
  if (!isOfCommand(item) || isQuiet(item)) return undefined
  const { description } = (item as { payload?: Partial<Notice> }).payload ?? {}
  return description ? shortened(description, redact) : undefined
}

/** Whether something that waits for an agent says how a command ended. */
export const isOfCommand = <T extends { type: string }>(item: T): item is Extract<T, { type: "synthetic" }> =>
  item.type === "synthetic" && metadataOf(item)?.source === "shell"

/** Whether it waits for the next prompt without waking anyone, so it can stay when an agent has to stop. */
export const isQuiet = (item: { type: string }) => item.type === "synthetic" && metadataOf(item)?.waits === true

const metadataOf = (item: object) => (item as { payload?: { metadata?: Record<string, unknown> } }).payload?.metadata

/** Only what OpenCode itself added at the end, because the subagent may write the same. */
export function stillRunning(report: string, at: number): Believed {
  const start = report.lastIndexOf(STILL_RUNNING)
  if (start < 0) return new Map()
  const lines = report.slice(start + STILL_RUNNING.length).split("\n")
  return new Map(
    lines.flatMap((line) => {
      const [, id, whole] = ONE_RUNNING.exec(line) ?? []
      return id && whole !== undefined ? [[id, { whole, at }] as const] : []
    }),
  )
}
