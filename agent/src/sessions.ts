// One person's sessions on this host.

import type { OpenCode } from "@opencode/sdk/effect"
import { AbsolutePath, Location, Session, SessionMessage, Workspace } from "@opencode/sdk/effect"
import { Effect, type Scope, Stream } from "effect"

import { model } from "./connections"
import { type Entry, textID, toEntry } from "./entries"

export type Prompt = {
  id: string
  text: string
  sandbox: string
  connection: string
  model: string
  /** Whether the server has nothing of this session yet. */
  first: boolean
}

export type Line =
  | ({ session: string; n: number } & Entry)
  /** More of a text that is still being written. Not kept. */
  | { session: string; type: "more"; id: string; text: string }

/** What the server already has of each session. */
export type Positions = Record<string, number>

const PROVIDER = "sandbox"
const FOLDER = AbsolutePath.make("/workspace")

// The server's IDs, in the form that OpenCode expects.
const sessionID = (id: string) => Session.ID.make(`ses_${id}`)
const workspaceID = (sandbox: string) => Workspace.ID.make(`wrk_${sandbox}`)

export class Sessions {
  /** Set while the server follows. */
  private follower: ((id: string) => void) | undefined

  constructor(private readonly opencode: OpenCode.Interface) {}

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
      this.follower?.(id)
      return true
    })

  /** Everything after these positions, and then whatever happens. */
  follow = (after: Positions, send: (line: Line) => Effect.Effect<void>): Effect.Effect<void, unknown, Scope.Scope> =>
    Effect.gen({ self: this }, function* () {
      const { sessions, events, experimental } = this.opencode
      const followed = new Set<string>()
      const started: string[] = []
      let wake = () => {}
      const follower = (id: string) => {
        if (followed.has(id)) return
        followed.add(id)
        started.push(id)
        wake()
      }
      yield* Effect.acquireRelease(
        Effect.sync(() => (this.follower = follower)),
        () => Effect.sync(() => this.follower === follower && (this.follower = undefined)),
      )

      const live = Stream.runForEach(events.subscribe(), (event) => {
        if (event.type !== "session.text.delta" && event.type !== "session.reasoning.delta") return Effect.void
        const id = event.data.sessionID.slice("ses_".length)
        if (!followed.has(id)) return Effect.void
        const type = event.type === "session.text.delta" ? "text" : "thinking"
        return send({ session: id, type: "more", id: textID(type, event.data), text: event.data.delta })
      })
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
        if (exists) follower(id)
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
      yield* Effect.all([live, logs], { concurrency: "unbounded", discard: true })
    })
}
