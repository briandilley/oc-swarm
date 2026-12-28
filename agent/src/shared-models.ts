// The models that people share in the swarm. The worker leads to the server by a name that only
// exists for agent daemons and sandboxes, and the server passes requests on. So nothing here has
// a key, or knows where a model runs.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import { Effect } from "effect"
import http from "node:http"
import { Readable } from "node:stream"

import { answerOf } from "../../plugin/src/frame"
import { ollama } from "../../plugin/src/ollama"
import { providerOf, refusal, type SharedModel } from "../../plugin/src/speaks"
import { rootOf } from "./chosen"
import { name } from "./connections"
import { through } from "./worker"

/** What the server says about those that sessions here use. */
export type Given = {
  /** Of the AI connection that its owner has for all of them. */
  id: string
  models: SharedModel[]
}

const HOST = "models.swarm"
/** Isn't there, because the hook below gives OpenCode something of ours instead. Never the name of a
 * package, because OpenCode would try to get that. */
const OLLAMA = "file:///nowhere/ollama.mjs"
/** The worker says with this why nothing arrived. */
const PROBLEM = "x-swarm-problem"
const GO_ON = "This session keeps its work. Write “go on” to continue later."

/** The swarm refused a request before anyone could wait for the model. */
class Refused extends Error {
  readonly answer: Response
  constructor(answer: Response) {
    super("refused")
    this.answer = answer
  }
}

/** Nothing arrived, in words for the person. */
class Away extends Error {}

export class SharedModels {
  private provider: string | undefined
  private readonly models = new Map<string, SharedModel>()
  private readonly reloads = new Set<Effect.Effect<void>>()

  /** Whether that is the provider of these models. */
  has = (providerID: string) => providerID === this.provider

  /**
   * Keeps those that are left out until this ends. A turn may still go on with one, and then the
   * server's answer says why it can't. Nobody gets anything from it here.
   */
  set = (given: Given | null | undefined) => {
    if (!given) return Effect.void
    const shape = () => JSON.stringify([this.provider, ...this.models.values()])
    const before = shape()
    this.provider = name(given.id)
    for (const model of given.models) this.models.set(model.id, model)
    return shape() === before ? Effect.void : Effect.all([...this.reloads], { discard: true })
  }

  /** Has to come before the plugin for connections with a key, which refuses what it doesn't know. */
  readonly plugin: Plugin = {
    id: "swarm-shared-models",
    effect: (context) =>
      Effect.gen({ self: this }, function* () {
        yield* context.provider.transform((editor) => {
          if (this.provider && this.models.size)
            editor.add(providerOf(this.provider, `http://${HOST}`, [...this.models.values()], OLLAMA) as never)
        })
        const reload = context.provider.reload()
        this.reloads.add(reload)
        yield* Effect.addFinalizer(() => Effect.sync(() => this.reloads.delete(reload)))

        yield* context.aisdk.hook("sdk", (event) =>
          Effect.sync(() => {
            if (event.package !== OLLAMA || !this.has(event.model.providerID)) return
            const contextOf = (id: string) => this.models.get(id)?.context ?? 0
            event.sdk = { languageModel: (id: string) => ollama(id, contextOf(id), event.options as never) }
          }),
        )
        yield* context.session.hook("http.request", (event) => {
          if (!this.has(event.model.providerID)) return Effect.void
          return Effect.gen(function* () {
            // The server answers for the session that has this model, and shows there who is first.
            const session = event.sessionID ? yield* rootOf(context, event.sessionID).pipe(Effect.orDie) : undefined
            event.response = yield* Effect.promise((signal) =>
              answerTo(session?.id, event.kind, event.request, AbortSignal.any([signal, event.request.signal])),
            )
          })
        })
        // The swarm has waited already, and its reason should be there at once.
        yield* context.session.hook("retry", (event) =>
          Effect.sync(() => {
            if (this.has(event.model.providerID)) event.decision = { retry: false }
          }),
        )
      }),
  }
}

/** For a session that its owner started, not for a subagent's own. */
async function answerTo(session: string | undefined, kind: string, request: Request, left: AbortSignal) {
  const { pathname: path } = new URL(request.url)
  try {
    const body = Buffer.from(await request.arrayBuffer())
    const from = session && { "swarm-session": session, "swarm-session-is-root": "true" }
    const headers = { ...from, ...(kind === "title" && { "swarm-title": "true" }) }
    return await answerOf({
      ask: () => ask(path, body, headers, left),
      passes: (error) => !(error instanceof Refused),
      left,
      over: () => {},
    })
  } catch (error) {
    left.throwIfAborted()
    if (error instanceof Refused) return error.answer
    const why = error instanceof Away ? error.message : "The connection to the swarm's server broke."
    return refusal(path, 503, `${why} ${GO_ON}`)
  }
}

/** Not with `fetch`, which gives up if a model says nothing for five minutes in the middle. */
const ask = (path: string, body: Buffer, headers: Record<string, string>, signal: AbortSignal) =>
  new Promise<Response>((resolve, reject) => {
    const request = http.request({
      ...through(HOST, path),
      method: "POST",
      headers: { ...headers, "content-type": "application/json", "content-length": body.length },
      signal,
    })
    request.on("error", reject)
    request.on("response", (incoming) => {
      const problem = incoming.headers[PROBLEM]
      if (problem) {
        incoming.resume()
        return reject(new Away(String(problem)))
      }
      const status = incoming.statusCode ?? 502
      const type = incoming.headers["content-type"] ?? "application/json"
      const answer = new Response(Readable.toWeb(incoming) as ReadableStream, { status, headers: { "content-type": type } })
      if (status === 200) resolve(answer)
      else reject(new Refused(answer))
    })
    request.end(body)
  })
