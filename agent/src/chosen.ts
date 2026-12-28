// A session and all subagents below it only use the AI connection that its owner chose. The
// daemon has those of all their sessions, and OpenCode lets agents choose any of its models
// for a subagent. That could cost money, or send the conversation to another service.

import type { Context, Plugin } from "@opencode/plugin/effect/plugin"
import { Session, Tool } from "@opencode/sdk/effect"
import { Effect } from "effect"

import type { SharedModels } from "./shared-models"

const REFUSED = "This session can only use its own AI connection."
/** All shared models are one connection, and other sessions may have chosen others of them. */
const REFUSED_MODEL = "This session can only use its own shared model."

/** The session that the server knows, also for subagents. */
export const rootOf = (context: Context, sessionID: string) =>
  Effect.gen(function* () {
    let session = yield* context.session.get({ sessionID: Session.ID.make(sessionID) })
    while (session.parentID) session = yield* context.session.get({ sessionID: session.parentID })
    return session
  })

/** What the owner of a session chose. Only their prompts change it. */
const chosen = (context: Context, sessionID: string) => Effect.map(rootOf(context, sessionID), ({ model }) => model)

/** Fails unless a request uses what its session may use. Comes right before it gets a key or a login. */
export const checkConnection = (context: Context, sessionID: string | undefined, providerID: string, only?: string) =>
  Effect.gen(function* () {
    const model = sessionID ? yield* chosen(context, sessionID).pipe(Effect.orElseSucceed(() => undefined)) : undefined
    if (model?.providerID !== providerID) return yield* Effect.fail(new Error(REFUSED))
    if (only && model.id !== only) return yield* Effect.fail(new Error(REFUSED_MODEL))
  })

/** Has to stay the first plugin. Hooks run in that order, and one after it may send the request itself. */
export const onlyChosen = (shared: SharedModels): Plugin => ({
  id: "swarm-only-chosen",
  effect: (context) =>
    context.session.hook("http.request", ({ sessionID, model }) =>
      checkConnection(context, sessionID, model.providerID, shared.has(model.providerID) ? model.id : undefined).pipe(
        Effect.orDie,
      ),
    ),
})

/** The provider of a model that is written as OpenCode's tools want it. */
const providerOf = (model: string) => model.slice(0, Math.max(model.indexOf("/"), 0))

/** Tells agents early, so that they can go on. The check above is what counts. */
export const subagents = (shared: SharedModels): Plugin => ({
  id: "swarm-subagents",
  effect: (context) =>
    context.tool.hook("execute.before", (event) =>
      Effect.gen(function* () {
        if (event.tool !== "subagent" || typeof event.input !== "object" || event.input === null) return
        const input = event.input as { model?: unknown; sessionID?: unknown }
        const own = yield* chosen(context, event.sessionID).pipe(Effect.orElseSucceed(() => undefined))
        if (!own) return yield* new Tool.Error({ message: REFUSED })
        if (input.model) {
          const named = `${own.providerID}/${own.id}`
          if (shared.has(own.providerID)) {
            if (input.model === named) return
            return yield* new Tool.Error({ message: `${REFUSED_MODEL} Leave out "model".` })
          }
          if (providerOf(String(input.model)) === own.providerID) return
          const message = `${REFUSED} Leave out "model", or choose one that starts with "${own.providerID}/".`
          return yield* new Tool.Error({ message })
        }
        if (typeof input.sessionID !== "string" || !input.sessionID) return
        // It would go on with its old model, although its owner has chosen another connection, or
        // another shared model.
        const before = yield* context.session.get({ sessionID: Session.ID.make(input.sessionID) }).pipe(
          Effect.orElseSucceed(() => undefined),
        )
        const same = before?.model?.providerID === own.providerID && (!shared.has(own.providerID) || before.model.id === own.id)
        if (before && !same) event.input = { ...input, model: `${own.providerID}/${own.id}` }
      }),
    ),
})
