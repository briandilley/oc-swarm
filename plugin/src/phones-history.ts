// Turns what happened in a remote session into messages of OpenCode, for sessions that nobody opened there before.

import { add, changeOf, EMPTY, type Entry, type Item, wakingOf } from "./conversation.ts"
import { instead, messageId, sayWho } from "./native-session.ts"
import { inLine } from "./text.ts"

export type History = {
  messages: object[]
  /** The last entry that is in there. What comes after it is still to be followed. */
  seen: number
  /** The last prompt in there, as a message and as an entry. */
  prompt?: { message: string; entry: string }
}

/** Who answers there, and when something happened last. */
type About = {
  local: string
  agent: string
  model: { providerID: string; id: string }
  at: number
  working: boolean
  /** The session's web page, for what the app can't do. */
  page?: string | undefined
}

/** Everything until the end of the last turn. A turn that goes on is followed from its beginning. */
export function historyOf(entries: Entry[], about: About): History {
  const end = about.working ? entries.findLastIndex(({ type }) => type === "ended") + 1 : entries.length
  const done = entries.slice(0, end)
  const { items } = add(EMPTY, done)
  const prompts = new Map(done.flatMap((entry) => (entry.type === "prompt" ? [[entry.id, entry] as const] : [])))
  const { local, agent, model } = about
  // The server doesn't say when each of them happened. One after the other, they keep their order.
  let time = about.at - items.length
  const messages: { type: string }[] = []
  let answer: { content: object[]; error?: object; finish: string } | undefined
  let prompt: History["prompt"]
  const answering = (item: Item) => {
    if (answer) return answer
    const created = time
    const message = {
      id: messageId(`${local}/answer/${item.id}`),
      type: "assistant",
      agent,
      model,
      time: { created, completed: created },
      content: [] as object[],
      finish: "stop",
    }
    messages.push(message)
    return (answer = message)
  }
  const fails = (item: Item, message: string) =>
    Object.assign(answering(item), { error: { type: "unknown", message }, finish: "error" })
  for (const item of items) {
    time += 1
    if (item.kind === "prompt") {
      answer = undefined
      const id = messageId(`${local}/${item.id}`)
      prompt = { message: id, entry: item.id }
      messages.push({
        id,
        type: "user",
        time: { created: time },
        text: sayWho(prompts.get(item.id)!),
        ...(item.files.length && { files: item.files.map(({ name }) => ({ ...FILE, name })) }),
        metadata: { swarm: { entry: item.id } },
      } as { type: string })
      if (item.dropped) fails(item, item.dropped)
      continue
    }
    const part = partOf(item, time, about.page)
    if (part) answering(item).content.push(part)
    if (item.kind !== "ended") continue
    if (item.problem) fails(item, item.problem)
    answer = undefined
  }
  if (messages.length) messages.push({ id: messageId(`${local}/end`), type: "idle", time: { created: time }, outcome: "succeeded" } as { type: string })
  const seen = Math.max(0, ...done.map(({ number }) => number ?? 0))
  return { messages, seen, ...(prompt && { prompt }) }
}

/** What stands in place of each file, as OpenCode keeps it. */
const FILE = (() => {
  const [, mime, data] = /^data:([^;]+);base64,(.*)$/.exec(instead("").uri)!
  return { mime, data, source: { type: "inline" } }
})()

function partOf(item: Item, created: number, page?: string) {
  switch (item.kind) {
    case "text":
      return { type: "text", text: item.text }
    case "thinking":
      return { type: "reasoning", text: item.text }
    case "model":
      return { type: "text", text: `Now with ${inLine(item.model)} (${inLine(item.connection)}).` }
    case "without-asking":
      return { type: "text", text: changeOf(item, page) }
    case "woke":
      return { type: "text", text: wakingOf(item) }
    case "tool": {
      const input = typeof item.input === "object" && item.input && !Array.isArray(item.input) ? item.input : {}
      const text = item.result?.text ?? "It ended before it was done."
      const state = item.result?.failed === false
        ? { status: "completed", input, content: [{ type: "text", text }] }
        : { status: "error", input, error: { type: "unknown", message: text } }
      return { type: "tool", id: item.id, name: item.name, executed: true, state, time: { created, completed: created } }
    }
    default:
      return
  }
}
