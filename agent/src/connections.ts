// The AI connections that sessions here may use. OpenCode only sees a placeholder
// instead of each key. The real one is added to requests as they leave, so it can't
// end up in OpenCode's database, messages or logs.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import { Model, Provider } from "@opencode/sdk/effect"
import { Effect } from "effect"

export type Connection = {
  id: string
  provider: "anthropic" | "openai" | "openrouter" | "compatible"
  /** Only for compatible services. */
  address: string | null
  key: string
  /** The models that sessions use, in case OpenCode doesn't know them. */
  models: string[]
}

const PLACEHOLDER = "kept-by-swarm"
/** After a restart, work may continue before the server has sent the keys again. */
const WAIT_FOR_KEY = 60_000
/** For models that OpenCode knows nothing about. */
const CAUTIOUS = { context: 128_000, output: 16_000 }

/** Services without keys accept any word, and removing that would damage ordinary texts. */
const SHORTEST_SECRET = 8

const name = (id: string) => `ai-${id}`

export const model = (connection: string, id: string) =>
  Model.Ref.make({ providerID: Provider.ID.make(name(connection)), id: Model.ID.make(id) })

export class Connections {
  private readonly all = new Map<string, Connection>()
  private readonly reloads = new Set<Effect.Effect<void>>()
  private readonly waiting = new Set<() => void>()

  /** Replaces them all, and forgets the keys of those that are left out. */
  set = (connections: Connection[]) => {
    const shape = () => JSON.stringify([...this.all.values()].map(({ key: _, ...rest }) => rest))
    const before = shape()
    this.all.clear()
    for (const connection of connections) this.all.set(name(connection.id), connection)
    for (const wake of this.waiting) wake()
    return shape() === before ? Effect.void : Effect.all([...this.reloads], { discard: true })
  }

  /** Removes keys from a text, in case a service repeats one in an error. */
  redact = (text: string) => {
    const keys = [...this.all.values()].map(({ key }) => key).filter(({ length }) => length >= SHORTEST_SECRET)
    // The longest first, in case it starts with another one.
    for (const key of keys.sort((a, b) => b.length - a.length)) text = text.replaceAll(key, "[key removed]")
    return text
  }

  private async get(provider: string) {
    const deadline = Date.now() + WAIT_FOR_KEY
    while (!this.all.has(provider) && Date.now() < deadline) {
      await new Promise<void>((resolve) => {
        const wake = () => {
          clearTimeout(timer)
          this.waiting.delete(wake)
          resolve()
        }
        const timer = setTimeout(wake, deadline - Date.now())
        this.waiting.add(wake)
      })
    }
    return this.all.get(provider)
  }

  readonly plugin: Plugin = {
    id: "swarm",
    effect: (context) =>
      Effect.gen({ self: this }, function* () {
        yield* context.provider.transform((editor) => {
          const known = new Map(editor.list().map((record) => [String(record.provider.id), record]))
          for (const id of known.keys()) editor.remove(id)
          for (const [id, connection] of this.all) {
            const like = known.get(connection.provider)
            const providerID = Provider.ID.make(id)
            const info: Provider.Info = {
              id: providerID,
              name: like?.provider.name ?? "AI service",
              activation: "enabled",
              package: like?.provider.package ?? "@opencode/ai/providers/openai-compatible",
              settings: {
                ...like?.provider.settings,
                ...(connection.address ? { baseURL: connection.address } : {}),
                apiKey: PLACEHOLDER,
                // Only this way passes through the hook below.
                transport: "http",
              },
            }
            const models = [...(like?.models.values() ?? [])].map((one) => ({ ...one, providerID }))
            for (const id of connection.models) {
              if (models.some((one) => one.id === id)) continue
              models.push({
                ...Model.Info.default(providerID, Model.ID.make(id)),
                name: id,
                limit: CAUTIOUS,
              })
            }
            editor.add({ info, models })
          }
        })
        const reload = context.provider.reload()
        this.reloads.add(reload)
        yield* Effect.addFinalizer(() => Effect.sync(() => this.reloads.delete(reload)))

        yield* context.session.hook("http.request", (event) =>
          Effect.promise(async () => {
            const connection = await this.get(event.model.providerID)
            if (!connection) throw new Error("This AI connection isn't available any more.")
            const { headers } = event.request
            headers.delete("authorization")
            headers.delete("x-api-key")
            if (connection.provider === "anthropic") headers.set("x-api-key", connection.key)
            else headers.set("authorization", `Bearer ${connection.key}`)
          }),
        )
        // Some services repeat the key when they refuse it, and OpenCode saves errors.
        yield* context.session.hook("http.response", (event) =>
          Effect.promise(async () => {
            const { response } = event
            if (response.ok) return
            const headers = new Headers(response.headers)
            for (const name of ["content-encoding", "content-length"]) headers.delete(name)
            const { status, statusText } = response
            event.response = new Response(this.redact(await response.text()), { status, statusText, headers })
          }),
        )
      }),
  }
}
