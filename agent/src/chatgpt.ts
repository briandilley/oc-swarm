// People's own ChatGPT plans, one for each account that they signed in to. This knows how
// each is, tells the server, and answers OpenCode's requests with the right one. The logins
// themselves are in `chatgpt-login.ts`.

import type { Plugin } from "@opencode/plugin/effect/plugin"
import { Model, Provider } from "@opencode/sdk/effect"
import { Effect } from "effect"

import { API, ask, Ended, Logins, Unreachable, USER_AGENT, type Whose } from "./chatgpt-login"
import { away, isFinal, judge, type Outcome, refuse, rewrite, STOPS } from "./chatgpt-requests"
import { CAUTIOUS, connectionOf, name, PLACEHOLDER } from "./connections"

/** What the server hears of a plan. Never anything about the login itself. */
export type ChatGPTPlan = {
  type: "plan"
  /** The server's ID. */
  id: string
  signedIn: boolean
  login: boolean
  models: { id: string; name: string }[]
  /** It reached a limit, and hasn't answered since. OpenAI doesn't say until when. */
  limited: boolean
  /** Why it can't be used right now, in words to show the person. */
  problem: string | null
}

type State = {
  models: ChatGPTPlan["models"]
  problem: string | null
  limited: boolean
  /** How often it reached one. */
  limits: number
  /** What the server heard last. */
  told: string
  /** When to ask for the models again. */
  next: ReturnType<typeof setTimeout> | undefined
}

const MODELS = `${API}/models`
/** An account can get new ones at any time. */
const LOOK_AGAIN_AFTER = 12 * 60 * 60_000
const RETRY_AFTER = 30_000
const SIGN_OUT_WAIT = 500

const UNREACHABLE = "This machine can't reach OpenAI right now. It tries again by itself."

export class ChatGPT {
  /** The plans that the server wants here. */
  private readonly wanted = new Map<string, State>()
  private readonly signingOut = new Map<string, Promise<boolean>>()
  private tell: ((plan: ChatGPTPlan) => void) | undefined
  private readonly logins: Logins
  readonly redact: Logins["redact"]
  private readonly reloads = new Set<Effect.Effect<void>>()

  constructor(private readonly say: (message: string) => void) {
    this.logins = new Logins(say, (id) => void this.look(id))
    this.redact = this.logins.redact
  }

  /** For a daemon that is about to stop. What it can't do any more is no problem of a plan. */
  end = async () => {
    this.tell = undefined
    await this.logins.end()
  }

  /** Which plans may be used here. All others stay unused, whatever is here of them. */
  allow = async (ids: string[]) => {
    for (const [id, { next }] of this.wanted) {
      if (ids.includes(id)) continue
      clearTimeout(next)
      this.wanted.delete(id)
      await this.reload()
    }
    for (const id of ids) {
      if (this.wanted.has(id)) continue
      this.wanted.set(id, { models: [], problem: null, limited: false, limits: 0, told: "", next: undefined })
      void this.look(id)
    }
  }

  /** Whether prompts for this can't start yet, although it is a plan that the server wants here. */
  isPending = (id: string) => {
    const state = this.wanted.get(id)
    return !!state && (!state.models.length || state.problem !== null)
  }

  /** Whether this is or was a plan, as far as this daemon knows. */
  has = (id: string) => this.wanted.has(id)

  private reload = () => Effect.runPromise(Effect.all([...this.reloads], { discard: true }))

  /** Says how each plan is now, and again after each change. */
  follow = (tell: (plan: ChatGPTPlan) => void) => {
    this.tell = tell
    for (const [id, state] of this.wanted) {
      state.told = ""
      void this.changed(id)
    }
    return () => {
      if (this.tell === tell) this.tell = undefined
    }
  }

  /** The plans that something is saved for here, also those that the server doesn't want. */
  saved = () => this.logins.saved()
  begin = (id: string, port?: number | null) => this.logins.begin(id, port)
  finish = (id: string, address: string, whose?: Whose) => this.logins.finish(id, address, whose)
  whose = (id: string) => this.logins.whose(id)
  isFor = (id: string, whose: Whose) => this.logins.isFor(id, whose)

  /**
   * Ends a login at OpenAI and deletes it. Returns whether OpenAI confirmed that, or nothing
   * while it still goes on, because other work shouldn't wait for that. The server asks again.
   */
  signOut = async (id: string) => {
    let ending = this.signingOut.get(id)
    if (!ending) this.signingOut.set(id, (ending = this.logins.of(id).signOut()))
    const later = new Promise<undefined>((resolve) => setTimeout(resolve, SIGN_OUT_WAIT))
    try {
      const confirmed = await Promise.race([ending, later])
      if (confirmed !== undefined) this.signingOut.delete(id)
      return confirmed
    } catch (error) {
      this.signingOut.delete(id)
      throw error
    }
  }

  /** The server has saved that OpenAI didn't confirm the end of a login. */
  settle = (id: string) => this.logins.of(id).settle()

  private changed = async (id: string) => {
    const login = this.logins.of(id)
    const signedIn = await login.exists()
    const state = this.wanted.get(id)
    if (!state || !this.tell) return
    // Nobody hears that it can be used before it is known with which models.
    if (signedIn && !state.models.length && !state.problem) return
    const { models, limited } = state
    const problem = signedIn ? state.problem : login.hasEnded() ? STOPS.ended : null
    const plan: ChatGPTPlan = { type: "plan", id, signedIn, login: signedIn, models, limited, problem }
    const text = JSON.stringify(plan)
    if (text === state.told) return
    state.told = text
    this.tell(plan)
  }

  /** Finds out what the account offers, which also shows whether the login works. */
  private look = async (id: string) => {
    const state = this.wanted.get(id)
    if (!state) return
    clearTimeout(state.next)
    let wait = LOOK_AGAIN_AFTER
    try {
      if (await this.logins.of(id).exists()) {
        const models = await this.models(id)
        const isNew = JSON.stringify(models) !== JSON.stringify(state.models)
        state.models = models
        // The first prompt has to find them.
        if (isNew) await this.reload()
        state.problem = null
      } else {
        state.limited = false
      }
    } catch (error) {
      if (!(error instanceof Ended)) {
        this.say(`can't get the models of a ChatGPT plan: ${error}`)
        state.problem = error instanceof Unreachable ? UNREACHABLE : STOPS.notAllowed
        wait = RETRY_AFTER
      }
    }
    if (this.wanted.get(id) !== state) return
    clearTimeout(state.next)
    state.next = setTimeout(() => void this.look(id), wait)
    await this.changed(id)
  }

  private models = async (id: string) => {
    const answer = await this.send(id, (access) => ask(MODELS, { headers: { authorization: `Bearer ${access}` } }))
    if (answer.status >= 500 || answer.status === 429) throw new Unreachable(`OpenAI answered with ${answer.status}`)
    if (!answer.ok) throw new Error(`OpenAI answered with ${answer.status}`)
    const { models } = (await answer.json()) as { models?: { slug: string; display_name?: string; visibility?: string }[] }
    const listed = (models ?? []).filter(({ visibility }) => visibility === "list")
    if (!listed.length) throw new Error("OpenAI offers no models")
    return listed.map(({ slug, display_name }) => ({ id: slug, name: display_name ?? slug }))
  }

  /** Answers a request of an agent, whatever happens. */
  private answer = async (id: string, request: Request, signal: AbortSignal): Promise<Response> => {
    const limitsBefore = this.wanted.get(id)?.limits
    const tell = (outcome: Outcome) => {
      const state = this.wanted.get(id)
      if (!state) return
      if (outcome === "limit" || outcome === "workspace") {
        state.limited = true
        state.limits += 1
        // An answer begun before the limit, such as a title, doesn't say that it is over.
      } else if (!outcome && state.limits === limitsBefore) state.limited = false
      void this.changed(id)
    }
    const { headers, body } = await rewrite(request)
    try {
      const answer = await this.send(id, (access) =>
        fetch(`${API}/responses`, {
          method: "POST",
          headers: { ...headers, "user-agent": USER_AGENT, authorization: `Bearer ${access}` },
          body,
          redirect: "error",
          signal,
        }),
      )
      return await judge(answer, this.redact, tell)
    } catch (error) {
      if (signal.aborted) throw error
      if (error instanceof Ended) return refuse("ended")
      this.say(`can't ask a ChatGPT plan: ${(error as Error).cause ?? error}`)
      return away()
    }
  }

  /** Has to come before the one for connections with keys, which removes what OpenCode knows. */
  readonly plugin: Plugin = {
    id: "swarm-chatgpt",
    effect: (context) =>
      Effect.gen({ self: this }, function* () {
        yield* context.provider.transform((editor) => {
          const like = editor.get("openai")
          for (const [id, { models }] of this.wanted) {
            const providerID = Provider.ID.make(name(id))
            const info: Provider.Info = {
              id: providerID,
              name: "ChatGPT plan",
              activation: "enabled",
              package: like?.provider.package ?? "@opencode/ai/providers/openai",
              settings: {
                ...like?.provider.settings,
                baseURL: API,
                apiKey: PLACEHOLDER,
                // Only this way passes through the hook below.
                transport: "http",
                // The other way asks an address that plans can't use.
                compaction: { type: "summary" },
              },
            }
            // Only what this account has, or OpenCode would choose others for titles.
            const own = models.map(({ id, name }): Model.Info => {
              const known = like?.models.get(id)
              const unknown = { ...Model.Info.default(providerID, Model.ID.make(id)), limit: CAUTIOUS }
              return { ...(known ?? unknown), providerID, name, cost: [] }
            })
            editor.add({ info, models: own })
          }
        })
        const reload = context.provider.reload()
        this.reloads.add(reload)
        yield* Effect.addFinalizer(() => Effect.sync(() => this.reloads.delete(reload)))

        yield* context.session.hook("http.request", (event) => {
          const id = connectionOf(event.model.providerID)
          if (!id || !this.wanted.has(id)) return Effect.void
          const answer = Effect.promise((signal) =>
            this.answer(id, event.request, AbortSignal.any([signal, event.request.signal])),
          )
          return Effect.map(answer, (response) => void (event.response = response))
        })
        // OpenCode would ask again after a limit. After an outage it should.
        yield* context.session.hook("retry", (event) =>
          Effect.sync(() => {
            const id = connectionOf(event.model.providerID)
            if (id && this.wanted.has(id) && isFinal(event.error.message)) event.decision = { retry: false }
          }),
        )
      }),
  }

  /** Sends a request with the login of this plan, and once more with a new one if it is refused. */
  private send = async (id: string, send: (access: string) => Promise<Response>) => {
    const login = this.logins.of(id)
    const access = await login.access()
    const answer = await send(access)
    if (answer.status !== 401) return answer
    await answer.body?.cancel()
    return send(await login.access(access))
  }
}
