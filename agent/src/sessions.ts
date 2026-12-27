// One person's sessions on this host.

import type { OpenCode } from "@opencode/sdk/effect"
import { AbsolutePath, Location, Session, SessionMessage, Workspace } from "@opencode/sdk/effect"
import { Effect, Queue, Schedule, type Scope, Stream } from "effect"

import { type Changes, Starts } from "./changes"
import { model } from "./connections"
import { type Entry, type Question, type Settled, textID, toEntry } from "./entries"
import type { Guidances } from "./guidance"
import { Questions, type Reply, rootOf } from "./questions"
import { endLeftovers } from "./sandbox"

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
  sandbox: string
  /** Prompts that may not have arrived. */
  prompts: string[]
}

export type Line =
  | ({ session: string; n: number } & Entry)
  /** More of a text that is still being written. Not kept. */
  | { session: string; type: "more"; id: string; text: string }
  /** OpenCode doesn't keep these, so they have no number. */
  | ({ session: string } & (Question | Settled))
  /** All that a session waits for. The server may still think there is more. */
  | { session: string; type: "asking"; ids: string[] }
  /** Whether subagents work, which they may do longer than the agent itself. */
  | { session: string; type: "helping"; helping: boolean }

/** What the server already has of each session. */
export type Positions = Record<string, number>

const PROVIDER = "sandbox"
const FOLDER = AbsolutePath.make("/workspace")
/** How often stopping looks again for work that started in the meantime. */
const MOST_STOPS = 5
const LONGEST_WAIT = "2 seconds"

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

  constructor(
    private readonly opencode: OpenCode.Interface,
    folder: string,
    private readonly guidances: Guidances,
    private readonly say: (message: string) => void,
  ) {
    this.starts = new Starts(folder)
    this.questions = new Questions(opencode, (session, event) => this.follower?.tell({ session, ...event }), say)
  }

  /** Has to run all the time, or nobody hears what agents ask. */
  watch = () => Effect.all([this.questions.watch(), this.watchHelpers()], { concurrency: "unbounded", discard: true })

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
   * Does nothing if this prompt already arrived. Returns false if this host no longer
   * has the session, for example because its files were lost.
   */
  prompt = (id: string, prompt: Prompt) =>
    Effect.gen({ self: this }, function* () {
      const { sessions, workspace } = this.opencode
      const session = sessionID(id)
      const chosen = model(prompt.connection, prompt.model)
      const found = yield* sessions.get({ sessionID: session }).pipe(
        Effect.map((info) => info as Session.Info | undefined),
        Effect.catchTag("Session.NotFoundError", () => Effect.succeed(undefined)),
      )
      if (!found) {
        if (!prompt.first) return false
        yield* Effect.promise(() => this.starts.record(id, prompt.sandbox))
        const start = yield* Effect.promise(() => this.starts.at(id))
        yield* Effect.promise(() => this.guidances.record(prompt.sandbox, start))
        const attached = yield* workspace.attach({
          id: workspaceID(prompt.sandbox),
          provider: PROVIDER,
          binding: { sandbox: prompt.sandbox },
        })
        const location = Location.Ref.make({ directory: FOLDER, workspaceID: attached })
        yield* sessions.create({ id: session, location, model: chosen })
      } else if (found.model?.id !== chosen.id || found.model.providerID !== chosen.providerID) {
        yield* sessions.switchModel({ sessionID: session, model: chosen })
      }
      yield* sessions.prompt({ sessionID: session, id: SessionMessage.ID.make(prompt.id), text: prompt.text })
      this.follower?.follow(id)
      return true
    })

  changes = (id: string, sandbox: string): Promise<Changes> => this.starts.changes(id, sandbox)

  /**
   * Ends what the agent does, with everything it started, and forgets prompts that it
   * hasn't read. Returns which of the given prompts never arrived.
   */
  stop = (id: string, { sandbox, prompts }: Stop) =>
    Effect.gen({ self: this }, function* () {
      const { sessions, experimental } = this.opencode
      const root = sessionID(id)
      const exists = yield* sessions.get({ sessionID: root }).pipe(
        Effect.as(true),
        Effect.catchTag("Session.NotFoundError", () => Effect.succeed(false)),
      )
      if (!exists) return prompts
      const waiting = new Set((yield* sessions.inbox.list({ sessionID: root })).map((item) => String(item.id)))
      const missing: string[] = []
      for (const prompt of prompts) {
        const arrived = sessions.message.get({ sessionID: root, messageID: SessionMessage.ID.make(prompt) }).pipe(
          Effect.as(true),
          Effect.catchTag("MessageNotFoundError", () => Effect.succeed(false)),
        )
        if (!waiting.has(prompt) && !(yield* arrived)) missing.push(prompt)
      }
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
      yield* Effect.tryPromise(() => endLeftovers(sandbox, tree)).pipe(
        Effect.retry({ times: 2, schedule: Schedule.spaced("500 millis") }),
        // There is nothing left to end if the sandbox isn't running.
        Effect.catch((error) => Effect.sync(() => this.say(`can't end leftover commands: ${error.cause}`))),
      )
      return missing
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
      const { sessions, events, experimental } = this.opencode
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
            this.tellHelping(sessionID(session))
          }
        }),
        () => Effect.sync(() => this.follower === follower && (this.follower = undefined)),
      )

      const live = Stream.runForEach(events.subscribe(), (event) => {
        if (event.type !== "session.text.delta" && event.type !== "session.reasoning.delta") return Effect.void
        const id = event.data.sessionID.slice("ses_".length)
        if (!followed.has(id)) return Effect.void
        const type = event.type === "session.text.delta" ? "text" : "thinking"
        return send({ session: id, type: "more", id: textID(type, event.data), text: event.data.delta })
      })
      const tells = Effect.forever(Effect.flatMap(Queue.take(told), send))
      const log = (id: string) =>
        Stream.runForEach(
          experimental.session.log({ sessionID: sessionID(id), after: after[id] as never, follow: true }),
          (event) => {
            const entry = "durable" in event && toEntry(event)
            return entry ? send({ session: id, n: event.durable.seq, ...entry }) : Effect.void
          },
        )
      for (const id of Object.keys(after)) {
        const exists = yield* sessions.get({ sessionID: sessionID(id) }).pipe(
          Effect.as(true),
          Effect.catchTag("Session.NotFoundError", () => Effect.succeed(false)),
        )
        if (exists) follow(id)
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
      yield* Effect.all([live, logs, tells], { concurrency: "unbounded", discard: true })
    })
}
