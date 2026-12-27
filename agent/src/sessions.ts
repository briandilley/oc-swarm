// One person's sessions on this host.

import type { OpenCode } from "@opencode/sdk/effect"
import { AbsolutePath, Location, Session, SessionMessage, Workspace } from "@opencode/sdk/effect"
import { DateTime, Effect, Exit, Queue, Schedule, type Scope, Semaphore, Stream } from "effect"
import { rm } from "node:fs/promises"
import { homedir } from "node:os"
import { join } from "node:path"

import { type Changes, Starts } from "./changes"
import { model } from "./connections"
import { type Entry, type Question, type Settled, toEntry } from "./entries"
import type { Guidances } from "./guidance"
import type { Interrupted } from "./interrupted"
import { Questions, type Reply, rootOf } from "./questions"
import { endLeftovers } from "./sandbox"
import { type Writes, Writing } from "./writing"

export type Prompt = {
  id: string
  text: string
  sandbox: string
  connection: string
  model: string
  /** Whether the server has nothing of this session yet. */
  first: boolean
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
  /** This daemon started again while the agent worked, and ended that. */
  | { session: string; type: "restarted" }
  /** This daemon knows how the workspace started, so the first prompt can come now. */
  | { session: string; type: "copied" }

/** What the server already has of each session. */
export type Positions = Record<string, number>

const PROVIDER = "sandbox"
const FOLDER = AbsolutePath.make("/workspace")
/** How often stopping looks again for work that started in the meantime. */
const MOST_STOPS = 5
const LONGEST_WAIT = "2 seconds"
/** How long OpenCode may take to come to interrupted work, in milliseconds. */
const LONGEST_START = 30_000
/** For commands that were left running. The server waits 20 seconds for all of it. */
const LONGEST_LEFTOVERS = "10 seconds"
/** Where OpenCode puts what is too long to show an agent, for a week. */
const LONG_OUTPUTS = join(homedir(), ".local/share/opencode/tool-output")

// The server's IDs, in the form that OpenCode expects.
const sessionID = (id: string) => Session.ID.make(`ses_${id}`)
const workspaceID = (sandbox: string) => Workspace.ID.make(`wrk_${sandbox}`)

export class Sessions {
  /** Set while the server follows. */
  private follower: { follow: (id: string) => void; tell: (line: Line) => void } | undefined
  /** Subagents that work, and the session they belong to. */
  private readonly helpers = new Map<string, string>()
  private readonly questions: Questions
  private readonly starts: Starts
  private readonly writing: Writing
  /** Those that change right now. */
  private readonly locks = new Map<string, Semaphore.Semaphore>()
  /** In case a prompt for one is still on its way. */
  private readonly removed = new Set<string>()
  /** Those that this daemon ended when it started, until they get another prompt. */
  private readonly restarted = new Set<string>()
  /** Those that got a prompt from this daemon. */
  private readonly given = new Set<string>()
  /** Those where work from before this daemon started ends right now, or has ended. */
  private readonly ending = new Set<string>()
  private readonly ended = new Set<string>()
  /** Since when a prompt waits for that. */
  private readonly waiting = new Map<string, number>()
  /** Prompts that the server took back while they may still have been on their way. */
  private readonly takenBack = new Set<string>()

  constructor(
    private readonly opencode: OpenCode.Interface,
    folder: string,
    private readonly guidances: Guidances,
    private readonly interrupted: Interrupted,
    private readonly redact: (text: string) => string,
    private readonly say: (message: string) => void,
  ) {
    this.starts = new Starts(folder)
    this.writing = new Writing(opencode, (session, writes) => this.follower?.tell({ session, ...writes }))
    this.questions = new Questions(opencode, (session, event) => this.follower?.tell({ session, ...event }), say)
    interrupted.endWith((sessionID) => void Effect.runPromiseExit(this.endInterrupted(sessionID)))
  }

  /** Ends what an agent or its subagents did before this daemon started, for good. */
  private endInterrupted = (sessionID: Session.ID) =>
    rootOf(this.opencode, sessionID).pipe(
      Effect.flatMap((root) => {
        const id = root.slice("ses_".length)
        const isOver = this.opencode.sessions
          .active()
          .pipe(Effect.map((active) => !(sessionID in active) || this.interrupted.hasBegun(sessionID)))
        return Effect.gen({ self: this }, function* () {
          // Ending one of them ended the others as well.
          if (yield* isOver) return
          if (!this.given.has(id)) yield* this.endBefore(id)
          // Unless a new prompt came just before that.
          if (yield* isOver) return
          // There is a new prompt already, which has to stay. Then this only ends an old helper,
          if (sessionID !== root) return yield* this.end(sessionID)
          // or an old turn that OpenCode came to late. The prompt gets a turn of its own.
          yield* this.opencode.sessions.interrupt({ sessionID, resume: true })
        })
      }),
      // It must not go on, whatever went wrong.
      Effect.catchCause((cause) => {
        this.say(`can't end interrupted work: ${cause}`)
        return this.opencode.sessions.interrupt({ sessionID }).pipe(Effect.ignore)
      }),
    )

  /** Ends everything in a session from before this daemon started, unless it got a new prompt. */
  private endBefore = (id: string) => {
    this.ending.add(id)
    const end = Effect.suspend(() => (this.given.has(id) ? Effect.void : this.end(sessionID(id))))
    return this.alone(id, end).pipe(
      Effect.ensuring(
        Effect.sync(() => {
          this.ending.delete(id)
          this.ended.add(id)
          if (this.given.has(id)) return
          this.restarted.add(id)
          this.follower?.tell({ session: id, type: "restarted" })
        }),
      ),
    )
  }

  /**
   * Whether a new prompt has to wait, because it would end along with interrupted work.
   *
   * OpenCode comes to that work some time after this daemon starts, and `Interrupted` ends it
   * then. It doesn't say when it is done with that, and it may never come, for example if it
   * couldn't save how the work ended. So after a while this ends it without OpenCode. If
   * OpenCode still comes to it later, `Interrupted` holds that turn too, because only a turn
   * that starts with a new prompt may go on.
   */
  private hasToWait = (id: string) =>
    Effect.gen({ self: this }, function* () {
      if (this.given.has(id)) return false
      if (this.ending.has(id)) return true
      const session = sessionID(id)
      if (this.ended.has(id) || this.interrupted.hasBegun(session)) return false
      const active = yield* this.opencode.sessions.active()
      if (!(session in active) && !this.wasWorking(yield* this.find(session))) return false
      const since = this.waiting.get(id) ?? Date.now()
      this.waiting.set(id, since)
      if (Date.now() - since > LONGEST_START && !this.ending.has(id)) {
        this.say(`OpenCode didn't come to interrupted work in ${id}`)
        void Effect.runPromiseExit(this.endBefore(id)).then((exit) => {
          if (Exit.isFailure(exit)) this.say(`can't end interrupted work: ${exit.cause}`)
        })
      }
      return true
    })

  /** Whether an agent was at work when the last daemon ended, and that hasn't ended since. */
  private wasWorking = (found: Session.Info | undefined) => {
    if (!found?.time.busy) return false
    const { busy, idle } = found.time
    return !idle || DateTime.toEpochMillis(busy) > DateTime.toEpochMillis(idle)
  }

  /** Has to run all the time, or nobody hears what agents ask. */
  watch = () =>
    Effect.all([this.questions.watch(), this.watchHelpers(), this.writing.watch()], {
      concurrency: "unbounded",
      discard: true,
    })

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

  private watchHelpers = () =>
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
            return this.addHelper(event.data.sessionID)
          case "session.execution.succeeded":
          case "session.execution.failed":
          case "session.execution.interrupted":
            return Effect.sync(() => {
              const root = this.helpers.get(event.data.sessionID)
              this.helpers.delete(event.data.sessionID)
              if (root) this.tellHelping(root)
            })
        }
        return Effect.void
      },
    )

  private addHelper = (sessionID: Session.ID) =>
    rootOf(this.opencode, sessionID).pipe(
      Effect.map((root) => {
        if (root === sessionID) return
        this.helpers.set(sessionID, root)
        this.tellHelping(root)
      }),
      // It was just deleted.
      Effect.ignore,
    )

  private tellHelping(root: string) {
    const helping = [...this.helpers.values()].includes(root)
    this.follower?.tell({ session: root.slice("ses_".length), type: "helping", helping })
  }

  answer = (id: string, reply: Reply) => this.questions.answer(id, reply)

  /**
   * Does nothing if this prompt already arrived. It is "gone" if this host no longer has the
   * session, for example because its files were lost. If it is "later", the server has to
   * send it again. This never waits for that, because the server has other sessions too.
   */
  prompt = (id: string, prompt: Prompt): Effect.Effect<"taken" | "gone" | "later", unknown> =>
    Effect.gen({ self: this }, function* () {
      if (yield* this.hasToWait(id)) return "later"
      if (!(yield* this.find(sessionID(id)))) {
        if (!prompt.first) return "gone"
        if (!(yield* Effect.promise(() => this.starts.has(id)))) {
          // Right before, or the copy of a session that was just deleted would stay.
          if (this.removed.has(id)) return "gone"
          this.copy(id, prompt.sandbox)
          return "later"
        }
      }
      const take = Effect.suspend(() => (this.removed.has(id) ? Effect.succeed(false) : this.take(id, prompt)))
      return (yield* this.alone(id, take)) ? "taken" : "gone"
    })

  /** Copies the workspace of a new session, and says so once that is done. */
  private copy(id: string, sandbox: string) {
    const work = this.starts.record(id, sandbox)
    if (!work) return
    // There is nothing of this session here yet, so its owner can already stop it.
    this.follower?.tell({ session: id, type: "synced" })
    work.then(
      () => this.follower?.tell({ session: id, type: "copied" }),
      // The server sends the prompt again, and then this starts over.
      (error) => this.removed.has(id) || this.say(`can't copy a workspace: ${error}`),
    )
  }

  private take = (id: string, prompt: Prompt) =>
    Effect.gen({ self: this }, function* () {
      const { sessions, workspace } = this.opencode
      const session = sessionID(id)
      const chosen = model(prompt.connection, prompt.model)
      const found = yield* this.find(session)
      // The agent has read it already. If that was interrupted, this must not start it again.
      if (found && (yield* this.hasRead(session, prompt.id))) {
        this.follower?.follow(id)
        return true
      }
      if (!found) {
        const start = yield* Effect.promise(() => this.starts.at(id))
        yield* Effect.promise(() => this.guidances.record(prompt.sandbox, start))
        const attached = yield* workspace.attach({
          id: workspaceID(prompt.sandbox),
          provider: PROVIDER,
          binding: { sandbox: prompt.sandbox },
        })
        const location = Location.Ref.make({ directory: FOLDER, workspaceID: attached })
        yield* sessions.create({ id: session, location, model: chosen })
      } else {
        if (found.model?.id !== chosen.id || found.model.providerID !== chosen.providerID)
          yield* sessions.switchModel({ sessionID: session, model: chosen })
      }
      if (this.takenBack.has(prompt.id)) return true
      this.given.add(id)
      yield* sessions.prompt({ sessionID: session, id: SessionMessage.ID.make(prompt.id), text: prompt.text })
      this.restarted.delete(id)
      this.follower?.follow(id)
      return true
    })

  /**
   * Stops a session and deletes everything that this host has of it, except its sandbox.
   * Can be repeated if it was interrupted.
   */
  remove = (id: string, { sandbox }: Remove) =>
    this.alone(
      id,
      Effect.gen({ self: this }, function* () {
        const { sessions, workspace } = this.opencode
        const root = sessionID(id)
        this.removed.add(id)
        const found = yield* this.find(root)
        // Each session has a sandbox of its own.
        const own = found?.location.workspaceID?.slice("wrk_".length) ?? sandbox
        if (found && own) yield* this.end(root, own)
        if (found) yield* this.forgetOutputs(root)
        yield* Effect.promise(() => this.starts.forget(id))
        if (own) yield* Effect.promise(() => this.guidances.forget(own))
        // Last, because it says what else there is.
        if (found) yield* sessions.remove({ sessionID: root })
        if (own) yield* workspace.destroy({ workspaceID: workspaceID(own) })
      }),
    )

  /** OpenCode keeps these outside of the session, which only says where they are. */
  private forgetOutputs = (root: Session.ID) =>
    Effect.gen({ self: this }, function* () {
      for (const sessionID of yield* this.tree(root))
        yield* Stream.runForEach(this.opencode.experimental.session.log({ sessionID, follow: false }), (event) =>
          Effect.promise(async () => {
            if (!("data" in event)) return
            for (const [, name = ""] of JSON.stringify(event.data).matchAll(/\/tool-output\/(tool_\w+)/g))
              await rm(join(LONG_OUTPUTS, name), { force: true })
          }),
        )
    })

  changes = (id: string, sandbox: string): Promise<Changes> => this.starts.changes(id, sandbox)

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
      this.ended.add(id)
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
      let tree: Session.ID[] = []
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
        const active = yield* sessions.active()
        const canceled = yield* this.cancelInbox(tree)
        if (round > 0 && !canceled && !jobs.length && !tree.some((one) => one in active)) break
        for (const job of jobs) yield* experimental.job.cancel({ id: job.id, quiet: true })
        yield* interrupt(tree.slice(1).reverse())
        yield* this.cancelInbox(tree)
        yield* interrupt([root])
        yield* Effect.sleep("200 millis")
      }
      const own = sandbox ?? (yield* this.find(root))?.location.workspaceID?.slice("wrk_".length)
      if (!own) return
      yield* Effect.tryPromise(() => endLeftovers(own, tree)).pipe(
        Effect.retry({ times: 2, schedule: Schedule.spaced("500 millis") }),
        // There is nothing left to end if the sandbox isn't running.
        Effect.catch((error) => Effect.sync(() => this.say(`can't end leftover commands: ${error.cause}`))),
        Effect.timeoutOption(LONGEST_LEFTOVERS),
      )
    })

  /** Returns how many items it had. */
  private cancelInbox = (tree: Session.ID[]) =>
    Effect.gen({ self: this }, function* () {
      const { inbox } = this.opencode.sessions
      let count = 0
      for (const sessionID of tree)
        for (const { id } of yield* inbox.list({ sessionID })) {
          count += 1
          yield* inbox.cancel({ sessionID, inboxID: id }).pipe(Effect.ignore)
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
      const log = (id: string) =>
        Stream.runForEach(
          experimental.session.log({ sessionID: sessionID(id), after: after[id] as never, follow: true }),
          (event) => {
            if (event.type === "log.synced")
              return send({ session: id, type: "synced" }).pipe(
                // After the prompt that was interrupted, which would say that all is well.
                Effect.andThen(Effect.suspend(() => (this.restarted.has(id) ? send({ session: id, type: "restarted" }) : Effect.void))),
              )
            const entry = "durable" in event && toEntry(event, this.redact)
            return entry ? send({ session: id, n: event.durable.seq, ...entry }) : Effect.void
          },
        )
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
