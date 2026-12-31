// One person's sessions on this host.

import type { OpenCode } from "@opencode/sdk/effect"
import { AbsolutePath, Location, Model, type Session, SessionMessage } from "@opencode/sdk/effect"
import { DateTime, Effect, Exit, Queue, Schedule, type Scope, Semaphore, Stream } from "effect"
import { rm } from "node:fs/promises"
import { homedir } from "node:os"
import { join } from "node:path"

import { type Changes, Starts } from "./changes"
import type { ChatGPT } from "./chatgpt"
import { PROVIDER as CLAUDE } from "./claude-context"
import type { ClaudePlans } from "./claude-plans"
import { Background, type Commands, isOfCommand, isQuiet, type Notice, QUIET, type Running, wakesFor } from "./commands"
import { type Connections, connectionOf, model, name } from "./connections"
import { type Entry, type Message, type Problem, type Question, type Settled, keepOpen, toEntry } from "./entries"
import type { Attached, Files, PromptFile } from "./files"
import type { Guidances } from "./guidance"
import { folderOf, idOf, isOurs, type Place, sandboxOf, sessionID, workspaceID } from "./ids"
import type { Interrupted } from "./interrupted"
import * as memory from "./memory"
import { Questions, type Reply, rootOf } from "./questions"
import { directoryOf, foldersOf } from "./helper"
import { endLeftovers, providerOf } from "./sandbox"
import type { Call, Shared } from "./shared"
import type { SharedModels } from "./shared-models"
import type { Titles } from "./titles"
import type { Counted, Portion, Usage } from "./usage"
import { type Writes, Writing } from "./writing"

export type Prompt = Place & {
  id: string
  text: string
  /** What another agent of its plan wrote, and the task of that. `text` has more around it. */
  message?: Message | null
  /** Missing until they are all in the sandbox. */
  files: PromptFile[] | null
  connection: string
  model: string
  /** Whether it uses the Claude plan from before people could have several, which has no ID here. */
  plan: boolean
  /** Whether the server has nothing of this session yet. */
  first: boolean
  /** What its owner calls the session already. Older servers don't say. */
  title?: string | null
  /** What a new session's agent is told about where it works. Older servers don't say. */
  told?: string | null
  /** Says what the sandbox can reach now, if its agent was told something else. Older servers don't. */
  network?: string | null
}

export type Stop = {
  /** Missing if it is already gone. */
  sandbox: string | null
  /** Prompts that may not have arrived. */
  prompts: string[]
  /** The number of the last entry that the server has. */
  after: number
}

export type Stopped = {
  /** Which of the prompts never arrived. */
  missing: string[]
  /** The number of the last entry, so that the server can wait for it. */
  last: number
}

export type Remove = {
  /** Missing if it is already gone. */
  sandbox: string | null
  folder: string | null
}

/** What the server has to know of a session that is newer than its backup. */
export type Known = {
  id: string
  /** Missing if nobody knows any more. */
  sandbox: string | null
  folder: string | null
  connection: string | null
  /** Whether it used the Claude plan without an ID. */
  plan: boolean
  model: string | null
  /** Both in milliseconds since 1970. */
  created: number
  updated: number
  working: boolean
}

export type Count = {
  counted: Counted
  /** The session is about to be deleted, so its work has to end first. */
  end: boolean
}

export type Line =
  | ({ session: string; n: number } & Entry)
  /** Texts that are still being written. Not kept. */
  | ({ session: string } & Writes)
  /** The server has everything up to now. */
  | { session: string; type: "synced" }
  /** The server knows this session, but it isn't here any more. */
  | { session: string; type: "lost" }
  /** OpenCode doesn't keep these, so they have no number. */
  | ({ session: string } & (Question | Settled))
  /** All that a session waits for. The server may still think there is more. */
  | { session: string; type: "asking"; ids: string[] }
  /** Whether subagents work, which they may do longer than the agent itself. */
  | { session: string; type: "helping"; helping: boolean }
  /** All that still run in the background, each time that this changes. */
  | ({ session: string } & Commands)
  /** This daemon started again while the agent worked, and ended that. */
  | { session: string; type: "restarted"; outOfMemory: boolean }
  /** An agent uses a tool that its owner shares from a device. */
  | ({ session: string } & Call)
  /** All of those that still wait. The server may have lost some, or still work on others. */
  | { type: "calling"; ids: string[] }
  /** The server should ask what this session used since. */
  | { session: string; type: "used" }
  /** The next prompt can come now, because this daemon has what it needs for that. */
  | { session: string; type: "copied" }

/** What says to agents how commands ended, by the ID of the command. */
type Unread = Map<string, { sessionID: Session.ID; notice: Notice }>

/** What the server already has of each session. */
export type Positions = Record<string, number>

/** The server reads no more than 4 MB of them. */
const MOST_KNOWN = 5000
/** How often stopping looks again for work that started in the meantime. */
const MOST_STOPS = 5
const LONGEST_WAIT = "2 seconds"
/** For commands that were left running. The server waits 20 seconds for all of it. */
const LONGEST_LEFTOVERS = "10 seconds"
/** Where OpenCode puts what is too long to show an agent, for a week. */
const LONG_OUTPUTS = join(homedir(), ".local/share/opencode/tool-output")

export class Sessions {
  /** Set while the server follows. */
  private follower: { follow: (id: string) => void; tell: (line: Line) => void } | undefined
  /** Subagents that work, and the session they belong to. */
  private readonly subagents = new Map<string, string>()
  private readonly questions: Questions
  private readonly starts: Starts
  private readonly writing: Writing
  private readonly background: Background
  /** Those that change right now. */
  private readonly locks = new Map<string, Semaphore.Semaphore>()
  /** In case a prompt for one is still on its way. */
  private readonly removed = new Set<string>()
  /** Prompts that the server took back while they may still have been on their way. */
  private readonly takenBack = new Set<string>()

  constructor(
    private readonly opencode: OpenCode.Interface,
    folder: string,
    private readonly guidances: Guidances,
    private readonly interrupted: Interrupted,
    private readonly connections: Connections,
    private readonly sharedModels: SharedModels,
    private readonly claude: ClaudePlans,
    private readonly chatgpt: ChatGPT,
    private readonly used: Usage,
    private readonly files: Files,
    private readonly shared: Shared,
    private readonly titles: Titles,
    private readonly redact: (text: string) => string,
    private readonly say: (message: string) => void,
  ) {
    this.starts = new Starts(folder)
    this.writing = new Writing(opencode, (session, writes) => this.follower?.tell({ session, ...writes }))
    this.questions = new Questions(opencode, (session, event) => this.follower?.tell({ session, ...event }), say)
    const tellCommands = (session: string, commands: Commands) => this.follower?.tell({ session, ...commands })
    this.background = new Background(opencode, redact, tellCommands, say)
    shared.start(opencode, (session, call) => {
      this.follower?.tell({ session, ...call })
      return this.follower !== undefined
    })
    interrupted.start({
      opencode,
      find: this.find,
      end: this.end,
      alone: this.alone,
      tell: (session) => this.follower?.tell({ session, type: "restarted", outOfMemory: memory.endedLast }),
      say,
    })
  }

  /** Has to run all the time, or nobody hears what agents ask. */
  watch = () =>
    Effect.all(
      [
        this.questions.watch(),
        this.watchSubagents(),
        this.background.watch(),
        this.writing.watch(),
        this.watchUsage(),
        this.watchTitles(),
      ],
      { concurrency: "unbounded", discard: true },
    )

  /** Runs one of these at a time for each session. */
  private alone = <A, E>(id: string, work: Effect.Effect<A, E>) => {
    const lock = this.locks.get(id) ?? Semaphore.makeUnsafe(1)
    this.locks.set(id, lock)
    return lock.withPermit(work)
  }

  private find = (sessionID: Session.ID) =>
    this.opencode.sessions.get({ sessionID }).pipe(
      Effect.map((info) => info as Session.Info | undefined),
      Effect.catchTag("Session.NotFoundError", () => Effect.succeed(undefined)),
    )

  /** Whether the agent has read this prompt, and it isn't just waiting. */
  private hasRead = (sessionID: Session.ID, prompt: string) =>
    this.opencode.sessions.message.get({ sessionID, messageID: SessionMessage.ID.make(prompt) }).pipe(
      Effect.as(true),
      Effect.catchTag("MessageNotFoundError", () => Effect.succeed(false)),
    )

  private watchSubagents = () =>
    Stream.runForEach(
      this.opencode.events.subscribe({
        types: [
          "session.execution.started",
          "session.execution.succeeded",
          "session.execution.failed",
          "session.execution.interrupted",
        ],
      }),
      (event) => {
        switch (event.type) {
          case "session.execution.started":
            return this.addSubagent(event.data.sessionID)
          case "session.execution.succeeded":
          case "session.execution.failed":
          case "session.execution.interrupted":
            return Effect.sync(() => {
              const root = this.subagents.get(event.data.sessionID)
              this.subagents.delete(event.data.sessionID)
              if (root) this.tellHelping(root)
            })
        }
        return Effect.void
      },
    )

  private watchUsage = () =>
    this.used.watch(this.opencode, (root) => this.follower?.tell({ session: idOf(root), type: "used" }))

  private watchTitles = () => this.titles.watch(this.opencode, (session) => this.removed.has(idOf(session)), this.say)

  private addSubagent = (sessionID: Session.ID) =>
    rootOf(this.opencode, sessionID).pipe(
      Effect.map((root) => {
        if (root === sessionID) return
        this.subagents.set(sessionID, root)
        this.tellHelping(root)
      }),
      // It was just deleted.
      Effect.ignore,
    )

  private tellHelping(root: string) {
    const helping = [...this.subagents.values()].includes(root)
    this.follower?.tell({ session: idOf(root), type: "helping", helping })
  }

  answer = (id: string, reply: Reply) => this.questions.answer(id, reply)

  /**
   * Does nothing if this prompt already arrived. It is "gone" if this host no longer has the
   * session, for example because its files were lost. If it is "later", the server has to
   * send it again. This never waits for that, because the server has other sessions too. With
   * "files", the server can put those of the prompt in the sandbox. Before that, they would
   * count as what the workspace started with.
   */
  prompt = (id: string, prompt: Prompt): Effect.Effect<"taken" | "gone" | "later" | "files", unknown> =>
    Effect.gen({ self: this }, function* () {
      if (yield* this.interrupted.hasToWait(id)) return "later"
      if (this.claude.isPending(prompt.plan ? undefined : prompt.connection)) return "later"
      if (this.chatgpt.isPending(prompt.connection)) return "later"
      // It may be meant for the daemon before this one, which had it. The server only gives it to
      // this one once it notices, and until then the agent would fail.
      const isPlan = prompt.plan || this.claude.has(prompt.connection) || this.chatgpt.has(prompt.connection)
      // If only the model is missing, its owner lost it, and the server's answer says so.
      const isShared = this.sharedModels.has(name(prompt.connection))
      if (!isPlan && !isShared && !this.connections.has(prompt.connection, prompt.model)) return "later"
      if (!(yield* this.find(sessionID(id)))) {
        if (!prompt.first) return "gone"
        if (!(yield* Effect.promise(() => this.starts.has(id)))) {
          // Right before, or the copy of a session that was just deleted would stay.
          if (this.removed.has(id)) return "gone"
          this.copy(id, prompt)
          return "later"
        }
      }
      if (!prompt.files) return this.removed.has(id) ? "gone" : "files"
      const done = () => this.follower?.tell({ session: id, type: "copied" })
      const attached = this.files.of({ ...prompt, files: prompt.files }, done)
      if (!attached) return "later"
      const take = Effect.suspend(() =>
        this.removed.has(id) ? Effect.succeed(false) : this.take(id, prompt, attached),
      )
      const taken = yield* this.alone(id, take)
      this.files.forget(prompt.id)
      return taken ? "taken" : "gone"
    })

  /** Copies the workspace of a new session, and says so once that is done. */
  private copy(id: string, { sandbox, folder }: Place) {
    const work = this.starts.record(id, { sandbox, folder })
    if (!work) return
    // There is nothing of this session here yet, so its owner can already stop it.
    this.follower?.tell({ session: id, type: "synced" })
    work.then(
      () => this.follower?.tell({ session: id, type: "copied" }),
      // The server sends the prompt again, and then this starts over.
      (error) => this.removed.has(id) || this.say(`can't copy a workspace: ${error}`),
    )
  }

  private take = (id: string, prompt: Prompt, { files, entries }: Attached) =>
    Effect.gen({ self: this }, function* () {
      const { sessions, workspace } = this.opencode
      const session = sessionID(id)
      const chosen = prompt.plan
        ? Model.Ref.make({ providerID: CLAUDE, id: Model.ID.make(prompt.model) })
        : model(prompt.connection, prompt.model)
      const found = yield* this.find(session)
      // The agent has read it already. If that was interrupted, this must not start it again.
      if (found && (yield* this.hasRead(session, prompt.id))) {
        this.follower?.follow(id)
        return true
      }
      if (!found) {
        const start = yield* Effect.promise(() => this.starts.at(id, prompt))
        yield* Effect.promise(() => this.guidances.record(prompt, start, prompt.told))
        // Another session may have done so before, and may be at work there. It notices nothing.
        const provider = providerOf(yield* Effect.promise(() => foldersOf(prompt.sandbox)))
        const attached = yield* workspace.attach({
          id: workspaceID(prompt.sandbox),
          provider,
          binding: { sandbox: prompt.sandbox },
        })
        const directory = AbsolutePath.make(yield* Effect.promise(() => directoryOf(prompt)))
        const location = Location.Ref.make({ directory, workspaceID: attached })
        // With a title, OpenCode doesn't ask the AI for one.
        const { title } = prompt
        yield* sessions.create({ id: session, location, model: chosen, ...(title && { title }) })
        // Creating it has the number 0 in its log, and the server only reads what comes after that. If it was restored
        // from a backup without this session, it knows the title from nowhere else.
        if (title) yield* sessions.update({ sessionID: session, title })
      } else {
        if (found.model?.id !== chosen.id || found.model.providerID !== chosen.providerID)
          yield* sessions.switchModel({ sessionID: session, model: chosen })
      }
      yield* this.background.sayEnded(session)
      // With an ID of its own, the agent hears of it once, also if the server sends this prompt again.
      if (prompt.network) {
        const said = SessionMessage.ID.make(`${prompt.id}_network`)
        yield* sessions.synthetic({ sessionID: session, id: said, text: prompt.network, metadata: QUIET, resume: false })
      }
      // Last, because a stop can come while all of this happens.
      if (this.takenBack.has(prompt.id)) return true
      this.interrupted.expectPrompt(id)
      yield* sessions.prompt({
        sessionID: session,
        id: SessionMessage.ID.make(prompt.id),
        text: prompt.text,
        files,
        // Agents never see this.
        ...((entries.length > 0 || prompt.message) && { metadata: { files: entries, message: prompt.message } }),
      })
      this.interrupted.gotPrompt(id)
      this.follower?.follow(id)
      return true
    })

  /**
   * Stops a session and deletes everything that this host has of it, except its sandbox.
   * Can be repeated if it was interrupted.
   */
  remove = (id: string, { sandbox, folder }: Remove) =>
    this.alone(
      id,
      Effect.gen({ self: this }, function* () {
        const { sessions, workspace } = this.opencode
        const root = sessionID(id)
        this.removed.add(id)
        const found = yield* this.find(root)
        const last = sandboxOf(found?.location.workspaceID) ?? sandbox
        if (found && last) yield* this.end(root, last)
        const tree = found ? yield* this.tree(root) : [root]
        if (found) yield* this.forgetOutputs(tree)
        yield* Effect.promise(() => this.starts.forget(id))
        if (last) yield* Effect.promise(() => this.guidances.forget({ sandbox: last, folder }))
        // Last, because it says what else there is.
        yield* Effect.promise(() => this.claude.forget(tree))
        this.used.forget(tree)
        if (found) yield* sessions.remove({ sessionID: root })
        // Other sessions use the rest of a sandbox that they share.
        if (last && !folder) yield* workspace.destroy({ workspaceID: workspaceID(last) })
      }),
    )

  /** OpenCode keeps these outside of the session, which only says where they are. */
  private forgetOutputs = (tree: Session.ID[]) =>
    Effect.gen({ self: this }, function* () {
      for (const sessionID of tree)
        yield* Stream.runForEach(this.opencode.experimental.session.log({ sessionID, follow: false }), (event) =>
          Effect.promise(async () => {
            if (!("data" in event)) return
            for (const [, name = ""] of JSON.stringify(event.data).matchAll(/\/tool-output\/(tool_\w+)/g))
              await rm(join(LONG_OUTPUTS, name), { force: true })
          }),
        )
    })

  /** All sessions here, for a server that was restored from an older backup. */
  all = () =>
    Effect.gen({ self: this }, function* () {
      const { sessions } = this.opencode
      const active = yield* sessions.active()
      const all: Known[] = []
      let page = yield* sessions.list({ parentID: null, limit: 200, order: "desc" })
      while (true) {
        for (const { id } of page.data) {
          if (!isOurs(id) || this.removed.has(idOf(id))) continue
          // The list doesn't say which sandbox it is in.
          const found = yield* this.find(id)
          if (!found) continue
          const { location, model, time } = found
          all.push({
            id: idOf(id),
            sandbox: sandboxOf(location.workspaceID) ?? null,
            folder: folderOf(location.directory),
            connection: (model && connectionOf(model.providerID)) ?? null,
            plan: model?.providerID === CLAUDE,
            model: model?.id ?? null,
            created: DateTime.toEpochMillis(time.created),
            updated: DateTime.toEpochMillis(time.updated),
            working:
              id in active || [...this.subagents.values()].includes(id) || this.background.isAwaited(idOf(id)),
          })
        }
        const cursor = page.cursor.next
        if (!cursor || all.length >= MOST_KNOWN) return all
        page = yield* sessions.list({ cursor, limit: 200 })
      }
    })

  changes = (id: string, place: Place): Promise<Changes> => this.starts.changes(id, place)

  /** What a session and its subagents used, after what the server has counted. */
  usage = (id: string, { counted, end }: Count): Effect.Effect<Portion, unknown> =>
    Effect.gen({ self: this }, function* () {
      const root = sessionID(id)
      if (end) {
        this.removed.add(id)
        if (yield* this.find(root)) yield* this.alone(id, this.end(root))
      }
      const tree = (yield* this.find(root)) ? yield* this.tree(root) : []
      return yield* this.used.read(this.opencode, tree, counted)
    })

  /** Ends what the agent does, and forgets prompts that it hasn't read. */
  stop = (id: string, { sandbox, prompts, after }: Stop) =>
    Effect.gen({ self: this }, function* () {
      const { sessions, experimental } = this.opencode
      const root = sessionID(id)
      for (const prompt of prompts) this.takenBack.add(prompt)
      if (!(yield* this.find(root))) return { missing: prompts, last: 0 } satisfies Stopped
      const waiting = new Set((yield* sessions.inbox.list({ sessionID: root })).map((item) => String(item.id)))
      const missing: string[] = []
      for (const prompt of prompts) {
        if (!waiting.has(prompt) && !(yield* this.hasRead(root, prompt))) missing.push(prompt)
      }
      yield* this.end(root, sandbox)
      this.interrupted.wasStopped(id)
      let last = 0
      yield* Stream.runForEach(
        experimental.session.log({ sessionID: root, after: after as never, follow: false }),
        (event) =>
          Effect.sync(() => {
            if ("durable" in event && toEntry(event, (text) => text)) last = event.durable.seq
          }),
      )
      return { missing, last } satisfies Stopped
    })

  /** Ends the work of an agent and its subagents, with everything they started. */
  private end = (root: Session.ID, sandbox?: string | null) =>
    Effect.gen({ self: this }, function* () {
      const { sessions, experimental } = this.opencode
      let tree: Session.ID[] = [root]
      const commands = new Map<string, Running>()
      const unread: Unread = new Map()
      const interrupt = (ids: Session.ID[]) =>
        Effect.gen(function* () {
          for (const sessionID of ids) yield* sessions.interrupt({ sessionID })
          const ends = ids.map((sessionID) => experimental.session.wait({ sessionID }))
          yield* Effect.all(ends, { concurrency: "unbounded", discard: true }).pipe(Effect.timeoutOption(LONGEST_WAIT))
        })
      // A subagent that ends tells the agent that started it, which would wake that up. So
      // take that back, and look again until nothing is left to stop.
      for (let round = 0; round < MOST_STOPS; round++) {
        tree = yield* this.tree(root)
        const jobs = yield* experimental.job.list({ sessionID: root, descendants: true, status: "running" })
        // Each time, because OpenCode may just have moved one to the background.
        for (const command of this.background.ownedBy(tree)) commands.set(command.id, command)
        const active = yield* sessions.active()
        const canceled = yield* this.cancelInbox(tree, unread)
        if (round > 0 && !canceled && !jobs.length && !tree.some((one) => one in active)) break
        for (const job of jobs) yield* experimental.job.cancel({ id: job.id, quiet: true })
        yield* interrupt(tree.slice(1).reverse())
        yield* this.cancelInbox(tree, unread)
        yield* interrupt([root])
        yield* Effect.sleep("200 millis")
      }
      // They still have to read these, but not now.
      for (const [id, { sessionID, notice }] of unread) this.background.keep(sessionID, id, notice)
      const canceled = [...commands.values()].filter(({ id }) => !unread.has(id))
      const readers = new Set([root, ...[...unread.values()].map(({ sessionID }) => sessionID)])
      const says = [...readers].map((reader) => this.background.sayEnded(reader, canceled, true))
      yield* Effect.all(says, { concurrency: "unbounded", discard: true })
      const own = sandbox ?? sandboxOf((yield* this.find(root))?.location.workspaceID)
      if (!own) return
      yield* Effect.tryPromise(() => endLeftovers(own, tree)).pipe(
        Effect.retry({ times: 2, schedule: Schedule.spaced("500 millis") }),
        // There is nothing left to end if the sandbox isn't running.
        Effect.catch((error) => Effect.sync(() => this.say(`can't end leftover commands: ${error.cause}`))),
        Effect.timeoutOption(LONGEST_LEFTOVERS),
      )
    })

  /** Returns how many items it had. Those that say how a command ended are added to `unread`. */
  private cancelInbox = (tree: Session.ID[], unread: Unread) =>
    Effect.gen({ self: this }, function* () {
      const { inbox } = this.opencode.sessions
      let count = 0
      for (const sessionID of tree)
        for (const item of yield* inbox.list({ sessionID })) {
          if (isQuiet(item)) continue
          count += 1
          const canceled = yield* Effect.exit(inbox.cancel({ sessionID, inboxID: item.id }))
          // Otherwise the agent has just read it.
          if (Exit.isSuccess(canceled) && isOfCommand(item))
            unread.set(String(item.payload.metadata?.shellID), { sessionID, notice: item.payload })
        }
      return count
    })

  /** A session and its subagents. */
  private tree = (sessionID: Session.ID): Effect.Effect<Session.ID[], unknown> =>
    Effect.gen({ self: this }, function* () {
      const children = yield* this.opencode.sessions.list({ parentID: sessionID, limit: 1000 })
      const below = yield* Effect.forEach(children.data, ({ id }) => this.tree(id))
      return [sessionID, ...below.flat()]
    })

  /** Everything after these positions, and then whatever happens. */
  follow = (after: Positions, send: (line: Line) => Effect.Effect<void>): Effect.Effect<void, unknown, Scope.Scope> =>
    Effect.gen({ self: this }, function* () {
      const { experimental } = this.opencode
      const told = yield* Queue.unbounded<Line>()
      const followed = new Set<string>()
      const started: string[] = []
      let wake = () => {}
      const follow = (id: string) => {
        if (followed.has(id)) return
        followed.add(id)
        started.push(id)
        wake()
      }
      const tell = (line: Line) => void Queue.offerUnsafe(told, line)
      const follower = { follow, tell }
      yield* Effect.acquireRelease(
        Effect.sync(() => {
          this.follower = follower
          // First, because all that come later are new.
          tell({ type: "calling", ids: this.shared.calls() })
          for (const session of Object.keys(after)) {
            const questions = this.questions.of(session)
            for (const event of [...this.questions.settledOf(session), ...questions]) tell({ session, ...event })
            tell({ session, type: "asking", ids: questions.map(({ id }) => id) })
            tell({ session, ...this.writing.of(session) })
            this.tellHelping(sessionID(session))
          }
        }),
        () => Effect.sync(() => this.follower === follower && (this.follower = undefined)),
      )

      const tells = Effect.forever(Effect.flatMap(Queue.take(told), send))
      const log = (id: string) => {
        let unsummed: Problem | undefined
        const open = new Set<string>()
        /** The commands that ended since the last turn. */
        let ended: string[] = []
        return Stream.runForEach(
          experimental.session.log({ sessionID: sessionID(id), after: after[id] as never, follow: true }),
          (event) => {
            if (event.type === "session.execution.started") unsummed = undefined
            const command = event.type === "session.inbox.enqueued" && wakesFor(event.data.item, this.redact)
            if (command) ended.push(command)
            if (event.type === "session.compaction.failed") unsummed = event.data.error
            if (event.type === "log.synced")
              // Only then can the server know whether the agent went on after a command.
              return Effect.suspend(() => send({ session: id, ...this.background.of(id) })).pipe(
                Effect.andThen(send({ session: id, type: "synced" })),
                // After the prompt that was interrupted, which would say that all is well.
                Effect.andThen(Effect.suspend(() => (this.interrupted.hasEnded(id) ? send({ session: id, type: "restarted", outOfMemory: memory.endedLast }) : Effect.void))),
              )
            keepOpen(open, event)
            const entry = "durable" in event && toEntry(event, this.redact, unsummed, open)
            if (!entry) return Effect.void
            const says = entry.type === "started" && ended.length ? { ...entry, after: ended } : entry
            // An agent at work reads of those that end meanwhile, so they don't wake it.
            if (entry.type === "started" || entry.type === "ended") ended = []
            return send({ session: id, n: event.durable.seq, ...says })
          },
        )
      }
      for (const id of Object.keys(after)) {
        if (yield* this.find(sessionID(id))) follow(id)
        else tell({ session: id, type: after[id] ? "lost" : "synced" })
      }
      const logs = Effect.gen(function* () {
        while (true) {
          for (const id of started.splice(0)) yield* Effect.forkScoped(log(id))
          yield* Effect.callback<void>((resume) => {
            if (started.length) return resume(Effect.void)
            wake = () => resume(Effect.void)
          })
        }
      })
      yield* Effect.all([logs, tells], { concurrency: "unbounded", discard: true })
    })
}
