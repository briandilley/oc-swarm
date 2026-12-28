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
  /** Empty if the service needs none. */
  key: string
  /** The models that sessions use, in case OpenCode doesn't know them. */
  models: string[]
}

export const PLACEHOLDER = "kept-by-swarm"
/** For models that OpenCode knows nothing about. */
export const CAUTIOUS = { context: 128_000, output: 16_000 }

/** How keys and logins at Anthropic start, and logins at GitHub. A program may show one. */
const LOGIN = /sk-ant-[\w-]{8,}|(?:gh[oprsu]_|github_pat_)[\w.-]{20,}/g

/** Services without keys accept any word, and removing that would damage ordinary texts. */
const SHORTEST_SECRET = 8

const PREFIX = "ai-"
export const name = (id: string) => PREFIX + id
/** The server's ID of a connection, if it is one. */
export const connectionOf = (providerID: string) =>
  providerID.startsWith(PREFIX) ? providerID.slice(PREFIX.length) : undefined

export const model = (connection: string, id: string) =>
  Model.Ref.make({ providerID: Provider.ID.make(name(connection)), id: Model.ID.make(id) })

export class Connections {
  private readonly all = new Map<string, Connection>()
  private readonly reloads = new Set<Effect.Effect<void>>()

  /** Replaces them all, and forgets the keys of those that are left out. */
  set = (connections: Connection[]) => {
    const shape = () => JSON.stringify([...this.all.values()].map(({ key: _, ...rest }) => rest))
    const before = shape()
    this.all.clear()
    for (const connection of connections) this.all.set(name(connection.id), connection)
    return shape() === before ? Effect.void : Effect.all([...this.reloads], { discard: true })
  }

  /** Whether agents can use this connection here with this model. */
  has = (id: string, model: string) => !!this.all.get(name(id))?.models.includes(model)

  /** Whether the server named this model for any of them. */
  isModel = (id: string) => [...this.all.values()].some(({ models }) => models.includes(id))

  /** Removes keys from a text, in case a service repeats one in an error. */
  redact = (text: string) => {
    const secrets = [...this.all.values()].map(({ key }) => key).filter(({ length }) => length >= SHORTEST_SECRET)
    // Also as they are in a text that is JSON itself.
    const keys = secrets.flatMap((key) => [key, JSON.stringify(key).slice(1, -1)])
    // The longest first, in case it starts with another one.
    for (const key of keys.sort((a, b) => b.length - a.length)) text = text.replaceAll(key, "[key removed]")
    return text.replace(LOGIN, "[login removed]")
  }

  readonly plugin: Plugin = {
    id: "swarm",
    effect: (context) =>
      Effect.gen({ self: this }, function* () {
        yield* context.provider.transform((editor) => {
          const known = new Map(editor.list().map((record) => [String(record.provider.id), record]))
          // The plans of ChatGPT are there already.
          for (const id of known.keys()) if (!connectionOf(id)) editor.remove(id)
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
          Effect.sync(() => {
            // A plan has answered already.
            if (event.response) return
            // Its owner may have disconnected it since the agent began.
            const connection = this.all.get(event.model.providerID)
            if (!connection) throw new Error("This AI connection isn't available any more.")
            const { headers } = event.request
            headers.delete("authorization")
            headers.delete("x-api-key")
            // Some refuse one that is empty.
            if (!connection.key) return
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
