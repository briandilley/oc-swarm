// OpenCode asks for a title along with the first prompt. When the answer is there, it only saves it
// if nothing else happens in the session at that very moment, and drops it without a word otherwise
// (`TitleChanged` in its `session/title.ts`). It would only ask again with the next prompt, which
// may never come. So this has it ask again once the turn is over and nothing is in the way.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import type { OpenCode, Session } from "@opencode/sdk/effect"
import { Effect, Stream } from "effect"

/** OpenCode saves a title right after it counted it. */
const SAVED_WITHIN = "1 second"
/** For services that never give one. This counts those that OpenCode asked for itself too. */
const MOST_TITLES = 3

/** What the log of a session without a title says, up to the event with this number. */
type Seen = { number: number; isOver: boolean; titles: number }

export class Titles {
  /** Sessions that this looks at right now, and whether something happened there since. */
  private readonly looking = new Map<string, boolean>()
  /** Those that it asks a title for right now. */
  private readonly asking = new Set<string>()
  /** Reading a long log takes too long to do it again after each step of an agent. */
  private readonly seen = new Map<string, Seen>()

  /** Titles can come before or after the end of a turn, so this looks after both. */
  watch = (opencode: OpenCode.Interface, isRemoved: (session: Session.ID) => boolean, say: (message: string) => void) =>
    Effect.scoped(
      Stream.runForEach(
        opencode.events.subscribe({
          types: ["session.execution.succeeded", "session.execution.failed", "session.usage.updated"],
        }),
        (event) => {
          if (!("data" in event) || !("sessionID" in event.data)) return Effect.void
          const { sessionID } = event.data
          const isLooking = this.looking.has(sessionID)
          // Before the next event, or two of them would ask at the same time.
          this.looking.set(sessionID, isLooking)
          if (isLooking) return Effect.void
          return this.look(opencode, sessionID, isRemoved).pipe(
            Effect.catchCause((cause) => Effect.sync(() => say(`can't ask for a title again: ${cause}`))),
            Effect.forkScoped,
          )
        },
      ),
    )

  private look = (opencode: OpenCode.Interface, sessionID: Session.ID, isRemoved: (session: Session.ID) => boolean) =>
    Effect.gen({ self: this }, function* () {
      do {
        this.looking.set(sessionID, false)
        if (!(yield* this.isMissing(opencode, sessionID))) return
        yield* Effect.sleep(SAVED_WITHIN)
        if (isRemoved(sessionID)) return void this.seen.delete(sessionID)
        if (!(yield* this.isMissing(opencode, sessionID))) return
        if (!(yield* this.mayAsk(opencode, sessionID))) continue
        this.asking.add(sessionID)
        // Without a title, OpenCode makes one. This starts no turn.
        yield* opencode.sessions
          .update({ sessionID, title: "" })
          .pipe(Effect.ensuring(Effect.sync(() => this.asking.delete(sessionID))))
      } while (this.looking.get(sessionID))
    }).pipe(
      // It was just deleted.
      Effect.catchTag("Session.NotFoundError", () => Effect.sync(() => void this.seen.delete(sessionID))),
      Effect.ensuring(Effect.sync(() => this.looking.delete(sessionID))),
    )

  /** Subagents get theirs from the agent that starts them. */
  private isMissing = (opencode: OpenCode.Interface, sessionID: Session.ID) =>
    opencode.sessions.get({ sessionID }).pipe(
      Effect.map(({ title, parentID }) => {
        const missing = !title && !parentID
        if (!missing) this.seen.delete(sessionID)
        return missing
      }),
    )

  /**
   * Whether the last turn ended by itself, and a title was already asked for and answered. A session
   * that was stopped asks its service nothing more, and one that works again is not over.
   */
  private mayAsk = (opencode: OpenCode.Interface, sessionID: Session.ID) =>
    Effect.gen({ self: this }, function* () {
      const seen = this.seen.get(sessionID) ?? { number: 0, isOver: false, titles: 0 }
      this.seen.set(sessionID, seen)
      const news = opencode.experimental.session.log({ sessionID, after: seen.number as never, follow: false })
      yield* Stream.runForEach(news, (event) =>
        Effect.sync(() => {
          if (!("durable" in event)) return
          if (event.type.startsWith("session.execution."))
            seen.isOver = event.type === "session.execution.succeeded" || event.type === "session.execution.failed"
          // A prompt that waits starts the next turn, with which OpenCode asks by itself.
          if (event.type === "session.inbox.enqueued") seen.isOver = false
          if (event.type === "session.usage.recorded" && event.data.source === "title") seen.titles += 1
          seen.number = event.durable.seq
        }),
      )
      return seen.isOver && seen.titles > 0 && seen.titles < MOST_TITLES
    })

  readonly plugin: Plugin = {
    id: "swarm-titles",
    effect: ({ session }) =>
      // If a title came in the last moment, OpenCode would replace it with another one. With the same
      // one as an answer, it asks nobody and changes nothing.
      session.hook("title", (event) =>
        Effect.gen({ self: this }, function* () {
          if (!this.asking.has(event.sessionID)) return
          const { title } = yield* session.get({ sessionID: event.sessionID })
          if (title) event.result = title
        }).pipe(Effect.orDie),
      ),
  }
}
