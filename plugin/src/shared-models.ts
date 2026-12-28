// The models that people share in the swarm, for sessions on this computer. OpenCode sees one more
// provider, with an address that doesn't exist and without a key. Requests leave through a hook,
// which passes them on to the swarm as they are.

import type { Plugin } from "@opencode/plugin"
import { setTimeout as sleep } from "node:timers/promises"

import { type Account, load } from "./account.ts"
import { careful } from "./careful.ts"
import { answerOf } from "./frame.ts"
import { machineAt } from "./native-session.ts"
import { ollama } from "./ollama.ts"
import { SIGN_IN } from "./remote.ts"
import { askModel, Problem, type SharedModel, sharedModels } from "./server.ts"
import { inLine } from "./text.ts"

type Context = Plugin.Context
type Running = { at: number; left: AbortController }
type Kept = { of: string; models: SharedModel[] }

/** Not the one of remote agents, whose answers never reach local ones. */
export const PROVIDER = "swarm-models"
const ADDRESS = "https://models.swarm.invalid"
const COMPATIBLE = "@opencode/ai/providers/openai-compatible"
/** Never the name of a package, because OpenCode would get that from npm without our hook. */
const OLLAMA = new URL("./no-hook.ts", import.meta.url).href
const SPEAKS: Record<string, { path: string; package: string }> = {
  "chat-completions": { path: "/v1/chat/completions", package: COMPATIBLE },
  messages: { path: "/v1/messages", package: "@opencode/ai/providers/anthropic-compatible" },
  responses: { path: "/v1/responses", package: `${COMPATIBLE}/responses` },
  ollama: { path: "/api/chat", package: `aisdk:${OLLAMA}` },
}
/** How often to look whether the person signed in or out, in milliseconds. */
const OFTEN = 3_000
/** How long to wait before asking for the list again, and if the swarm didn't answer. */
const SOMETIMES = 60_000
const SOON = 15_000
const KEPT = "shared-models"
const AWAY = "Can't reach the swarm, which passes requests to this model on. Your session keeps its work. Write “go on” once the swarm is back."

/** Never fails, because OpenCode would drop all of the plugin's hooks then. */
export async function register(context: Context, left: AbortSignal) {
  try {
    if ((await machineAt(context.location.directory)) === undefined) await new Shared(context, left).register()
  } catch (error) {
    console.error("swarm: shared models", error)
  }
}

class Shared {
  private readonly context: Context
  private readonly left: AbortSignal
  private kept: Kept = { of: "", models: [] }
  /** When to ask for the list again. */
  private next = 0
  /** Requests of each session, which would keep their place at the model if nobody ended them. */
  private readonly running = new Map<string, Set<Running>>()

  constructor(context: Context, left: AbortSignal) {
    this.context = context
    this.left = left
  }

  async register() {
    const { aisdk, provider, session, storage } = this.context
    try {
      // What it was last, because the swarm may be away right now.
      const kept = (await storage.get(KEPT)) as Kept | undefined
      if (kept && kept.of === nameOf(await load())) this.kept = kept
    } catch (error) {
      // The list comes from the swarm soon.
      console.error("swarm: read the last shared models", error)
    }
    await session.hook("http.request", async (event) => void (event.response = await this.answer(event)), {
      providerID: PROVIDER,
    })
    // The swarm already waited, and its reason should be there at once.
    await session.hook("retry", (event) => void (event.decision = { retry: false }), { providerID: PROVIDER })
    await aisdk.hook("sdk", (event) => {
      if (event.package !== OLLAMA || event.model.providerID !== PROVIDER) return
      event.sdk = { languageModel: (id: string) => ollama(id, this.contextOf(id), event.options as never) }
    })
    await provider.transform(
      careful((editor) => {
        const models = this.kept.models.flatMap(asModel)
        if (!models.length) return
        editor.add({
          info: {
            id: PROVIDER,
            name: "Shared local models",
            activation: "enabled",
            package: COMPATIBLE,
            settings: {
              baseURL: `${ADDRESS}/v1`,
              apiKey: "none",
              // Only this way passes through the hook above.
              transport: "http",
              // Others may be first, or the model may have to load. The swarm says when it's over.
              timeout: false,
              headerTimeout: false,
              chunkTimeout: false,
            },
          },
          models,
        } as never)
      }),
    )
    void this.listen()
    void this.look()
  }

  private contextOf = (id: string) => this.kept.models.find((one) => one.id === id)?.context ?? 0

  /** Keeps the list as it is in the swarm. */
  private async look() {
    while (!this.left.aborted) {
      try {
        const account = await load()
        if (nameOf(account) !== this.kept.of || Date.now() >= this.next) await this.refresh(account)
      } catch (error) {
        // Goes on with the list as it is, and tries again.
        if (!this.left.aborted) console.error("swarm: look for shared models", error)
      }
      await sleep(OFTEN, undefined, { signal: this.left }).catch(() => {})
    }
  }

  private async refresh(account: Account | undefined) {
    this.next = Date.now() + SOMETIMES
    const of = nameOf(account)
    let models = of === this.kept.of ? this.kept.models : []
    if (account)
      try {
        models = (await sharedModels(account, this.left)).filter(({ protocol }) => protocol in SPEAKS)
      } catch (error) {
        // Older servers have none. Otherwise, this may pass, and a session keeps its model until then.
        if (error instanceof Problem && [401, 404].includes(error.status)) models = []
        else this.next = Date.now() + SOON
      }
    const kept = { of, models }
    if (JSON.stringify(kept) === JSON.stringify(this.kept)) return
    this.kept = kept
    await this.context.storage.set(KEPT, kept)
    await this.context.provider.reload()
  }

  /** OpenCode doesn't tell a hook that works in this way when someone stops the session. */
  private async listen() {
    const types = ["session.execution.interrupted"]
    while (!this.left.aborted)
      try {
        for await (const event of this.context.event.subscribe({
          types,
          signal: this.left,
        } as never) as AsyncIterable<any>)
          // Not one that began after that.
          for (const one of this.running.get(event.data.sessionID) ?? [])
            if (one.at <= event.created) one.left.abort(new Error("The session was stopped."))
      } catch (error) {
        if (!this.left.aborted) console.error("swarm: listen", error)
      } finally {
        await sleep(OFTEN, undefined, { signal: this.left }).catch(() => {})
      }
  }

  private async answer({ sessionID, kind, request }: { sessionID: string; kind: string; request: Request }) {
    const { pathname: path } = new URL(request.url)
    const one = { at: Date.now(), left: new AbortController() }
    const signal = AbortSignal.any([one.left.signal, request.signal, this.left])
    // OpenCode goes on with the title of a session that was stopped.
    const all = kind === "title" ? undefined : (this.running.get(sessionID) ?? new Set<Running>())
    if (all) this.running.set(sessionID, all.add(one))
    const over = () => {
      all?.delete(one)
      if (all?.size === 0 && this.running.get(sessionID) === all) this.running.delete(sessionID)
    }
    try {
      if (!Object.values(SPEAKS).some((one) => one.path === path)) throw new Problem("OpenCode asked for something unknown.", 400)
      const body = new Uint8Array(await request.arrayBuffer())
      const headers = { "swarm-session": sessionID, ...(kind === "title" && { "swarm-title": "true" }) }
      const ask = async () => {
        const account = await load()
        if (!account) throw new Problem(SIGN_IN, 403)
        return askModel(account, path, body, headers, signal)
      }
      const passes = (error: unknown) => !(error instanceof Problem) || error.passes
      const answer = await answerOf({ ask, passes, left: signal, over })
      // Someone may have taken the model away.
      if ([403, 404].includes(answer.status)) this.next = 0
      return answer
    } catch (error) {
      over()
      signal.throwIfAborted()
      this.next = 0
      const { message, status } = error instanceof Problem ? error : { message: "", status: 0 }
      if (status === 401) return refusal(path, 403, SIGN_IN)
      return refusal(path, status || 503, status ? message : AWAY)
    }
  }
}

const nameOf = (account: Account | undefined) => (account ? `${account.username} ${account.server}` : "")

const asModel = ({ id, name, protocol, context, longestAnswer, tools, pictures }: SharedModel) =>
  protocol in SPEAKS
    ? [
        {
          id,
          modelID: id,
          providerID: PROVIDER,
          name: inLine(name),
          package: SPEAKS[protocol]!.package,
          capabilities: { tools, input: pictures ? ["text", "image"] : ["text"], output: ["text"] },
          variants: [],
          time: { released: 0 },
          cost: [],
          status: "active",
          enabled: true,
          limit: { context, output: longestAnswer },
        },
      ]
    : []

/** As the service would say it that OpenCode believes to ask. */
function refusal(path: string, status: number, message: string) {
  const error = { type: status < 500 ? "invalid_request_error" : "api_error", message }
  const body = path === "/api/chat" ? { error: message } : path === "/v1/messages" ? { type: "error", error } : { error }
  return Response.json(body, { status })
}
