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

export class Titles {
  /** Sessions that this looks at right now, and whether something happened there since. */
  private readonly looking = new Map<string, boolean>()
  /** Those that it asks a title for right now. */
  private readonly asking = new Set<string>()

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
        if (!(yield* isMissing(opencode, sessionID))) return
        yield* Effect.sleep(SAVED_WITHIN)
        if (isRemoved(sessionID) || !(yield* isMissing(opencode, sessionID)) || !(yield* mayAsk(opencode, sessionID))) continue
        this.asking.add(sessionID)
        // Without a title, OpenCode makes one. This starts no turn.
        yield* opencode.sessions
          .update({ sessionID, title: "" })
          .pipe(Effect.ensuring(Effect.sync(() => this.asking.delete(sessionID))))
      } while (this.looking.get(sessionID))
    }).pipe(
      // It was just deleted.
      Effect.catchTag("Session.NotFoundError", () => Effect.void),
      Effect.ensuring(Effect.sync(() => this.looking.delete(sessionID))),
    )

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

/** Subagents get theirs from the agent that starts them. */
const isMissing = (opencode: OpenCode.Interface, sessionID: Session.ID) =>
  opencode.sessions.get({ sessionID }).pipe(Effect.map(({ title, parentID }) => !title && !parentID))

/**
 * Whether the last turn ended by itself, and a title was already asked for and answered. A session
 * that was stopped asks its service nothing more, and one that works again is not over.
 */
const mayAsk = (opencode: OpenCode.Interface, sessionID: Session.ID) =>
  Effect.gen(function* () {
    let isOver = false
    let titles = 0
    yield* Stream.runForEach(opencode.experimental.session.log({ sessionID, follow: false }), (event) =>
      Effect.sync(() => {
        if (event.type.startsWith("session.execution."))
          isOver = event.type === "session.execution.succeeded" || event.type === "session.execution.failed"
        // A prompt that waits starts the next turn, with which OpenCode asks by itself.
        if (event.type === "session.inbox.enqueued") isOver = false
        if (event.type === "session.usage.recorded" && event.data.source === "title") titles += 1
      }),
    )
    return isOver && titles > 0 && titles < MOST_TITLES
  })
