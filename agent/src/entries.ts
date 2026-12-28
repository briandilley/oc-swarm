// What the server keeps of a session, and shows. OpenCode's own log has more, and
// changes with its versions.

import type { ExperimentalSessionLogOutput } from "@opencode/client/effect/api"

import type { FileEntry } from "./files"
import { WITHOUT } from "./refusals"

export type Entry =
  | { type: "prompt"; id: string; text: string; files?: FileEntry[] }
  | { type: "title"; title: string }
  | { type: "started" }
  | { type: "ended"; problem?: string; stopped?: true }
  /** The service failed, and the agent will ask it again. With `pictures`, without those. */
  | { type: "retry"; problem: string; pictures?: true }
  | { type: "text" | "thinking"; id: string; text: string }
  /** The agent chose a tool. What to do with it follows. */
  | { type: "tool"; id: string; name: string }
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

/** Services may use the same ID again in another reply. */
export const toolID = (data: { assistantMessageID: string; id: string }) => `${data.assistantMessageID}-${data.id}`

/** How services say that a conversation is too long. Each has words of its own. */
const TOO_LONG = /context[_ ](?:length|window|limit)|prompt (?:is )?too long|input is too long|too many tokens|token limit/i

/** OpenCode shortens a conversation that is too long by itself. This is for when even that fails. */
function inPlainWords({ type, message }: { type: string; message: string }) {
  if (type !== "compaction.failed" && !TOO_LONG.test(message)) return message
  return (
    "This conversation is too long for this model, and OpenCode couldn't shorten it enough. " +
    `Choose another model that takes more, or start a new session. It said: ${message}`
  )
}

type Contents = readonly ({ type: "text"; text: string } | { type: "file"; name?: string | undefined })[]

const plain = (contents: Contents = []) =>
  contents.map((part) => (part.type === "text" ? part.text : `[${part.name ?? "file"}]`)).join("\n")

/** `redact` removes keys. That comes before cutting a text, which could leave half of one. */
export function toEntry(event: ExperimentalSessionLogOutput, redact: (text: string) => string): Entry | undefined {
  const cut = (long: string) => {
    const text = redact(long)
    return text.length > LONGEST_TEXT ? `${text.slice(0, LONGEST_TEXT)}\n[cut]` : text
  }
  switch (event.type) {
    case "session.inbox.enqueued": {
      const { inboxID, item } = event.data
      if (item.type !== "user") return undefined
      const files = item.payload.metadata?.files as FileEntry[] | undefined
      return { type: "prompt", id: inboxID, text: cut(item.payload.text), ...(files ? { files } : {}) }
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
      return { type: "ended", problem: cut(inPlainWords(event.data.error)) }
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
    case "session.reasoning.ended":
      return event.data.text
        ? { type: "thinking", id: textID("thinking", event.data), text: cut(event.data.text) }
        : undefined
    case "session.tool.input.started":
      return { type: "tool", id: toolID(event.data), name: event.data.name }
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
