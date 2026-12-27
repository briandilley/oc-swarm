// OpenCode goes on by itself with what an agent did when the daemon ended. Nobody can say
// how far that got, and doing it twice may do harm, so this ends it instead. The person
// decides what happens next.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import type { Session } from "@opencode/sdk/effect"
import { Effect } from "effect"

/** What OpenCode adds to the conversation when it goes on. */
const NOTICE = "restart"
const ENDED =
  "You were interrupted here, and everything you had running was ended. " +
  "Don't go on with it by yourself. Do what the person asks next."

export class Interrupted {
  /**
   * Agents and subagents that started a turn since this daemon did. OpenCode says so for each
   * new turn, but never for one that it goes on with.
   */
  private readonly begun = new Set<string>()
  private readonly end = Promise.withResolvers<(sessionID: Session.ID) => void>()

  /** `end` has to interrupt the session. Until this is called, all of them wait. */
  endWith = (end: (sessionID: Session.ID) => void) => this.end.resolve(end)

  hasBegun = (sessionID: Session.ID) => this.begun.has(sessionID)

  readonly plugin: Plugin = {
    id: "swarm-interrupted",
    effect: (context) =>
      Effect.gen({ self: this }, function* () {
        // Comes before the agent reads waiting prompts or asks its AI service anything.
        yield* context.session.hook("experimental.step", ({ sessionID, first }) =>
          Effect.gen({ self: this }, function* () {
            if (first) this.begun.add(sessionID)
            if (this.begun.has(sessionID)) return
            const end = yield* Effect.promise(() => this.end.promise)
            end(sessionID)
            return yield* Effect.never
          }),
        )
        yield* context.session.hook("context", (event) =>
          Effect.sync(() => {
            event.messages = event.messages.map((message) =>
              message.role === "user" && message.metadata?.notice === NOTICE
                ? { ...message, content: [{ type: "text", text: ENDED }] }
                : message,
            )
          }),
        )
      }),
  }
}
