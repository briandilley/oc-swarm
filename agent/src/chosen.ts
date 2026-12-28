// A session and all subagents below it only use the AI connection that its owner chose. The
// daemon has those of all their sessions, and OpenCode lets agents choose any of its models
// for a subagent. That could cost money, or send the conversation to another service.

import type { Context, Plugin } from "@opencode/plugin/effect/plugin"
import { Session, Tool } from "@opencode/sdk/effect"
import { Effect } from "effect"

const REFUSED = "This session can only use its own AI connection."

/** What the owner of a session chose, also for subagents. Only their prompts change it. */
const chosen = (context: Context, sessionID: string) =>
  Effect.gen(function* () {
    let session = yield* context.session.get({ sessionID: Session.ID.make(sessionID) })
    while (session.parentID) session = yield* context.session.get({ sessionID: session.parentID })
    return session.model
  })

/** Fails unless a request uses what its session may use. Comes right before it gets a key or a login. */
export const checkConnection = (context: Context, sessionID: string | undefined, providerID: string) =>
  Effect.gen(function* () {
    const model = sessionID ? yield* chosen(context, sessionID).pipe(Effect.orElseSucceed(() => undefined)) : undefined
    if (model?.providerID !== providerID) return yield* Effect.fail(new Error(REFUSED))
  })

/** Has to stay the first plugin. Hooks run in that order, and one after it may send the request itself. */
export const onlyChosen: Plugin = {
  id: "swarm-only-chosen",
  effect: (context) =>
    context.session.hook("http.request", ({ sessionID, model }) =>
      checkConnection(context, sessionID, model.providerID).pipe(Effect.orDie),
    ),
}

/** The provider of a model that is written as OpenCode's tools want it. */
const providerOf = (model: string) => model.slice(0, Math.max(model.indexOf("/"), 0))

/** Tells agents early, so that they can go on. The check above is what counts. */
export const subagents: Plugin = {
  id: "swarm-subagents",
  effect: (context) =>
    context.tool.hook("execute.before", (event) =>
      Effect.gen(function* () {
        if (event.tool !== "subagent" || typeof event.input !== "object" || event.input === null) return
        const input = event.input as { model?: unknown; sessionID?: unknown }
        const own = yield* chosen(context, event.sessionID).pipe(Effect.orElseSucceed(() => undefined))
        if (!own) return yield* new Tool.Error({ message: REFUSED })
        if (input.model) {
          if (providerOf(String(input.model)) === own.providerID) return
          const message = `${REFUSED} Leave out "model", or choose one that starts with "${own.providerID}/".`
          return yield* new Tool.Error({ message })
        }
        if (typeof input.sessionID !== "string" || !input.sessionID) return
        // It would go on with its old model, although its owner has chosen another connection.
        const before = yield* context.session.get({ sessionID: Session.ID.make(input.sessionID) }).pipe(
          Effect.orElseSucceed(() => undefined),
        )
        if (before && before.model?.providerID !== own.providerID) event.input = { ...input, model: `${own.providerID}/${own.id}` }
      }),
    ),
}
