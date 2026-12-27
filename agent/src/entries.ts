// What the server keeps of a session, and shows. OpenCode's own log has more, and
// changes with its versions.

import type { ExperimentalSessionLogOutput } from "@opencode/client/effect/api"

export type Entry =
  | { type: "prompt"; id: string; text: string }
  | { type: "title"; title: string }
  | { type: "started" }
  | { type: "ended"; problem?: string; stopped?: true }
  /** The service failed, and the agent will ask it again. */
  | { type: "retry"; problem: string }
  | { type: "text" | "thinking"; id: string; text: string }
  /** The agent chose a tool. What to do with it follows. */
  | { type: "tool"; id: string; name: string }
  | { type: "input"; id: string; input: unknown }
  | { type: "result"; id: string; failed: boolean; text: string }

const LONGEST_TEXT = 100_000

const cut = (text: string) => (text.length > LONGEST_TEXT ? `${text.slice(0, LONGEST_TEXT)}\n[cut]` : text)

/** The same for the parts of a text while it is written and for all of it. */
export const textID = (type: "text" | "thinking", data: { assistantMessageID: string; ordinal: number }) =>
  `${type}-${data.assistantMessageID}-${data.ordinal}`

/** Services may use the same ID again in another reply. */
const toolID = (data: { assistantMessageID: string; id: string }) => `${data.assistantMessageID}-${data.id}`

type Contents = readonly ({ type: "text"; text: string } | { type: "file"; name?: string | undefined })[]

const plain = (contents: Contents = []) =>
  contents.map((part) => (part.type === "text" ? part.text : `[${part.name ?? "file"}]`)).join("\n")

export function toEntry(event: ExperimentalSessionLogOutput): Entry | undefined {
  switch (event.type) {
    case "session.inbox.enqueued": {
      const { inboxID, item } = event.data
      return item.type === "user" ? { type: "prompt", id: inboxID, text: cut(item.payload.text) } : undefined
    }
    case "session.renamed":
      return { type: "title", title: event.data.title.slice(0, 200) }
    case "session.execution.started":
      return { type: "started" }
    case "session.execution.succeeded":
      return { type: "ended" }
    case "session.execution.failed":
      return { type: "ended", problem: cut(event.data.error.message) }
    case "session.execution.interrupted":
      return event.data.reason === "user"
        ? { type: "ended", stopped: true }
        : { type: "ended", problem: "The agent was interrupted." }
    case "session.retry.scheduled":
      return { type: "retry", problem: cut(event.data.error.message) }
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
