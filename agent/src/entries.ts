// What the server keeps of a session, and shows. OpenCode's own log has more, and
// changes with its versions.

import type { ExperimentalSessionLogOutput } from "@opencode/client/effect/api"

import type { FileEntry } from "./files"
import { WITHOUT } from "./refusals"

/** From another agent of the same plan, whose task is `from`. */
export type Message = { from: string; text: string }

/** After `retry`, the server takes most kinds for a sign that the agent goes on. One that isn't the agent's own work, such as `title`,
 * has to be left out in the view `sessions_at_work`. */
export type Entry =
  /** With `message` if another agent wrote it. The text says so too, for those who don't know that. */
  | { type: "prompt"; id: string; text: string; message?: Message; files?: FileEntry[] }
  | { type: "title"; title: string }
  /** With `after` if commands in the background ended, and that woke the agent. */
  | { type: "started"; after?: string[] }
  | { type: "ended"; problem?: string; stopped?: true }
  /** The service failed, and the agent will ask it again. With `pictures`, without those. */
  | { type: "retry"; problem: string; pictures?: true }
  | { type: "text" | "thinking"; id: string; text: string }
  /** The agent chose a tool. What to do with it follows. With the texts that it began before and that aren't finished
   * yet, because some services only end those after the tools. Each of them still gets an entry, also an empty one. */
  | { type: "tool"; id: string; name: string; follows?: string[] }
  | { type: "input"; id: string; input: unknown }
  | { type: "result"; id: string; failed: boolean; text: string }
  /** A prompt was taken back before the agent read it. */
  | { type: "dropped"; id: string }

/** Something the agent only does once its owner allows it. */
export type Question = {
  type: "asks"
  id: string
  /** The tool that waits. A subagent's tools aren't part of the session. */
  tool: string
  name: string
  /** Exactly what the tool will do. */
  input: unknown
  /** What it may do without asking if this is allowed for the session. */
  similar: string[]
  subagent: boolean
}

/** Its owner answered, or the agent doesn't wait for it any more. */
export type Settled = { type: "settled"; id: string; answer: Answer | "none"; reason?: string }

export type Answer = "once" | "session" | "refuse"

export const LONGEST_TEXT = 100_000

/** The same for the parts of a text while it is written and for all of it. */
export const textID = (type: "text" | "thinking", data: { assistantMessageID: string; ordinal: number }) =>
  `${type}-${data.assistantMessageID}-${data.ordinal}`

/** Keeps the IDs of the texts that aren't finished, in the order in which the agent began them. */
export function keepOpen(open: Set<string>, event: ExperimentalSessionLogOutput) {
  switch (event.type) {
    case "session.text.started":
      return void open.add(textID("text", event.data))
    case "session.reasoning.started":
      return void open.add(textID("thinking", event.data))
    case "session.text.ended":
      return void open.delete(textID("text", event.data))
    case "session.reasoning.ended":
      return void open.delete(textID("thinking", event.data))
    // The agent writes them again, or never does.
    case "session.retry.scheduled":
    case "session.execution.started":
      return open.clear()
  }
}

/** Services may use the same ID again in another reply. */
export const toolID = (data: { assistantMessageID: string; id: string }) => `${data.assistantMessageID}-${data.id}`

/** How services say that a conversation is too long. Each has words of its own. What this
 * doesn't know stays as it is, because a wrong reason is worse than one in the service's words. */
const TOO_LONG = [
  /context[_ ]length|context[_ ]window|context limit|configured context size/i,
  /(?:prompt|input) (?:is )?too long|prompt exceeds max length|maximum prompt length/i,
  /input token count.*exceeds|input length.*exceeds|reduce the length of the messages/i,
]
/** These are about how fast an agent asks, or how much it may answer. */
const OTHER_LIMITS = /per (?:second|minute|hour|day)|please wait|rate[ -]?limit|throttl|max[_ ]tokens must/i
/** When nothing is left that OpenCode could leave out. It has the same type as other failures. */
const CANT_SHORTEN = "The compaction request cannot be reduced further"

/** OpenCode only names the ID of the plan or connection, which means nothing to people. */
const GONE = "Model unavailable: "

export type Problem = { type: string; message: string }

/** Whether OpenCode or the service says that the conversation is too long, and nothing else. */
const isTooLong = ({ type, message }: Problem) =>
  message.startsWith(CANT_SHORTEN) ||
  (type === "provider.invalid-request" && TOO_LONG.some((words) => words.test(message)) && !OTHER_LIMITS.test(message))

/**
 * OpenCode sums up a conversation that is too long by itself. This is for when that fails.
 * `unsummed` says why, which can be something else, such as a service that is down.
 */
function inPlainWords(problem: Problem, unsummed: Problem | undefined) {
  const { type, message } = problem
  if (isTooLong(problem)) {
    if (unsummed && !isTooLong(unsummed))
      return (
        "This conversation is too long for this model. OpenCode tried to sum it up, and that failed. " +
        `Send your prompt again later, or choose another model. The reason was: ${unsummed.message}`
      )
    return (
      "This conversation is too long for this model, and OpenCode couldn't shorten it enough. " +
      `Choose another model that takes more, or start a new session. It said: ${message}`
    )
  }
  if (type === "compaction.failed")
    return (
      "OpenCode has to sum up this conversation before it can go on with this model, and that failed. " +
      `Send your prompt again, or choose another model. It said: ${message}`
    )
  if (message.startsWith(GONE))
    return (
      "This model isn't available on this machine. Its plan may be signed out, or its AI connection removed. " +
      "Sign in again or choose another model, then send your prompt again."
    )
  return message
}

type Contents = readonly ({ type: "text"; text: string } | { type: "file"; name?: string | undefined })[]

const plain = (contents: Contents = []) =>
  contents.map((part) => (part.type === "text" ? part.text : `[${part.name ?? "file"}]`)).join("\n")

/**
 * `redact` removes keys. That comes before cutting a text, which could leave half of one.
 * `unsummed` is why OpenCode couldn't sum up the conversation in this turn, if it tried, and `open` has the texts
 * that the agent hasn't finished.
 */
export function toEntry(
  event: ExperimentalSessionLogOutput,
  redact: (text: string) => string,
  unsummed?: Problem,
  open: ReadonlySet<string> = new Set(),
): Entry | undefined {
  const cut = (long: string) => {
    const text = redact(long)
    return text.length > LONGEST_TEXT ? `${text.slice(0, LONGEST_TEXT)}\n[cut]` : text
  }
  switch (event.type) {
    case "session.inbox.enqueued": {
      const { inboxID, item } = event.data
      if (item.type !== "user") return undefined
      const { files, message } = (item.payload.metadata ?? {}) as { files?: FileEntry[]; message?: Message | null }
      const text = cut(item.payload.text)
      const shown = message && { from: cut(message.from), text: cut(message.text) }
      return { type: "prompt", id: inboxID, text, ...(shown && { message: shown }), ...(files?.length && { files }) }
    }
    case "session.inbox.cancelled":
      return { type: "dropped", id: event.data.inboxID }
    case "session.renamed":
      return { type: "title", title: redact(event.data.title).slice(0, 200) }
    case "session.execution.started":
      return { type: "started" }
    case "session.execution.succeeded":
      return { type: "ended" }
    case "session.execution.failed":
      return { type: "ended", problem: cut(inPlainWords(event.data.error, unsummed)) }
    case "session.execution.interrupted":
      return event.data.reason === "user"
        ? { type: "ended", stopped: true }
        : { type: "ended", problem: "The agent was interrupted." }
    case "session.retry.scheduled": {
      const { message } = event.data.error
      if (!message.startsWith(WITHOUT)) return { type: "retry", problem: cut(message) }
      return { type: "retry", problem: cut(message.slice(WITHOUT.length)), pictures: true }
    }
    case "session.text.ended":
      return { type: "text", id: textID("text", event.data), text: cut(event.data.text) }
    // Also if it is empty, because a tool may wait for it.
    case "session.reasoning.ended":
      return { type: "thinking", id: textID("thinking", event.data), text: cut(event.data.text) }
    case "session.tool.input.started":
      return { type: "tool", id: toolID(event.data), name: event.data.name, ...(open.size && { follows: [...open] }) }
    case "session.tool.called": {
      const short = JSON.stringify(event.data.input, (_, value) => (typeof value === "string" ? cut(value) : value))
      return { type: "input", id: toolID(event.data), input: JSON.parse(short) }
    }
    case "session.tool.success":
    case "session.tool.failed": {
      const failed = event.type === "session.tool.failed"
      const text = failed ? event.data.error.message : plain(event.data.content)
      return { type: "result", id: toolID(event.data), failed, text: cut(text) }
    }
  }
  return undefined
}
