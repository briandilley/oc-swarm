// OpenCode's parts for Claude Code only know one provider, "claude-agent", and one of each thing
// that they save. This has several plans use them next to each other.

import type { Context } from "@opencode/plugin/effect/plugin"
import { ClaudeProvider } from "@opencode/core/plugin/provider/claude-agent/provider"
import { Provider } from "@opencode/sdk/effect"
import { Effect, type Scope } from "effect"

/** The provider of the plan from before people could have several. */
export const PROVIDER = ClaudeProvider.ID

type Options = { providerID?: string } | undefined
type Run = (event: { model?: { providerID: string } }) => Effect.Effect<void>
type Hook = (kind: string, run: Run, options?: Options) => Effect.Effect<unknown, never, Scope.Scope>

/** Every hook that they and our plugin use. */
const KINDS = [
  "aisdk.sdk",
  "session.model.request",
  "session.context",
  "session.compaction",
  "session.generate",
  "session.retry",
  "session.experimental.idle",
]

/**
 * Adds these hooks now, for plans that come later. OpenCode runs hooks in the order in which they
 * were added. Its own last one tries to install the package of any provider that nobody has
 * answered for, from the internet, so one of a plan must never come after it.
 */
export const withHooks = (context: Context) =>
  Effect.gen(function* () {
    const hooks = new Map(KINDS.map((kind) => [kind, new Set<{ run: Run; options: Options }>()]))
    const wrap = <D extends "aisdk" | "session">(domain: D): Context[D] => {
      const hook: Hook = (kind, run, options) =>
        Effect.suspend(() => {
          const added = hooks.get(`${domain}.${kind}`)
          if (!added) return Effect.die(new Error(`the hook ${domain}.${kind} would come too late`))
          const one = { run, options }
          return Effect.acquireRelease(
            Effect.sync(() => void added.add(one)),
            () => Effect.sync(() => added.delete(one)),
          )
        })
      return { ...context[domain], hook } as never
    }
    for (const [name, added] of hooks) {
      const [domain = "", ...kind] = name.split(".")
      const { hook } = context[domain as "session"] as unknown as { hook: Hook }
      yield* hook(kind.join("."), (event) =>
        Effect.forEach(
          [...added],
          ({ run, options }) =>
            options?.providerID === undefined || options.providerID === event.model?.providerID ? run(event) : Effect.void,
          { discard: true },
        ),
      )
    }
    return { ...context, aisdk: wrap("aisdk"), session: wrap("session") }
  })

/** What a plan gets instead of the real one, so that it uses a provider and a storage of its own. */
export function contextOf(context: Context, id: string, provider: string): Context {
  const prefix = `plans/${id}/`
  const providerID = Provider.ID.make(provider)
  const own = <T extends Options>(options: T): T =>
    options?.providerID === PROVIDER ? { ...options, providerID } : options
  const wrap = <D extends "aisdk" | "session">(domain: D): Context[D] => {
    const { hook } = context[domain] as unknown as { hook: Hook }
    return { ...context[domain], hook: ((kind, run, options) => hook(kind, run, own(options))) as Hook } as never
  }
  const { provider: providers, storage } = context
  // Without the last field, OpenCode wouldn't tell Claude Code how hard to think.
  const names = { providerID, canonical: PROVIDER }
  return {
    ...context,
    aisdk: wrap("aisdk"),
    session: wrap("session"),
    provider: {
      ...providers,
      get: (input) => providers.get(own(input)),
      transform: (change) =>
        providers.transform((editor) =>
          change({
            ...editor,
            add: ({ info, models, ...rest }) =>
              editor.add({
                ...rest,
                info: { ...info, id: providerID, canonical: PROVIDER },
                models: models.map((model) => ({ ...model, ...names })),
              }),
          }),
        ),
    },
    storage: {
      ...storage,
      get: (key) => storage.get(prefix + key),
      set: (key, value) => storage.set(prefix + key, value),
      remove: (key) => storage.remove(prefix + key),
      scan: ({ after, ...input }) =>
        storage
          .scan({ ...input, prefix: prefix + input.prefix, ...(after === undefined ? {} : { after: prefix + after }) })
          .pipe(
            Effect.map(({ entries, next }) => ({
              entries: entries.map(({ key, value }) => ({ key: key.slice(prefix.length), value })),
              ...(next === undefined ? {} : { next: next.slice(prefix.length) }),
            })),
          ),
    },
  }
}

/** The login of a plan, in the words that OpenCode has for one that it doesn't keep itself. */
const LOGIN = { type: "env", name: "CLAUDE_CONFIG_DIR" } as const

/**
 * Has OpenCode offer the models of a plan only while someone is signed in to it. Claude Code keeps the
 * login, so OpenCode's own list of sign-ins never has it, and later versions look there. After each
 * change, the provider has to be loaded again.
 */
export function whileSignedIn(context: Context, isSignedIn: () => boolean): Context {
  const { integration, provider } = context
  const { connection } = integration
  return {
    ...context,
    integration: {
      ...integration,
      connection: {
        ...connection,
        active: (id) => (id === PROVIDER ? Effect.sync(() => (isSignedIn() ? LOGIN : undefined)) : connection.active(id)),
      },
    },
    provider: {
      ...provider,
      transform: (change) =>
        provider.transform((editor) =>
          change({
            ...editor,
            // OpenCode would look for this sign-in in its own list, and hide the models.
            add: ({ sourceConnection: _, ...rest }) => editor.add({ ...rest, models: isSignedIn() ? rest.models : [] }),
          }),
        ),
    },
  }
}
