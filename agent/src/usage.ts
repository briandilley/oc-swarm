// What agents used, as OpenCode's log of each session has it. The server asks for that in
// portions, and says how far it got in each log. So nothing is counted twice, whoever of them
// starts again.

import type { ExperimentalSessionLogOutput } from "@opencode/client/effect/api"
import type { Plugin } from "@opencode/plugin/effect/plugin"
import type { Model, OpenCode, Session } from "@opencode/sdk/effect"
import { Effect, Semaphore, Stream } from "effect"

import { PROVIDER as CLAUDE } from "./claude-context"
import { connectionOf } from "./connections"
import { rootOf } from "./questions"

/** The number of the last event of each log that the server has counted. */
export type Counted = Record<string, number>

/** One answer of an AI service. */
export type Used = {
  /** In milliseconds since 1970, like all times here. */
  at: number
  /** Missing if it is no connection of the server. */
  connection: string | null
  plan: boolean
  /** Missing if nobody knows any more. */
  model: string | null
  input: number
  output: number
  reasoning: number
  cacheRead: number
  cacheWrite: number
  /** In US dollars. 0 if OpenCode has no price. */
  cost: number
  /** It ended early, so the service never said what it used. */
  unfinished: boolean
}

/** A portion of what the server hasn't counted yet. */
export type Portion = {
  counted: Counted
  used: Used[]
  /** When the agent worked, without its subagents, because it mostly waits for those. */
  worked: { from: number; to: number }[]
  tools: { at: number; result: "ran" | "failed" | "refused" }[]
  /** Whether to ask again right away. */
  more: boolean
}

/** What to remember of a log to understand what comes next in it. */
type Cursor = {
  /** The number and time of the last event that this has seen. */
  number: number
  last: number
  /** The model that answers right now, and whether it said anything yet. */
  answering?: { model: Model.Ref; heard: boolean }
  /** The one that answered last. */
  model?: Model.Ref
  /** Until when the work of the agent is counted. Missing while it doesn't work. */
  since?: number
}

/** The server takes no more than this at once either. */
const MOST_ITEMS = 500
const MOST_LOGS = 100
/** Of one session. Those of further subagents aren't counted. */
const MOST_LOGS_EVER = 2000
/** The server waits 20 seconds. */
const LONGEST_READ = 5_000
/** What OpenCode says about a tool that its owner refused without a reason. */
const DECLINED = "The user declined this tool call"

const STARTED = Date.now()

export class Usage {
  private readonly reading = Semaphore.makeUnsafe(1)
  private readonly cursors = new Map<string, Cursor>()
  /** The last event of each log, when this last looked. */
  private readonly ends = new Map<string, number>()
  /** Logs with something new since then. */
  private readonly changed = new Set<string>()
  /** The models that were asked last for something other than an answer. */
  private readonly asked = new Map<string, Model.Ref>()

  /** Says which sessions used something. */
  watch = (opencode: OpenCode.Interface, tell: (session: Session.ID) => void) =>
    Stream.runForEach(
      opencode.events.subscribe({
        types: [
          "session.step.ended",
          "session.step.failed",
          // Titles and summaries only announce themselves with this.
          "session.usage.updated",
          "session.execution.succeeded",
          "session.execution.failed",
          "session.execution.interrupted",
        ],
      }),
      (event) => {
        if (!("data" in event) || !("sessionID" in event.data)) return Effect.void
        const { sessionID } = event.data
        this.changed.add(sessionID)
        // It may just have been deleted.
        return rootOf(opencode, sessionID).pipe(Effect.map(tell), Effect.ignore)
      },
    )

  /** Reads on after what the server counted, in a session and its subagents. */
  read = (opencode: OpenCode.Interface, tree: Session.ID[], counted: Counted) =>
    // Two at once would each get a part of what the other one counts.
    this.reading.withPermit(this.readOn(opencode, tree, counted))

  private readOn = (opencode: OpenCode.Interface, [root, ...subagents]: Session.ID[], counted: Counted) =>
    Effect.gen({ self: this }, function* () {
      const portion: Portion = { counted: {}, used: [], worked: [], tools: [], more: false }
      const until = Date.now() + LONGEST_READ
      const isFull = () =>
        portion.used.length + portion.worked.length + portion.tools.length >= MOST_ITEMS || Date.now() > until
      let room = MOST_LOGS_EVER - Object.keys(counted).length
      // The session itself comes last. So once all of its log is counted, everything is.
      for (const id of root ? [...subagents, root] : []) {
        const after = counted[id] ?? 0
        if (this.ends.get(id) === after && !this.changed.has(id)) continue
        if (!(id in counted) && id !== root && room-- <= 1) continue
        if (isFull() || Object.keys(portion.counted).length >= MOST_LOGS) {
          portion.more = true
          break
        }
        this.changed.delete(id)
        // Most have nothing new after a restart. Reading all of those again would take long.
        if (!(yield* hasMore(opencode, id, after))) {
          this.ends.set(id, after)
          continue
        }
        const known = this.cursors.get(id)
        // Or the server didn't get what this read before, so it starts over.
        const cursor = known && known.number <= after ? known : { number: 0, last: 0 }
        this.cursors.set(id, cursor)
        yield* opencode.experimental.session.log({ sessionID: id, after: cursor.number as never, follow: false }).pipe(
          Stream.takeUntil((event) => {
            if (!("durable" in event)) return false
            this.take(event, id, cursor, event.durable.seq > after ? portion : undefined, id === root)
            return isFull()
          }),
          Stream.runDrain,
        )
        if (cursor.number > after) portion.counted[id] = cursor.number
        if (isFull()) {
          this.changed.add(id)
          portion.more = true
          break
        }
        this.ends.set(id, cursor.number)
      }
      return portion
    })

  forget = (sessions: string[]) => {
    for (const id of sessions) {
      this.cursors.delete(id)
      this.ends.delete(id)
      this.changed.delete(id)
      for (const source of ["title", "compaction"]) this.asked.delete(`${source} ${id}`)
    }
  }

  /** Without a portion, this only follows what happened. */
  private take(
    event: Extract<ExperimentalSessionLogOutput, { durable: unknown }>,
    id: string,
    cursor: Cursor,
    portion: Portion | undefined,
    isRoot: boolean,
  ) {
    const at = event.created
    const add = (model: Model.Ref | undefined, name: string | null, used: Pick<Used, "unfinished"> & Tokens) =>
      portion?.used.push({
        at,
        connection: (model && connectionOf(model.providerID)) ?? null,
        plan: model?.providerID === CLAUDE,
        model: name,
        input: Math.round(used.tokens?.input ?? 0),
        output: Math.round(used.tokens?.output ?? 0),
        reasoning: Math.round(used.tokens?.reasoning ?? 0),
        cacheRead: Math.round(used.tokens?.cache.read ?? 0),
        cacheWrite: Math.round(used.tokens?.cache.write ?? 0),
        cost: used.cost ?? 0,
        unfinished: used.unfinished,
      })
    /** The daemon ended before OpenCode saved how an answer did. */
    const endAnswer = () => {
      if (cursor.answering) add(cursor.answering.model, cursor.answering.model?.id ?? null, { unfinished: true })
      delete cursor.answering
    }
    /** Counts the time up to then. */
    const work = (to: number) => {
      if (isRoot && cursor.since !== undefined && to > cursor.since) portion?.worked.push({ from: cursor.since, to })
      if (cursor.since !== undefined) cursor.since = Math.max(cursor.since, to)
    }
    switch (event.type) {
      case "session.execution.started":
        // Without an end before, the daemon ended while the agent worked.
        work(cursor.last)
        cursor.since = at
        break
      case "session.execution.interrupted":
        // The daemon may have been gone in between. Then nobody worked.
        work(cursor.last < STARTED ? cursor.last : at)
        delete cursor.since
        endAnswer()
        break
      case "session.execution.succeeded":
      case "session.execution.failed":
        work(at)
        delete cursor.since
        endAnswer()
        break
      case "session.step.started":
        cursor.model = event.data.model
        cursor.answering = { model: event.data.model, heard: false }
        break
      case "session.step.first-token":
        if (cursor.answering) cursor.answering.heard = true
        break
      case "session.step.ended":
      case "session.step.failed": {
        const { tokens, cost } = event.data
        const { model, heard } = cursor.answering ?? { model: cursor.model, heard: false }
        // A service that refused to answer used nothing.
        const unfinished = event.type === "session.step.failed" && !tokens && (heard || event.data.error.type === "aborted")
        if (tokens || unfinished) add(model, model?.id ?? null, { tokens, cost, unfinished })
        delete cursor.answering
        if (event.type === "session.step.ended") work(at)
        break
      }
      case "session.usage.recorded": {
        // The log doesn't say which model that was, and it can be a smaller one.
        const { source, tokens, cost } = event.data
        const model = this.asked.get(`${source} ${id}`)
        add(model ?? cursor.model, model?.id ?? null, { tokens, cost, unfinished: false })
        break
      }
      case "session.tool.success":
        portion?.tools.push({ at, result: "ran" })
        break
      case "session.tool.failed": {
        const { type, message } = event.data.error
        const refused = type === "permission.rejected" || (type === "aborted" && message === DECLINED)
        // One that was stopped ran too.
        portion?.tools.push({ at, result: refused ? "refused" : type === "aborted" ? "ran" : "failed" })
        break
      }
    }
    cursor.number = event.durable.seq
    cursor.last = at
  }

  readonly plugin: Plugin = {
    id: "swarm-usage",
    effect: ({ session }) =>
      Effect.gen({ self: this }, function* () {
        const note = (source: string) => (event: { readonly sessionID: Session.ID; readonly model: Model.Ref }) =>
          Effect.sync(() => void this.asked.set(`${source} ${event.sessionID}`, event.model))
        yield* session.hook("title", note("title"))
        yield* session.hook("compaction", note("compaction"))
      }),
  }
}

const hasMore = (opencode: OpenCode.Interface, sessionID: Session.ID, after: number) =>
  opencode.experimental.session.log({ sessionID, after: after as never, follow: false }).pipe(
    Stream.filter((event) => "durable" in event),
    Stream.take(1),
    Stream.runCount,
    Effect.map((count) => count > 0),
  )

type Tokens = {
  tokens?: { input: number; output: number; reasoning: number; cache: { read: number; write: number } } | undefined
  cost?: number | undefined
}
