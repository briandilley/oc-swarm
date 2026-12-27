// OpenCode goes on by itself with what an agent did when the daemon ended. Nobody can say
// how far that got, and doing it twice may do harm, so this ends it instead. The person
// decides what happens next.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import type { OpenCode, Session } from "@opencode/sdk/effect"
import { DateTime, Effect, Exit } from "effect"

import { idOf, sessionID } from "./ids"
import { rootOf } from "./questions"

/** What OpenCode adds to the conversation when it goes on. */
const NOTICE = "restart"
const ENDED =
  "You were interrupted here, and everything you had running was ended. " +
  "Don't go on with it by yourself. Do what the person asks next."

/** How long OpenCode may take to come to interrupted work, in milliseconds. */
const LONGEST_START = 30_000

/** What this needs of the sessions, by the IDs that the server gave them. */
type Work = {
  opencode: OpenCode.Interface
  find: (sessionID: Session.ID) => Effect.Effect<Session.Info | undefined, unknown>
  /** Ends what an agent and its subagents do. */
  end: (sessionID: Session.ID) => Effect.Effect<void, unknown>
  /** Runs one change at a time for each session. */
  alone: <A, E>(id: string, work: Effect.Effect<A, E>) => Effect.Effect<A, E>
  /** Hears which sessions got their work ended. */
  tell: (id: string) => void
  say: (message: string) => void
}

export class Interrupted {
  /**
   * Agents and subagents that started a turn since this daemon did. OpenCode says so for each
   * new turn, but never for one that it goes on with.
   */
  private readonly begun = new Set<string>()
  /** Sessions that got a prompt from this daemon. */
  private readonly given = new Set<string>()
  /** Those where work from before this daemon started ends right now, or has ended. */
  private readonly ending = new Set<string>()
  private readonly ended = new Set<string>()
  /** Those that this ended by itself, until they get another prompt. */
  private readonly restarted = new Set<string>()
  /** Since when a prompt waits for that. */
  private readonly waiting = new Map<string, number>()
  private readonly work = Promise.withResolvers<Work>()

  /** Until this is called, all interrupted agents wait. */
  start = (work: Work) => this.work.resolve(work)

  /** Call this right before a session gets a prompt, so that this doesn't end it. */
  expectPrompt = (id: string) => void this.given.add(id)

  /** Call this once it has the prompt. */
  gotPrompt = (id: string) => void this.restarted.delete(id)

  /** Call this once someone else ended everything in a session. */
  wasStopped = (id: string) => void this.ended.add(id)

  /** Whether this ended what a session did, and it got no prompt since. */
  hasEnded = (id: string) => this.restarted.has(id)

  /**
   * Whether a new prompt has to wait, because it would end along with interrupted work.
   *
   * OpenCode comes to that work some time after this daemon starts, and the plugin below has
   * it ended then. It doesn't say when it is done with that, and it may never come, for
   * example if it couldn't save how the work ended. So after a while this ends it without
   * OpenCode. If OpenCode still comes to it later, the plugin holds that turn too, because
   * only a turn that starts with a new prompt may go on.
   */
  hasToWait = (id: string) =>
    Effect.gen({ self: this }, function* () {
      const { opencode, find, say } = yield* Effect.promise(() => this.work.promise)
      if (this.given.has(id)) return false
      if (this.ending.has(id)) return true
      const session = sessionID(id)
      if (this.ended.has(id) || this.begun.has(session)) return false
      const active = yield* opencode.sessions.active()
      if (!(session in active) && !wasWorking(yield* find(session))) return false
      const since = this.waiting.get(id) ?? Date.now()
      this.waiting.set(id, since)
      if (Date.now() - since > LONGEST_START && !this.ending.has(id)) {
        say(`OpenCode didn't come to interrupted work in ${id}`)
        void Effect.runPromiseExit(this.endBefore(id)).then((exit) => {
          if (Exit.isFailure(exit)) say(`can't end interrupted work: ${exit.cause}`)
        })
      }
      return true
    })

  /** Ends everything in a session from before this daemon started, unless it got a new prompt. */
  private endBefore = (id: string) => {
    this.ending.add(id)
    return Effect.gen({ self: this }, function* () {
      const { alone, end, tell } = yield* Effect.promise(() => this.work.promise)
      const work = Effect.suspend(() => (this.given.has(id) ? Effect.void : end(sessionID(id))))
      yield* alone(id, work).pipe(
        Effect.ensuring(
          Effect.sync(() => {
            this.ending.delete(id)
            this.ended.add(id)
            if (this.given.has(id)) return
            this.restarted.add(id)
            tell(id)
          }),
        ),
      )
    })
  }

  /** Ends what an agent or its subagents did before this daemon started, for good. */
  private endInterrupted = (interrupted: Session.ID, { opencode, end, say }: Work) =>
    rootOf(opencode, interrupted).pipe(
      Effect.flatMap((root) => {
        const id = idOf(root)
        const isOver = opencode.sessions
          .active()
          .pipe(Effect.map((active) => !(interrupted in active) || this.begun.has(interrupted)))
        return Effect.gen({ self: this }, function* () {
          // Ending one of them ended the others as well.
          if (yield* isOver) return
          if (!this.given.has(id)) yield* this.endBefore(id)
          // Unless a new prompt came just before that.
          if (yield* isOver) return
          // There is a new prompt already, which has to stay. Then this only ends an old
          // subagent,
          if (interrupted !== root) return yield* end(interrupted)
          // or an old turn that OpenCode came to late. The prompt gets a turn of its own.
          yield* opencode.sessions.interrupt({ sessionID: interrupted, resume: true })
        })
      }),
      // It must not go on, whatever went wrong.
      Effect.catchCause((cause) => {
        say(`can't end interrupted work: ${cause}`)
        return opencode.sessions.interrupt({ sessionID: interrupted }).pipe(Effect.ignore)
      }),
    )

  readonly plugin: Plugin = {
    id: "swarm-interrupted",
    effect: (context) =>
      Effect.gen({ self: this }, function* () {
        // Comes before the agent reads waiting prompts or asks its AI service anything.
        yield* context.session.hook("experimental.step", ({ sessionID, first }) =>
          Effect.gen({ self: this }, function* () {
            if (first) this.begun.add(sessionID)
            if (this.begun.has(sessionID)) return
            const work = yield* Effect.promise(() => this.work.promise)
            void Effect.runPromiseExit(this.endInterrupted(sessionID, work))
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

/** Whether an agent was at work when the last daemon ended, and that hasn't ended since. */
function wasWorking(found: Session.Info | undefined) {
  if (!found?.time.busy) return false
  const { busy, idle } = found.time
  return !idle || DateTime.toEpochMillis(busy) > DateTime.toEpochMillis(idle)
}
