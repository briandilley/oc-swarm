// What happened in a remote session, turned into something to show. The server's web pages
// use this file too, so it only needs what every browser has.

/** What the person decided about something the agent asked. */
export type Answer = "once" | "session" | "refuse"

/** What happened in a session, in order. The server keeps those with a number. */
export type Entry = { number?: number } & (
  | { type: "prompt"; id: string; text: string }
  | { type: "title"; title: string }
  | { type: "started" }
  | { type: "ended"; problem?: string; stopped?: true }
  | { type: "retry"; problem: string }
  | { type: "text" | "thinking"; id: string; text: string }
  | { type: "tool"; id: string; name: string }
  | { type: "input"; id: string; input: unknown }
  | { type: "result"; id: string; failed: boolean; text: string }
  /** The agent never read this prompt, because its owner stopped it. */
  | { type: "dropped"; id: string }
  | ({ type: "asks"; tool: string } & Asked)
  /** Answered, or the agent doesn't wait for it any more. */
  | { type: "settled"; id: string; answer: Answer | "none"; reason?: string }
  /** All texts that are still being written, as far as they are. */
  | { type: "writing"; texts: { id: string; text: string }[] }
  /** The next part of one of them. */
  | { type: "more"; id: string; text: string }
  /** Everything from before has arrived. */
  | { type: "ready" }
)
/** Quiet sessions say from time to time that the connection still works. */
export type Line = Entry | { running: true }

/** Something the agent only does once its owner allows it. */
type Asked = {
  id: string
  name: string
  /** Exactly what it will do. */
  input: Record<string, unknown>
  /** What it may do without asking if this is allowed for the session. */
  similar: string[]
  subagent: boolean
}
export type Question = Asked & {
  kind: "question"
  /** The tool that waits, if it isn't a subagent's. */
  tool: string
  settled?: Settled
}
export type Settled = { answer: Answer | "none"; reason?: string }

/** What became of something the agent asked, in words. */
export const ANSWERS: Record<Settled["answer"], string> = {
  once: "You allowed this once",
  session: "You allowed this for the session",
  refuse: "You refused this",
  none: "This didn't need an answer any more",
}

/** Everything a tool was asked to do, each with its name. */
export const inputs = (input: Record<string, unknown>) =>
  Object.entries(input).map(([name, value]): [name: string, text: string] => [
    name,
    typeof value === "string" ? value : JSON.stringify(value, null, 2),
  ])

/** What an agent wants to do. The command and the inputs together are all of it. */
export function wanted({ name, input, subagent }: Question) {
  const { command, ...rest } = input
  const runs = name === "shell" && typeof command === "string"
  const who = subagent ? "A helper of the agent" : "The agent"
  return {
    title: `${who} wants to ${runs ? "run this" : `use “${name}”`}`,
    command: runs ? command : undefined,
    inputs: inputs(runs ? rest : input),
  }
}

export type Tool = {
  kind: "tool"
  id: string
  name: string
  input?: unknown
  result?: { failed: boolean; text: string }
  /** The turn ended before it did. */
  left?: true
  /** Whether it waits for its owner to allow it, or what they answered. */
  asked?: "waiting" | Settled | undefined
}
export type Item =
  | { kind: "prompt"; id: string; text: string; dropped?: true }
  | { kind: "text" | "thinking"; id: string; text: string; writing: boolean }
  | Tool
  | Question
  | { kind: "retry"; id: string; problem: string }
  | { kind: "ended"; id: string; problem?: string }

export type Conversation = {
  items: Item[]
  working: boolean
  /** Everything from before is here. */
  ready: boolean
  connected: boolean
}

export const EMPTY: Conversation = { items: [], working: false, ready: false, connected: true }
/** The server says something at least every 15 seconds. */
const SILENCE = 40_000
const LONGEST_WAIT = 10_000

/**
 * Follows a session until the person leaves it, and continues where it was after losing the
 * connection. `open` asks the server for everything after an entry.
 */
export async function follow(
  open: (after: number, signal: AbortSignal) => Promise<AsyncIterable<Line[]>>,
  left: AbortSignal,
  change: (update: (conversation: Conversation) => Conversation) => void,
) {
  let after = 0
  let wait = 0
  while (!left.aborted) {
    const quiet = new AbortController()
    let timer = setTimeout(() => quiet.abort(), SILENCE)
    try {
      const signal = AbortSignal.any([left, quiet.signal])
      const batches = await open(after, signal)
      // What is still being written follows again, and may not go on from here.
      change((all) => ({ ...all, connected: true, items: all.items.filter((item) => !isWriting(item)) }))
      for await (const lines of batches) {
        clearTimeout(timer)
        timer = setTimeout(() => quiet.abort(), SILENCE)
        wait = 0
        const entries = lines.filter((line): line is Entry => "type" in line)
        after = entries.reduce((last, { number }) => Math.max(last, number ?? 0), after)
        if (entries.length) change((all) => add(all, entries))
      }
    } catch (error) {
      // Trying again won't help. The rest of the page explains what is wrong.
      const status = (error as { status?: number }).status ?? 0
      if (status >= 400 && status < 500) return
    } finally {
      clearTimeout(timer)
    }
    if (left.aborted) return
    // Ending once is normal, such as when the server restarts.
    if (wait) change((all) => ({ ...all, connected: false }))
    await new Promise((resolve) => setTimeout(resolve, wait))
    wait = Math.min(Math.max(wait * 2, 500), LONGEST_WAIT)
  }
}

type Text = Extract<Item, { kind: "text" | "thinking" }>

const isWriting = (item: Item): item is Text => "writing" in item && item.writing
const kindOf = (id: string) => (id.startsWith("thinking") ? "thinking" : "text")

/** Only the last parts, the one that someone looks at, and what still waits for an answer,
 * however long ago it was asked. */
export function newest(all: Conversation, most: number, open = ""): Conversation {
  const start = all.items.length - most
  if (start <= 0) return all
  const stays = (item: Item) => item.kind === "question" && (!item.settled || item.id === open)
  const items = all.items.filter((item, index) => index >= start || stays(item))
  return { ...all, items }
}

export function add(before: Conversation, entries: Entry[]): Conversation {
  const items = [...before.items]
  let { working, ready } = before
  const find = (id: string) => items.findLastIndex((item) => item.id === id)
  const changeTool = (id: string, more: Partial<Tool>) => {
    const index = find(id)
    const tool = items[index]
    if (tool?.kind === "tool") items[index] = { ...tool, ...more }
  }
  // It may arrive before the tool that it is about.
  const askedFor = (tool: string) => {
    const question = items.findLast((item) => item.kind === "question" && item.tool === tool)
    return question?.kind === "question" ? (question.settled ?? "waiting") : undefined
  }
  for (const entry of entries) {
    if (entry.type === "ready") {
      ready = true
      continue
    }
    if (entry.type === "writing") {
      const texts = new Map(entry.texts.map(({ id, text }) => [id, text]))
      // The agent gave up on others, such as when it was interrupted. It writes them again.
      const left = items.filter((item) => !isWriting(item) || texts.has(item.id))
      items.splice(0, items.length, ...left)
      for (const [id, text] of texts) {
        const index = find(id)
        const item = items[index]
        if (!item) items.push({ kind: kindOf(id), id, text, writing: true })
        // It may have been finished in the meantime.
        else if (isWriting(item)) items[index] = { ...item, text }
      }
      continue
    }
    // It is over once anything else happens.
    if (items.at(-1)?.kind === "retry") items.pop()
    switch (entry.type) {
      case "prompt":
        items.push({ kind: "prompt", id: entry.id, text: entry.text })
        break
      case "started":
        working = true
        break
      case "ended": {
        working = false
        // Nothing comes after this, such as the rest of a text or a result.
        for (const [index, item] of items.entries()) {
          if (isWriting(item)) items[index] = { ...item, writing: false }
          if (item.kind === "tool" && !item.result) items[index] = { ...item, left: true }
        }
        const id = `ended-${entry.number}`
        if (entry.problem) items.push({ kind: "ended", id, problem: entry.problem })
        else if (entry.stopped) items.push({ kind: "ended", id })
        break
      }
      case "retry":
        items.push({ kind: "retry", id: `retry-${entry.number}`, problem: entry.problem })
        break
      case "text":
      case "thinking": {
        const item: Item = { kind: entry.type, id: entry.id, text: entry.text, writing: false }
        const index = find(entry.id)
        if (index < 0) items.push(item)
        else items[index] = item
        break
      }
      case "more": {
        const index = find(entry.id)
        const item = items[index]
        if (item && isWriting(item)) items[index] = { ...item, text: item.text + entry.text }
        break
      }
      case "tool":
        items.push({ kind: "tool", id: entry.id, name: entry.name, asked: askedFor(entry.id) })
        break
      case "dropped": {
        const index = find(entry.id)
        const prompt = items[index]
        if (prompt?.kind === "prompt") items[index] = { ...prompt, dropped: true }
        break
      }
      case "asks": {
        const { type: _, ...question } = entry
        items.push({ ...question, kind: "question" })
        changeTool(entry.tool, { asked: "waiting" })
        break
      }
      case "settled": {
        const index = find(entry.id)
        const question = items[index]
        if (question?.kind !== "question") break
        const { answer, reason } = entry
        const settled = reason ? { answer, reason } : { answer }
        items[index] = { ...question, settled }
        changeTool(question.tool, { asked: settled })
        break
      }
      case "input":
        changeTool(entry.id, { input: entry.input })
        break
      case "result":
        changeTool(entry.id, { result: { failed: entry.failed, text: entry.text } })
        break
    }
  }
  return { ...before, items, working, ready }
}
