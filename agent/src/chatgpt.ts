// People's own ChatGPT plans, one for each account that they signed in to. This knows how
// each is, and tells the server. The logins themselves are in `chatgpt-login.ts`.

import { API, ask, Ended, Logins, Unreachable } from "./chatgpt-login"

/** What the server hears of a plan. Never anything about the login itself. */
export type ChatGPTPlan = {
  type: "plan"
  /** The server's ID. The Claude plan has none here, because there is only one. */
  id: string
  signedIn: boolean
  login: boolean
  models: { id: string; name: string }[]
  /** Why it can't be used right now, in words to show the person. */
  problem: string | null
}

type State = {
  models: ChatGPTPlan["models"]
  problem: string | null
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

const ENDED = "Your ChatGPT login on this machine has ended. Sign in there again, then send your prompt again."
const UNREACHABLE = "This machine can't reach OpenAI right now. It tries again by itself."
const REFUSED = "OpenAI doesn't let this ChatGPT account use its plan here. Look at the app's limits in ChatGPT's settings."

export class ChatGPT {
  /** The plans that the server wants here. */
  private readonly wanted = new Map<string, State>()
  private readonly signingOut = new Map<string, Promise<boolean>>()
  private tell: ((plan: ChatGPTPlan) => void) | undefined
  private readonly logins: Logins
  readonly redact: Logins["redact"]

  constructor(private readonly say: (message: string) => void) {
    this.logins = new Logins(say, (id) => void this.look(id))
    this.redact = this.logins.redact
  }

  /** Which plans may be used here. All others stay unused, whatever is here of them. */
  allow = async (ids: string[]) => {
    for (const [id, { next }] of this.wanted) {
      if (ids.includes(id)) continue
      clearTimeout(next)
      this.wanted.delete(id)
    }
    for (const id of ids) {
      if (this.wanted.has(id)) continue
      this.wanted.set(id, { models: [], problem: null, told: "", next: undefined })
      void this.look(id)
    }
  }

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

  begin = (id: string, port?: number) => this.logins.begin(id, port)
  finish = (id: string, address: string) => this.logins.finish(id, address)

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

  private changed = async (id: string) => {
    const login = this.logins.of(id)
    const signedIn = await login.exists()
    const state = this.wanted.get(id)
    if (!state || !this.tell) return
    // Nobody hears that it can be used before it is known with which models.
    if (signedIn && !state.models.length && !state.problem) return
    const { models } = state
    const problem = signedIn ? state.problem : login.hasEnded() ? ENDED : null
    const plan: ChatGPTPlan = { type: "plan", id, signedIn, login: signedIn, models, problem }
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
        state.models = await this.models(id)
        state.problem = null
      }
    } catch (error) {
      if (!(error instanceof Ended)) {
        this.say(`can't get the models of a ChatGPT plan: ${error}`)
        state.problem = error instanceof Unreachable ? UNREACHABLE : REFUSED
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
    return listed.map(({ slug, display_name }) => ({ id: slug, name: display_name ?? slug }))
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
