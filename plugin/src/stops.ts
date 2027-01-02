// What the person stopped in sessions on machines, until the swarm's server has heard of it. A stop can get lost with the
// connection, and then the agent works on although the session says that it was interrupted. So this keeps each of them,
// also for after a restart of OpenCode, and sends it again until the server answers.

import type { Plugin } from "@opencode/plugin"
import { setTimeout as sleep } from "node:timers/promises"

import { load } from "./account.ts"
import { messageId, NOT_YET, YOUR_STOP } from "./native-session.ts"
import { ask, look } from "./remote.ts"
import { arrived, Problem, REPEATS_STOPS, type Stopped, session as sessionOf, stop, stopFirst, versionAt } from "./server.ts"
import { inLine } from "./text.ts"

type Context = Plugin.Context

/** How often to try again, in milliseconds, like all times here. */
const OFTEN = 3_000
/** The same while the server itself has a problem, and for how long. */
const SELDOM = 60_000
const LONGEST_PROBLEM = 60 * 60_000
/** How long a prompt waits for a stop before it. The person may have changed their mind by then. */
const LONGEST_WAIT = 2 * 60_000
/** How long a machine may take after a stop to send the last of what its agent did. */
export const LAST_LINES = 10_000
/** From when on a session says how old the stop is. */
const LONG_AGO = 5 * 60_000

const [SIGNED_OUT, UNAPPROVED, GONE, TOO_SLOW, CONFLICT, TOO_MANY] = [401, 403, 404, 408, 409, 429]

const BY_HAND = "The agent may still be working. Stop it on the web page, or with /swarm-stop."
const WAITS = `${YOUR_STOP} hasn't reached the server yet, and your prompt goes only after it. Send it again once the connection is back.`

/** What the person stopped. */
export type What = {
  /** Missing while the first prompt just begins the remote session. */
  remote?: string
  /** The ID of the prompt that this session sent last. It may still be on its way. */
  last: string | undefined
  /** The last entry of the remote session that is in the local one. */
  seen: number
  /** The IDs of the prompts that this session sent before. */
  prompts: string[]
}
/** As it is kept with the session. With `told`, the session said already that it hasn't arrived. */
type Kept = Omit<What, "last"> & { last?: string; at: number; told?: true }
type Waiting = {
  kept: Kept
  /** Whether a try is under way. */
  tries: boolean
  /** When to try again, and since when the server has a problem of its own. */
  next: number
  trouble?: number
  /** Whether this is from before OpenCode started. */
  old: boolean
  /** Says something in the answer that is open, because nothing else shows before that ends. */
  say?: (text: string) => void
}

/** Says something in a session, in a line of its own. With `waits`, it isn't over yet. */
export type Line = { goesOn: true; says: string; after?: string; waits?: true }

const keyOf = (local: string) => `native-stop/${local}`

/** What is stored for each session under names that start like this. */
export async function storedIn({ storage }: Context, prefix: string, left: AbortSignal) {
  const found: [local: string, value: unknown][] = []
  let after: string | undefined
  do {
    const page = await storage.scan({ prefix, ...(after ? { after } : {}) })
    for (const { key, value } of page.entries) found.push([key.slice(prefix.length), value])
    after = page.next
  } while (after && !left.aborted)
  return found
}

/** Whether the same may work later. */
const mayPass = (error: unknown): error is Problem =>
  error instanceof Problem && (error.passes || error.status === TOO_SLOW || error.status === TOO_MANY)

/** How long ago something was. Not at what time, because a phone can be in another time zone than its OpenCode. */
export function ago(since: number, now = Date.now()) {
  const minutes = Math.max(1, Math.round((now - since) / 60_000))
  const [count, unit] =
    minutes < 100 ? [minutes, "minute"] : minutes < 36 * 60 ? [Math.round(minutes / 60), "hour"] : [Math.round(minutes / 1_440), "day"]
  return `${count} ${unit}${count === 1 ? "" : "s"} ago`
}

export class Stops {
  private readonly context: Context
  private readonly left: AbortSignal
  /** Hears of each that arrived late and ended something, so that the session can show what its agent did until then. */
  private readonly ended: (local: string) => void
  private readonly all = new Map<string, Waiting>()

  constructor(context: Context, left: AbortSignal, ended: (local: string) => void = () => {}) {
    this.context = context
    this.left = left
    this.ended = ended
  }

  has = (local: string) => this.all.has(local)

  /** Goes on with those from before OpenCode started, and sends each again that got lost. OpenCode only starts this in the
   * folders that someone uses, so it looks after all sessions then, and not only after those in its own. */
  async watch() {
    for (const [local, kept] of await storedIn(this.context, keyOf(""), this.left))
      if (!this.has(local)) this.all.set(local, { kept: kept as Kept, tries: false, next: 0, old: true })
    while (!this.left.aborted) {
      const now = Date.now()
      for (const [local, one] of this.all)
        if (!one.tries && one.next <= now) void this.again(local, one).catch((error) => console.error("swarm: stop", error))
      await sleep(OFTEN, undefined, { signal: this.left })
    }
  }

  /** Stops an agent. Returns nothing if that got lost. The session has said so then, and this goes on trying. */
  async stop(local: string, what: What): Promise<Stopped | undefined> {
    const before = this.all.get(local)
    const { remote, last, seen, prompts } = what
    const kept: Kept = { seen, prompts, at: Date.now(), ...(remote && { remote }), ...(last && { last }) }
    const one: Waiting = { kept, tries: true, next: 0, old: false }
    if (before?.kept.told) one.kept.told = true
    if (before?.say) one.say = before.say
    this.all.set(local, one)
    // It goes out all the same. Only after a restart, nobody would know of it.
    await this.keep(local, one).catch((error) => console.error("swarm: stop", error))
    try {
      const stopped = await ask((access) => (remote ? stop(access, remote, { lastPrompt: last }) : stopFirst(access, last!)))
      await this.forget(local, one)
      return stopped ?? {}
    } catch (error) {
      if (!mayPass(error)) {
        await this.forget(local, one)
        throw error
      }
      if (await this.isTooOld()) await this.end(local, one, `${YOUR_STOP} may not have arrived. ${BY_HAND}`)
      else await this.sayNotYet(local, one)
      return undefined
    } finally {
      one.tries = false
    }
  }

  /** Sends one again. The server then stops nothing that someone began since. */
  private async again(local: string, one: Waiting) {
    one.tries = true
    const { remote, last, seen, prompts } = one.kept
    try {
      // An earlier try may have arrived, or the agent was done by itself.
      const before = remote ? await ask((access) => sessionOf(access, remote)) : undefined
      if (!remote) await ask((access) => arrived(access, last!))
      // It would also stop what came later. Every answer of a server says how old that is.
      if (await this.isTooOld()) return await this.end(local, one, `${YOUR_STOP} may not have arrived. ${BY_HAND}`)
      const about = { lastPrompt: last, ifNothingAfter: { seen, prompts } }
      const { late } = (await ask((access) => (remote ? stop(access, remote, about) : stopFirst(access, last!)))) ?? {}
      const since = one.old || Date.now() - one.kept.at > LONG_AGO ? ` from ${ago(one.kept.at)}` : ""
      if (late) return await this.end(local, one, `Someone went on with this session after your stop${since}, so the agent keeps working.`)
      const rested = before?.state === "idle" && !before.waiting.length
      const became = !remote
        ? await this.whatBegan(last!)
        : rested
          ? ". The agent isn't working any more."
          : await this.whatBecame(local, one, remote)
      await this.end(local, one, `${YOUR_STOP}${since} has arrived${since && " now"}${became}`)
      this.ended(local)
    } catch (error) {
      if (this.left.aborted) return
      if (!(error instanceof Problem)) throw error
      if (!mayPass(error)) return await this.end(local, one, this.whyNever(error))
      // One that stays would never let this end.
      one.trouble = error.isOfServer ? (one.trouble ?? Date.now()) : undefined
      if (one.trouble === undefined) return await this.sayNotYet(local, one)
      if (Date.now() - one.trouble > LONGEST_PROBLEM) return await this.end(local, one, this.whyNever(error))
      one.next = Date.now() + SELDOM
      await this.sayNotYet(local, one)
    } finally {
      one.tries = false
    }
  }

  /** Empty if there is nothing to say any more, because someone deleted the remote session. */
  private whyNever({ status, message }: Problem) {
    if (status === GONE) return ""
    if (status === CONFLICT) return `${YOUR_STOP} has arrived, but there was nothing to stop. ${inLine(message)}`
    const isOut = status === SIGNED_OUT || status === UNAPPROVED
    return `${YOUR_STOP} didn't arrive${isOut ? ", and this computer isn't signed in to the swarm any more" : ""}. ${BY_HAND}`
  }

  /** Waits for the last of what the agent did, unless a prompt waits for this. */
  private async whatBecame(local: string, one: Waiting, remote: string) {
    const until = Date.now() + LAST_LINES
    for (;;) {
      const now = await look(remote).catch(() => undefined)
      if (now?.offline) return ". The machine is offline, and the agent stops there once it is back."
      if (!now?.stopping || one.say || Date.now() > until || this.all.get(local) !== one) return ", and the agent stopped."
      await sleep(500, undefined, { signal: this.left })
    }
  }

  private whatBegan = async (prompt: string) =>
    (await ask((access) => arrived(access, prompt)).catch(() => undefined))
      ? ", and the agent stopped."
      : ". Your prompt didn't, so no agent began with it."

  /** Has a prompt go only after the stop before it, if that is still on its way. `say` adds to its answer. */
  async before(local: string, over: AbortSignal, say?: (text: string) => void) {
    const end = Date.now() + LONGEST_WAIT
    try {
      for (let one = this.all.get(local); one; one = this.all.get(local)) {
        if (say) one.say = say
        // By the clock, because timers stand still while the computer sleeps.
        if (Date.now() > end) throw Object.assign(new Error(WAITS), { stack: WAITS })
        await sleep(100, undefined, { signal: over })
      }
    } finally {
      const one = this.all.get(local)
      if (one && one.say === say) delete one.say
    }
  }

  /** Forgets what someone stopped in a session, by default because that is gone. */
  async forget(local: string, one = this.all.get(local)) {
    if (one && this.all.get(local) !== one) return
    await this.context.storage.remove(keyOf(local)).catch((error) => console.error("swarm: stop", error))
    if (this.all.get(local) === one) this.all.delete(local)
  }

  private keep = (local: string, { kept }: Waiting) => this.context.storage.set(keyOf(local), kept)

  private async version() {
    const account = await load()
    return account && versionAt(account.server)
  }

  private isTooOld = async () => ((await this.version()) ?? REPEATS_STOPS) < REPEATS_STOPS

  private async sayNotYet(local: string, one: Waiting) {
    if (one.kept.told || this.all.get(local) !== one) return
    one.kept.told = true
    await this.say(local, one, NOT_YET, true)
    await this.keep(local, one)
  }

  /** Says what became of it, once. */
  private async end(local: string, one: Waiting, text: string) {
    // The person stopped it once more, and that counts now.
    if (this.all.get(local) !== one) return
    // OpenCode can run this for another folder too, which was faster then.
    const stored = (await this.context.storage.get(keyOf(local))) as Kept | undefined
    if (text && stored?.at === one.kept.at) await this.say(local, one, text)
    await this.forget(local, one)
  }

  private async say(local: string, { kept, say }: Waiting, text: string, waits = false) {
    if (say) return say(text)
    const { session } = this.context
    const sessionID = local as never
    try {
      const messages = await session.context({ sessionID })
      const last = messages.findLast(({ type }) => type === "user")
      // While the server is away, nobody can say what else didn't arrive. What comes later does.
      const swarm: Line = { goesOn: true, says: text, ...(waits && { waits }), ...((waits || !kept.remote) && last && { after: last.id }) }
      await session.synthetic({
        sessionID,
        // The same one counts once.
        id: messageId(`${local}/${kept.at}/${waits ? "waits" : "over"}`) as never,
        text,
        description: YOUR_STOP,
        metadata: { swarm },
        resume: true,
      })
    } catch (error) {
      // Such as because someone deleted it.
      console.error("swarm: stop", error)
    }
  }
}
