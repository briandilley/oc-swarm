// Tells a local chat what became of the plan that it proposed. It compares the plan with what the chat
// heard before, so after a while without OpenCode it hears the newest state, and not all that led there.

import type { Plugin } from "@opencode/plugin"
import { createHash } from "node:crypto"

import { load } from "./account.ts"
import type { Conversation, Item } from "./conversation.ts"
import { Link, Pace } from "./link.ts"
import { nameOf as nameOfPlan, waits } from "./planned.ts"
import { cut, lastWords, marked, nameOf, reach, read, stateOf, STOPPED } from "./remote.ts"
import { type Plan, plan as planWith, type PlanTask, Problem, type Session } from "./server.ts"
import { inLine, visible } from "./text.ts"

/** What stands before the prompts of a local agent, so that people can tell them from their own. */
export const FROM_AGENT = "Written by the agent in a local OpenCode chat:"

/** How often to look, in milliseconds, like all times here. */
const OFTEN = 5_000
const LONGEST_REST = 60_000
/** How long something has to last that often passes by itself, such as a question that the person answers. */
const LASTS = 30_000
/** A plan waits for a day at most, and then runs for a day at most. */
const LONGEST = 3 * 24 * 60 * 60_000
/** How much of what an agent wrote last goes into the chat, in characters. */
const MOST_WORDS = 1_000
const PLANS = "plan/"

/** A plan whose chat still hears about it. */
type Followed = {
  chat: string
  /** The folder of that chat. OpenCode has one of these for each folder. */
  folder: string
  /** Where the person was signed in. */
  account: string
  at: number
  /** What the chat heard last about each task, by its position. */
  told: Record<string, string>
  /** How often it heard something, so that the same can happen twice. */
  times: number
}

/** What a task of a plan does, for its chat. */
export type Now = {
  /** Tells it apart from what the chat heard before. Empty while there is nothing to tell. */
  key: string
  /** Its agent does nothing more by itself, and doesn't wait for the person either. */
  over: boolean
  /** It may pass by itself. */
  passes?: boolean
  /** For the person, after the name of the task. */
  short: string
  /** For the local agent. */
  text: string
}
const AT_WORK: Now = { key: "", over: false, short: "", text: "" }

export class Updates {
  private readonly context: Plugin.Context
  private readonly left: AbortSignal
  private readonly followed = new Map<string, Followed>()
  /** Each of them, as it was last. */
  private readonly plans = new Map<string, Plan>()
  /** Since when something lasts that may pass. */
  private readonly since = new Map<string, { key: string; at: number }>()
  /** What agents wrote, and which state of their sessions that belongs to. */
  private readonly read = new Map<string, { when: string; conversation: Conversation }>()
  /** One after the other, so that nothing is told twice. */
  private last: Promise<unknown> = Promise.resolve()
  /** Runs for the sessions of a plan that its chat hears about. */
  private readonly known: (chat: string, sessions: string[]) => void

  constructor(context: Plugin.Context, left: AbortSignal, known: (chat: string, sessions: string[]) => void) {
    this.context = context
    this.left = left
    this.known = known
  }

  /** Goes on with the plans from before OpenCode started. */
  async begin() {
    let after: string | undefined
    do {
      const page = await this.context.storage.scan({ prefix: PLANS, ...(after ? { after } : {}) })
      for (const { key, value } of page.entries) {
        const [id, one] = [key.slice(PLANS.length), value as Followed]
        if (one.at < Date.now() - LONGEST) await this.context.storage.remove(key)
        else if (one.folder === this.context.location.directory) this.followed.set(id, one)
      }
      after = page.next
    } while (after && !this.left.aborted)
    const link = new Link(() => {})
    // A laptop that slept looks at once.
    link.watchClock(this.left)
    const pace = new Pace(link, OFTEN, LONGEST_REST)
    let worked = true
    while (!this.left.aborted) {
      await pace.rest(worked, this.left)
      worked = true
      for (const id of [...this.followed.keys()]) worked = (await this.look(id)) && worked
    }
  }

  /** Has a chat hear about a plan from now on. */
  async follow(id: string, chat: string) {
    const account = await whereSignedIn()
    if (!account || this.followed.has(id)) return
    const one: Followed = { chat, folder: this.context.location.directory, account, at: Date.now(), told: {}, times: 0 }
    this.followed.set(id, one)
    await this.save(id, one)
  }

  /** The newest plan of a chat that isn't over. */
  async of(chat: string): Promise<Plan | undefined> {
    const mine = [...this.followed].filter(([, one]) => one.chat === chat).sort(([, a], [, b]) => b.at - a.at)
    for (const [id] of mine) {
      if (!this.plans.has(id)) await this.look(id)
      const plan = this.plans.get(id)
      if (plan && !plan.endedAt) return plan
    }
  }

  /** Tells the chat now what is new. Says whether the server could be asked. */
  look(id: string): Promise<boolean> {
    return this.inTurn(async () => {
      const one = this.followed.get(id)
      if (!one || this.left.aborted) return true
      try {
        await this.compare(id, one)
        return true
      } catch (error) {
        if (error instanceof Problem && error.status === 404) await this.forget(id)
        else if (!(error instanceof Problem)) console.error("swarm: updates", error)
        return error instanceof Problem && !error.passes
      }
    })
  }

  /** The local agent just read a session itself, so the chat doesn't have to hear the same again. */
  heard(session: Session, conversation: Conversation): Promise<unknown> {
    return this.inTurn(async () => {
      for (const [id, { tasks }] of this.plans) {
        const position = tasks.findIndex((task) => task.session?.id === session.id)
        const one = this.followed.get(id)
        const now = stateNow({ ...tasks[position]!, session }, conversation)
        if (position < 0 || !one || !now.over) continue
        one.told[position] = now.key
        await this.save(id, one)
      }
    })
  }

  private async compare(id: string, one: Followed) {
    if ((await whereSignedIn()) !== one.account || !(await this.isHere(one.chat))) return
    const plan = await reach((access) => planWith(access, id))
    this.plans.set(id, plan)
    if (waits(plan)) return
    this.known(one.chat, plan.tasks.flatMap(({ session }) => (session ? [session.id] : [])))
    if (plan.endedAt) return this.finish(id, one, plan)
    const all = await Promise.all(plan.tasks.map((task) => this.stateOf(task)))
    const news = all.flatMap((now, position) => (this.isNew(id, one, position, now) ? [{ now, position }] : []))
    // Whatever waits for the person says so where they are, and the local agent couldn't do anything about it.
    // Nobody has to hear what came of an agent that they just stopped themselves.
    const wakes = all.every(({ over }) => over) && news.some(({ now }) => now.over && !now.key.startsWith("stopped"))
    for (const [at, { now, position }] of news.entries()) {
      const isLast = at === news.length - 1
      await this.tell(id, one, `${position}`, now.key, this.about(plan, position, now, wakes && isLast), wakes && isLast)
    }
    await this.forgetPassed(id, one, all)
  }

  /** What the chat hears once a plan is over: what it hasn't heard yet of what was done or is missing, and why it ended. */
  private async finish(id: string, one: Followed, plan: Plan) {
    // They stop first.
    if (plan.tasks.some(({ session }) => session?.stopping && !session.offline)) return
    const all = plan.approvedAt ? await Promise.all(plan.tasks.map((task) => this.stateOf(task))) : []
    // Whoever ended it knows that its agents stopped.
    const byHand = plan.endedBecause === "owner" || plan.endedBecause === "agent"
    const counts = ({ key }: Now) => key.startsWith("done") || (!byHand && key.startsWith("failed"))
    for (const [position, now] of all.entries())
      if (counts(now) && one.told[position] !== now.key)
        await this.tell(id, one, `${position}`, now.key, this.about(plan, position, now, false), false)
    const why = plan.endedBecause && ENDED[plan.endedBecause]
    // The local agent ended it itself otherwise.
    if (why) {
      const said = { text: `${intro(id)}\n${why.text}`, description: `${nameOfPlan(plan)}: ${why.short}` }
      await this.tell(id, one, "plan", "ended", said, false)
    }
    await this.forget(id)
  }

  private isNew(id: string, one: Followed, position: number, { key, passes }: Now) {
    const at = `${id}/${position}`
    const before = this.since.get(at)
    if (before?.key !== key) this.since.set(at, { key, at: Date.now() })
    if (!key || one.told[position] === key) return false
    return !passes || (before?.key === key && Date.now() - before.at >= LASTS)
  }

  /** Something that passed and comes again is new. */
  private async forgetPassed(id: string, one: Followed, all: Now[]) {
    let changed = false
    for (const [position, { key }] of all.entries()) {
      if (key || !PASSING.has(one.told[position] ?? "")) continue
      delete one.told[position]
      changed = true
    }
    if (changed) await this.save(id, one)
  }

  private about(plan: Plan, position: number, { short, text }: Now, wakes: boolean) {
    const { title, machineName, session } = plan.tasks[position]!
    const name = `${nameOf(title)} on ${nameOf(machineName)}${session ? `, session ${session.id}` : ""}`
    const parts = [intro(plan.id), marked(`${name}: ${text}`), ...(wakes ? [ALL_DONE] : [])]
    return { text: parts.join("\n"), description: `${inLine(title)} on ${inLine(machineName)} ${short}` }
  }

  private async tell(
    id: string,
    one: Followed,
    what: string,
    key: string,
    said: { text: string; description: string },
    resume: boolean,
  ) {
    // The same if OpenCode ends before it noted that the chat has it. Then it adds nothing.
    const hash = createHash("sha256").update(JSON.stringify([id, what, key, one.times])).digest("hex")
    await this.context.session.synthetic({
      sessionID: one.chat as never,
      id: `msg_${hash.slice(0, 26)}` as never,
      ...said,
      metadata: { swarm: { plan: id } },
      // Without this, it waits for the next prompt, or for the next step of an agent at work.
      resume,
    })
    one.told[what] = key
    one.times += 1
    await this.save(id, one)
  }

  private async stateOf(task: PlanTask): Promise<Now> {
    const { session } = task
    if (session?.state !== "idle") return stateNow(task)
    const when = JSON.stringify([session.activeAt, session.stoppedBecause, session.stoppedNote])
    const before = this.read.get(session.id)
    if (before?.when === when) return stateNow(task, before.conversation)
    const conversation = await read(session.id, this.left)
    this.read.set(session.id, { when, conversation })
    return stateNow(task, conversation)
  }

  /** Deleted chats hear nothing, and neither do those that another folder looks after. */
  private async isHere(chat: string) {
    const found = await this.context.session.get({ sessionID: chat as never }).catch(() => undefined)
    return found?.location.directory === this.context.location.directory
  }

  private save = (id: string, one: Followed) => this.context.storage.set(PLANS + id, { ...one, told: { ...one.told } })

  private async forget(id: string) {
    for (const { session } of this.plans.get(id)?.tasks ?? []) if (session) this.read.delete(session.id)
    for (const at of [...this.since.keys()]) if (at.startsWith(`${id}/`)) this.since.delete(at)
    this.followed.delete(id)
    this.plans.delete(id)
    await this.context.storage.remove(PLANS + id)
  }

  private inTurn<T>(run: () => Promise<T>): Promise<T> {
    const mine = this.last.then(run)
    this.last = mine.catch(() => {})
    return mine
  }
}

async function whereSignedIn() {
  const account = await load()
  return account && JSON.stringify([account.server, account.username])
}

const intro = (plan: string) => `An update from the swarm on the plan ${plan}. The person didn't write this.`
const ALL_DONE =
  "No agent of this plan is at work any more. Tell the person in a few words what came of it, and what is " +
  "missing if one of them couldn't finish. remote_read has more. " +
  "If nothing is left to do, end the plan with remote_plan_end."

/** Why a plan ended, for the local agent and for the person. */
const ENDED: Partial<Record<NonNullable<Plan["endedBecause"]>, { text: string; short: string }>> = {
  refused: { text: "The person refused it, so nothing started. Ask them what to change before you propose another one.", short: "you refused it" },
  expired: { text: "Nobody approved it for a day, so nothing started.", short: "nobody approved it for a day" },
  owner: { text: "The person ended it, and its agents stopped.", short: "you ended it" },
  time: { text: "Its time was over, and its agents stopped.", short: "its time was over" },
  restored: { text: "The server was restored from a backup, which ends all plans.", short: "it ended, because the server was restored" },
}

/** The keys of what may pass by itself. */
const PASSING = new Set(["waits", "offline", "problem", "asks"])

/** What its owner chose or what it asked, that its sandbox slept, and what its subagents ran, say nothing about whether an agent finished. */
const NO_WORK = new Set<Item["kind"]>(["model", "question", "without-asking", "woke", "unasked"])

/** What a task does. An idle one needs the conversation of its session. */
export function stateNow({ session, state, problem }: PlanTask, conversation?: Conversation): Now {
  if (!session) {
    if (state === "started") return { key: "deleted", over: true, short: "was deleted", text: "Its session was deleted." }
    if (state === "failed") return { key: "failed", over: true, short: "couldn't start", text: `It can't start. ${visible(problem)}` }
    if (!problem) return AT_WORK
    return { key: "waits", over: false, passes: true, short: "can't start yet", text: `It can't start yet. ${visible(problem)}` }
  }
  const text = visible(stateOf(session))
  if (session.endedBecause) return { key: "ended", over: true, short: "can't continue", text }
  if (session.offline) return { key: "offline", over: false, passes: true, short: "is offline", text }
  if (session.stopping || session.behind) return AT_WORK
  if (session.problem) return { key: "problem", over: false, passes: true, short: "can't work right now", text }
  if (session.state === "asking") return { key: "asks", over: false, passes: true, short: "needs your answer", text }
  if (session.state === "notCloned") return { key: "notCloned", over: true, short: "couldn't clone its repository", text }
  if (session.state !== "idle" || !conversation) return AT_WORK
  const { items, working } = conversation
  const { stoppedBecause, stoppedNote } = session
  const last = items.findLast(({ kind }) => !NO_WORK.has(kind))
  // The server also gives a reason to stop when nothing was stopped, such as a limit that the last reply
  // reached. That comes and goes, so only the conversation says whether the agent finished.
  const isDone = !working && (last?.kind === "text" || last?.kind === "thinking" || last?.kind === "tool")
  const isUnread = last?.kind === "prompt" && last.dropped === undefined
  // It may have gone on since the server said so.
  if (!isDone && (working || isUnread) && !stoppedBecause && !stoppedNote) return AT_WORK
  const prompt = items.findLast(({ kind }) => kind === "prompt")?.id ?? ""
  const words = lastWords(conversation).trim()
  const more = personWrote(conversation)
    ? `\n${PERSON_WROTE}`
    : words && `\nIt wrote last:\n${cut(words, MOST_WORDS)}`
  if (isDone) {
    const doneText = stoppedBecause ? `It is done. ${visible(stoppedBecause)}` : text
    return { key: `done:${prompt}`, over: true, short: "is done", text: `${doneText}${more}` }
  }
  const trouble = last?.kind === "ended" ? last.problem : undefined
  // Someone stopped it, and knows that. Older servers don't say who.
  if (stoppedNote || (!stoppedBecause && !trouble))
    return { key: `stopped:${prompt}`, over: true, short: "stopped", text: `${STOPPED}${more}` }
  return {
    key: `failed:${prompt}`,
    over: true,
    // It may still say more, or go on.
    ...(working && { passes: true }),
    short: "couldn't finish",
    text: `${stoppedBecause ? text : `It couldn't go on. ${visible(trouble ?? "")}`}${more}`,
  }
}

const PERSON_WROTE = "The person wrote to this agent themselves, so what it says isn't here. If you need it, remote_read asks them."

/**
 * Whether the person wrote to an agent of a plan. What they talk about there is theirs. This needs the
 * whole conversation. With only the end of it, as from `newest`, it would let some of that through.
 */
export const personWrote = ({ items }: Conversation) =>
  items
    .filter((item) => item.kind === "prompt" && item.from === undefined)
    // The first one is in the plan.
    .slice(1)
    .some((item) => item.kind === "prompt" && !item.text.startsWith(FROM_AGENT))
