// What happened in a remote session, turned into something to show. The server's web pages
// use this file too, so it only needs what every browser has.

import { type Link, Pace } from "./link.ts"
import { asName, visible } from "./text.ts"

/** What the person decided about something the agent asked. */
export type Answer = "once" | "session" | "refuse"

/** What another agent of the same plan wrote, and the task of that agent. */
export type Message = { from: string; text: string }

/** What a prompt says to people, without what the server writes around a message for the agent. */
export const wordsOf = ({ text, message }: { text: string; message?: Message | null }) =>
  message ? { text: message.text, from: message.from } : { text }

/** What happened in a session, in order. The server keeps those with a number. */
export type Entry = { number?: number } & (
  | { type: "prompt"; id: string; text: string; message?: Message; files?: PromptFile[] }
  | { type: "title"; title: string }
  /** With `after` if commands in the background ended, and that woke the agent. Older daemons don't say. */
  | { type: "started"; after?: string[] }
  | { type: "ended"; problem?: string; stopped?: true }
  /** With `pictures`, the service refused some, and the agent asked again without them. */
  | { type: "retry"; problem: string; pictures?: true }
  | { type: "text" | "thinking"; id: string; text: string }
  /** With the texts that the agent began before it, and whose entries come later. Older daemons don't say. */
  | { type: "tool"; id: string; name: string; follows?: string[] }
  | { type: "input"; id: string; input: unknown }
  | { type: "result"; id: string; failed: boolean; text: string }
  /** The agent uses this from here on, because its owner chose it. The connection by its name. */
  | { type: "model"; model: string; connection: string }
  /** The agent never read this prompt. Without a problem, because it stopped before. */
  | { type: "dropped"; id: string; problem?: string }
  /** One of a kind that isn't known here needs more than allowing or refusing what it shows. */
  | ({ type: "asks"; tool: string; kind?: string } & Asked & Partial<Record<keyof Shared, unknown>>)
  /** Answered, or the agent doesn't wait for it any more. */
  | { type: "settled"; id: string; answer: Answer | "none"; reason?: string; bySetting?: true }
  /** The session works without asking, so the server allowed this instead of its owner. Only a mark for one of the
   * agent's own tools, and all that there is about a subagent's. */
  | ({ type: "unasked"; id: string; name: string } & ({ subagent: false; tool: string } | ({ subagent: true } & Partial<Did>)))
  /** From here on, the agent works without asking, or asks first again. `by` says who or what changed that, `device`
   * from where if not in a browser, and `at` when. */
  | { type: "without-asking"; on: boolean; by?: string; device?: string; at?: string }
  /** The sandbox slept, and what comes next wakes it up. `ended` says what ended there, if anything did. */
  | { type: "woke"; ended?: string }
  /** All texts that are still being written, as far as they are. */
  | { type: "writing"; texts: { id: string; text: string }[]; place?: number; limited?: boolean }
  /** The agent waits until a shared model has a free place, or 0 for no longer. 1 comes next. It
   * is limited if there is room, and only the owner's own limit holds it back. */
  | { type: "line"; place: number; limited?: boolean }
  /** The next part of one of them. */
  | { type: "more"; id: string; text: string }
  /** Everything from before has arrived. */
  | { type: "ready" }
)
/** Quiet sessions say from time to time that the connection still works. */
export type Line = Entry | { running: true }

/** A file that came with a prompt. */
export type PromptFile = {
  name: string
  bytes: number
  /** What became of it, if it is a picture and the agent has read the prompt. */
  picture?: "shown" | "large" | "damaged" | "kind" | "refused"
}

/** Whether the AI saw a picture, in words. */
export const PICTURES: Record<NonNullable<PromptFile["picture"]>, string> = {
  shown: "Shown to the AI",
  large: "Not shown to the AI, because it has too many pixels",
  damaged: "Not shown to the AI, because it is damaged",
  kind: "Not shown to the AI, because it can't open this kind",
  refused: "Not shown to the AI, because its service refused it",
}
export const NO_PICTURES = "The AI service refused a picture, so the agent went on without it."
export const DROPPED = "The agent stopped before it read this"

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
/** A tool that the person shares from a device of their own. */
type Shared = {
  device: string
  /** The MCP server there, and what that calls the tool. */
  server: string
  /** Where that is, if it isn't on the device itself. */
  address?: string
  does: string
  /** Long parts of the input are only shown as far as they fit. */
  shortened: boolean
}
export type Question = Asked & {
  kind: "question"
  shared?: Shared
  /** The tool that waits, if it isn't a subagent's. */
  tool: string
  /** This version doesn't know what it means, so nobody can allow it here. */
  unknown?: true
  settled?: Settled
}
export type Settled = {
  answer: Answer | "none"
  reason?: string
  /** The person allowed it by letting the agent work without asking. */
  bySetting?: true
}
/** All of what a subagent did, or its start and the length of all of it if the session has too much already. */
type Did = { input: Record<string, unknown>; start?: never; length?: never } | { input?: never; start: string; length: number }

export const UNASKED = "Ran without asking"
/** What became of something that didn't run after all, although nobody had to allow it. */
export const notRun = ({ reason }: Settled) => `Didn't run: ${reason || "the agent stopped before that"}`

/** What a subagent did without asking, each part with its name. */
export function whatRan({ did, name }: Unasked): [name: string, text: string][] {
  if (!did) return []
  if (did.input) return inputs(did.input)
  const more = did.length - [...did.start].length
  return [[name === "shell" ? "command" : "input", more > 0 ? `${did.start}\n[${more} more characters weren't kept]` : did.start]]
}

/** What became of something the agent asked, in words. */
export const ANSWERS: Record<Settled["answer"], string> = {
  once: "You allowed this once",
  session: "You allowed this for the session",
  refuse: "You refused this",
  none: "This didn't need an answer any more",
}

/** What to say about an answer, also if a newer version gave it. */
export const answerOf = ({ answer, bySetting }: Settled) =>
  bySetting
    ? "Allowed when you chose to work without asking"
    : Object.hasOwn(ANSWERS, answer)
      ? ANSWERS[answer]
      : "This was answered"

/** Says that the agent works in another way from here on, and who chose that. `page` is for apps that can't change it. */
export function changeOf(item: Extract<Item, { kind: "without-asking" }>, page?: string) {
  return item.on && page ? `${why(item)} Change it at ${page}` : why(item)
}
function why({ on, by, device }: Extract<Item, { kind: "without-asking" }>) {
  const what = on ? "From now on, the agent works without asking." : "From now on, the agent asks before each command."
  if (!on && by === "administrator") return `${what} An administrator turned off working without asking on this machine.`
  if (!on && by === "unread") return `${what} You haven't read yet what working without asking means on this machine now.`
  if (by === "plan") return `${what} You chose that in its plan.`
  if (by === "bot") return `${what} You chose that on the bot's page.`
  if (by === "default") return `${what} You chose that for all new sessions.`
  return by === "owner" ? `${what} You chose that${device ? ` on “${asName(device)}”` : ""}.` : what
}

/** Says why the agent takes a while, and what it doesn't find any more. It stays in the conversation, so it also has to
 * be right later, and for a message of another agent. */
export const wakingOf = ({ ended }: { ended?: string }) =>
  `Your sandbox was asleep. It wakes up first, and then the agent starts by itself.${ended ? ` ${visible(ended)}` : ""}`

/** What a reason does. The agent goes on without a shared tool either way. */
export const REFUSING = {
  own: "The agent reads it and tries something else. Without one, it stops.",
  shared: "The agent reads it, and goes on without this. You can leave it empty.",
}

/** Says when there may be more than the page shows, as in a session that the server sent. */
export function missed(session: { offline: boolean; behind: boolean; endedBecause: string | null }) {
  const { offline, behind, endedBecause } = session
  if (endedBecause) return behind ? { text: "The end of this conversation may be missing." } : undefined
  if (offline)
    return {
      title: "This machine is offline",
      text: behind
        ? "The agent may have done more than you see here. The rest appears once the machine is back."
        : "You see everything that arrived before. The session can continue once the machine is back.",
    }
  return behind ? { text: "The newest part of this conversation is still on its way." } : undefined
}

/** Whether the conversation ends with the problem that the session still has, so nobody reads it twice. */
export function isTold(problem: string, items: Item[]) {
  const last = items.findLast(({ kind }) => kind !== "without-asking")
  return last?.kind === "ended" && Boolean(last.problem?.includes(problem))
}

/** Everything a tool was asked to do, each with its name. */
export const inputs = (input: Record<string, unknown>) =>
  Object.entries(input).map(([name, value]): [name: string, text: string] => [
    name,
    typeof value === "string" ? value : JSON.stringify(value, null, 2),
  ])

/** Letters of a name that a question shows, and of an address, which starts with what matters. */
const [LONGEST_NAME, LONGEST_ADDRESS] = [60, 120]

/** What an agent wants to do. The command, the inputs and what it says about them are all of it. */
export function wanted({ name, input, similar, subagent, unknown, shared }: Question) {
  const { command, ...rest } = input
  // Others chose these names. None may push the rest off the screen, so what is too long comes at the end.
  const long: string[] = []
  const short = (kind: string, name: string, most = LONGEST_NAME) => {
    const whole = asName(name)
    if (whole.length <= most) return whole
    long.push(`The whole ${kind}: “${whole}”`)
    // Not in the middle of a character, or of the number of one.
    return `${whole.slice(0, most).replace(/[\ud800-\udbff]$|⟨[^⟩]*$/, "")}…`
  }
  const runs = name === "shell" && typeof command === "string"
  const who = subagent ? "A subagent" : "The agent"
  if (unknown) return { title: `${who} asks something`, command: undefined, inputs: inputs(input) }
  if (shared) {
    const does = short("name of the tool", shared.does)
    const server = short("name of the MCP server", shared.server)
    const device = short("name of the device", shared.device)
    const at = shared.address && ` at ${short("address", shared.address, LONGEST_ADDRESS)}`
    return {
      title: `${who} wants to use “${does}” on “${device}”`,
      about: [
        `This is a tool of the MCP server “${server}”${at ?? ""}, which you share from there. It works outside the sandbox` +
          (at ? ", and can do what you can do at that address." : ".") +
          (shared.shortened ? " The input is shortened here. The tool gets all of it." : ""),
        ...long,
      ].join("\n"),
      command: undefined,
      inputs: inputs(input),
      session: `For this session also allows every tool of “${server}” on “${device}”, with any input.`,
    }
  }
  const title = `${who} wants to ${runs ? "run this" : `use “${short("name of the tool", name)}”`}`
  return {
    title,
    about: long.join("\n") || undefined,
    command: runs ? command : undefined,
    inputs: inputs(runs ? rest : input),
    session: similar.length ? "For this session also allows anything like" : undefined,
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
  /** The texts that the agent began before it. */
  follows?: string[]
  /** Whether one of those may still come. */
  waits?: boolean
  /** Whether it waits for its owner to allow it, or what they answered. */
  asked?: "waiting" | Settled | undefined
  /** The ID of the mark that says that it ran without asking. */
  unasked?: string | undefined
}
/** What a subagent did without asking. With `tool`, it is a mark for a tool that didn't arrive yet, and shows nothing. */
export type Unasked = { kind: "unasked"; id: string; name: string; did?: Did; tool?: string; settled?: Settled }
export type Item =
  /** `dropped` says why the agent never read it, and `from` which other agent of its plan wrote it. */
  | { kind: "prompt"; id: string; text: string; from?: string; files: PromptFile[]; dropped?: string }
  | { kind: "text" | "thinking"; id: string; text: string; writing: boolean }
  | Tool
  | Question
  | Unasked
  | { kind: "retry"; id: string; problem: string; pictures: boolean }
  | { kind: "ended"; id: string; problem?: string }
  | { kind: "model"; id: string; model: string; connection: string }
  | { kind: "without-asking"; id: string; on: boolean; by?: string; device?: string; at?: string }
  | { kind: "woke"; id: string; ended?: string }

export type Conversation = {
  items: Item[]
  working: boolean
  /** Everything from before is here. */
  ready: boolean
  /** Where the agent waits for a shared model. 1 comes next, and 0 means that it doesn't wait. */
  place: number
  /** Whether only the owner's own limit holds it back there. */
  limited: boolean
}

export const EMPTY: Conversation = { items: [], working: false, ready: false, place: 0, limited: false }
/** The server answers at once, and then says something at least every 15 seconds. */
const OPENING = 10_000
const SILENCE = 40_000
const SOON = 250
const LONGEST_WAIT = 15_000
/** Refusals that pass, such as while the server or the plugin gets its update. */
const PASSES = [408, 426, 429]

/** The texts that each type of entry needs. Others come from a newer server or are damaged,
 * and are left out. */
const NEEDS: Record<Entry["type"], string[]> = {
  prompt: ["id", "text"],
  title: ["title"],
  started: [],
  ended: [],
  retry: ["problem"],
  text: ["id", "text"],
  thinking: ["id", "text"],
  tool: ["id", "name"],
  input: ["id"],
  result: ["id", "text"],
  model: ["model", "connection"],
  dropped: ["id"],
  asks: ["id", "name"],
  settled: ["id", "answer"],
  unasked: ["id", "name"],
  "without-asking": [],
  woke: [],
  writing: [],
  line: [],
  more: ["id", "text"],
  ready: [],
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value)
const isText = (value: unknown): value is string => typeof value === "string"

function isEntry(line: unknown): line is Entry {
  if (!isRecord(line) || typeof line.type !== "string" || !Object.hasOwn(NEEDS, line.type)) return false
  if (line.type === "writing" && !(Array.isArray(line.texts) && line.texts.every((one) => isRecord(one) && isText(one.id) && isText(one.text))))
    return false
  return NEEDS[line.type as Entry["type"]].every((name) => isText(line[name]))
}

/** Leaves out what a newer server says about files in another way. */
function filesOf(files: unknown): PromptFile[] {
  if (!Array.isArray(files)) return []
  const known = files.filter((one) => isRecord(one) && isText(one.name) && typeof one.bytes === "number")
  return known.map(({ name, bytes, picture }) =>
    Object.hasOwn(PICTURES, String(picture)) ? { name, bytes, picture } : { name, bytes },
  )
}

/**
 * Follows a session until the person leaves it, and continues where it was after losing the
 * connection. `open` asks the server for everything after an entry.
 */
export async function follow(
  open: (after: number, signal: AbortSignal) => Promise<AsyncIterable<unknown[]>>,
  link: Link,
  left: AbortSignal,
  change: (update: (conversation: Conversation) => Conversation) => void,
) {
  let after = 0
  const pace = new Pace(link, SOON, LONGEST_WAIT)
  while (!left.aborted) {
    const quiet = new AbortController()
    const stream = link.follow(() => quiet.abort())
    let timer = setTimeout(() => quiet.abort(), OPENING)
    const started = Date.now()
    let heard = false
    let status = 0
    try {
      for await (const lines of await open(after, AbortSignal.any([left, quiet.signal]))) {
        clearTimeout(timer)
        timer = setTimeout(() => quiet.abort(), SILENCE)
        stream.heard()
        link.reached()
        const entries = lines.filter(isEntry).filter(({ number }) => {
          if (typeof number !== "number") return true
          const isNew = number > after
          after = Math.max(after, number)
          return isNew
        })
        // What is still being written follows again, and may not go on from here.
        const again = !heard
        heard = true
        if (entries.length || again) change((all) => add(again ? withoutWriting(all) : all, entries))
      }
    } catch (error) {
      // Trying again won't help. The rest of the page explains what is wrong.
      status = (error as { status?: number }).status ?? 0
      if (status >= 400 && status < 500 && !PASSES.includes(status)) return
    } finally {
      clearTimeout(timer)
      stream.over()
    }
    if (left.aborted) return
    // Counting what the link ended itself as a failure would have it end everything again.
    if (!stream.ended() && (status === 0 || status >= 500)) link.failed(heard ? Date.now() : started)
    await pace.rest(heard || stream.ended(), left)
  }
}

const withoutWriting = (all: Conversation) => ({ ...all, place: 0, limited: false, items: all.items.filter((item) => !isWriting(item)) })

const placeOf = (place: unknown) => (typeof place === "number" && place > 0 ? Math.trunc(place) : 0)

const TENS = ["th", "st", "nd", "rd"]
/** What to say instead of that the agent works. */
export const inLineAt = (place: number, limited: boolean) => {
  if (limited) return "Waiting because of your limit for this model"
  const end = place % 100 > 10 && place % 100 < 14 ? "th" : (TENS[place % 10] ?? "th")
  return `Waiting for a free place (${place}${end})`
}

type Text = Extract<Item, { kind: "text" | "thinking" }>

const isWriting = (item: Item): item is Text => "writing" in item && item.writing
/** The reply of the AI that a text or a tool belongs to. */
const replyOf = (id: string) => id.replace(/^(text|thinking)-/, "").split("-", 1)[0]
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
  let { working, ready, place, limited } = before
  const find = (id: string) => items.findLastIndex((item) => item.id === id)
  /** A text belongs above the tools that the agent only used after it had begun that. */
  const addText = (text: Text) => {
    const index = items.findIndex((item) => item.kind === "tool" && item.follows?.includes(text.id))
    items.splice(index < 0 ? items.length : index, 0, text)
  }
  /** Texts only come during their own reply. So once that is over, its tools don't wait any more, whatever is missing. */
  const goOn = (reply?: string) => {
    for (const [index, item] of items.entries())
      if (item.kind === "tool" && item.waits && replyOf(item.id) !== reply) items[index] = { ...item, waits: false }
  }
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
    if (entry.type === "line" || entry.type === "writing") {
      place = placeOf(entry.place)
      limited = place > 0 && entry.limited === true
    }
    if (entry.type === "line") continue
    if (entry.type === "writing") {
      const texts = new Map(entry.texts.map(({ id, text }) => [id, text]))
      // The agent gave up on others, such as when it was interrupted. It writes them again.
      const left = items.filter((item) => !isWriting(item) || texts.has(item.id))
      items.splice(0, items.length, ...left)
      for (const [id, text] of texts) {
        const index = find(id)
        const item = items[index]
        if (!item) addText({ kind: kindOf(id), id, text, writing: true })
        // It may have been finished in the meantime.
        else if (isWriting(item)) items[index] = { ...item, text }
      }
      continue
    }
    // It is over once anything else happens. But the AI never sees a picture that it refused.
    const last = items.at(-1)
    if (last?.kind === "retry" && !last.pictures) items.pop()
    switch (entry.type) {
      case "prompt": {
        // After a restore, the server first thought that the agent never read it.
        const before = find(entry.id)
        if (before >= 0) items.splice(before, 1)
        items.push({ kind: "prompt", id: entry.id, ...wordsOf(entry), files: filesOf(entry.files) })
        break
      }
      case "started":
        working = true
        // The agent's daemon may have ended in the middle of a reply.
        goOn()
        break
      case "ended": {
        working = false
        goOn()
        place = 0
        limited = false
        // Nothing comes after this, such as the rest of a text or a result.
        for (const [index, item] of items.entries()) {
          if (isWriting(item)) items[index] = { ...item, writing: false }
          if (item.kind === "tool" && !item.result) items[index] = { ...item, left: true }
        }
        // The service refused the same without pictures, so it wasn't about them.
        const left = items.at(-1)
        if (entry.problem && left?.kind === "retry" && left.pictures) {
          items.pop()
          markPictures(items, "refused", "shown")
        }
        const id = `ended-${entry.number}`
        if (entry.problem) items.push({ kind: "ended", id, problem: entry.problem })
        else if (entry.stopped) items.push({ kind: "ended", id })
        break
      }
      case "retry":
        goOn()
        if (entry.pictures) markPictures(items, "shown", "refused")
        items.push({
          kind: "retry",
          id: `retry-${entry.number}`,
          problem: entry.problem,
          pictures: entry.pictures ?? false,
        })
        break
      case "model":
        items.push({ kind: "model", id: `model-${entry.number}`, model: entry.model, connection: entry.connection })
        break
      case "without-asking": {
        const { on, by, device, at } = entry
        items.push({
          kind: "without-asking",
          id: `without-asking-${entry.number}`,
          // Only what surely says that it asks first counts as that.
          on: on !== false,
          ...(isText(by) && { by }),
          ...(isText(device) && { device }),
          ...(isText(at) && !Number.isNaN(Date.parse(at)) && { at }),
        })
        break
      }
      case "woke":
        items.push({ kind: "woke", id: `woke-${entry.number}`, ...(isText(entry.ended) && { ended: entry.ended }) })
        break
      case "text":
      case "thinking": {
        goOn(replyOf(entry.id))
        const item: Text = { kind: entry.type, id: entry.id, text: entry.text, writing: false }
        const index = find(entry.id)
        if (index >= 0) items[index] = item
        else if (entry.type === "text" || entry.text) addText(item)
        // An empty thought only says that nothing comes.
        else
          for (const [index, item] of items.entries())
            if (item.kind === "tool" && item.follows?.includes(entry.id))
              items[index] = { ...item, follows: item.follows.filter((id) => id !== entry.id) }
        break
      }
      case "more": {
        const index = find(entry.id)
        const item = items[index]
        if (item && isWriting(item)) items[index] = { ...item, text: item.text + entry.text }
        break
      }
      case "tool": {
        const { id, name, follows } = entry
        const known = Array.isArray(follows) && follows.every(isText)
        goOn(replyOf(id))
        const mark = items.findIndex((item) => item.kind === "unasked" && item.tool === id)
        const [early] = mark < 0 ? [] : items.splice(mark, 1)
        items.push({
          kind: "tool",
          id,
          name,
          asked: askedFor(id),
          ...(early && { unasked: early.id }),
          ...(known && { follows, waits: true }),
        })
        break
      }
      case "dropped": {
        const index = find(entry.id)
        const prompt = items[index]
        if (prompt?.kind === "prompt") items[index] = { ...prompt, dropped: entry.problem ?? DROPPED }
        break
      }
      case "asks": {
        const { type: _, kind, device, server, address, does, shortened, ...question } = entry
        const { input, similar } = question
        const complete = isRecord(input) && Array.isArray(similar) && similar.every(isText)
        const shared =
          kind === "shared" && isText(device) && isText(server) && isText(does) && (address === undefined || isText(address))
            ? { shared: { device, server, ...(address === undefined ? {} : { address }), does, shortened: shortened !== false } }
            : undefined
        const known = complete && (kind === undefined || shared)
        items.push(
          known
            ? { ...question, ...shared, kind: "question" }
            : { ...question, input: isRecord(input) ? input : {}, similar: [], kind: "question", unknown: true },
        )
        changeTool(entry.tool, { asked: "waiting" })
        break
      }
      case "settled": {
        const { answer, reason } = entry
        const settled: Settled = { answer, ...(reason && { reason }), ...(entry.bySetting && { bySetting: true }) }
        // The conversation shows with the tool itself what became of it.
        const marked = items.findIndex((item) => item.kind === "tool" && item.unasked === entry.id)
        const tool = items[marked]
        if (tool?.kind === "tool") items[marked] = { ...tool, unasked: undefined }
        const index = find(entry.id)
        const question = items[index]
        if (question?.kind === "unasked" && question.tool) items.splice(index, 1)
        else if (question?.kind === "unasked") items[index] = { ...question, settled }
        if (question?.kind !== "question") break
        items[index] = { ...question, settled }
        changeTool(question.tool, { asked: settled })
        break
      }
      case "unasked": {
        const { id, name } = entry
        if (!entry.subagent) {
          if (!isText(entry.tool)) break
          if (find(entry.tool) >= 0) changeTool(entry.tool, { unasked: id })
          else items.push({ kind: "unasked", id, name, tool: entry.tool })
          break
        }
        const { input, start, length } = entry
        const did = isRecord(input) ? { input } : isText(start) && typeof length === "number" ? { start, length } : undefined
        items.push({ kind: "unasked", id, name, ...(did && { did }) })
        break
      }
      case "input":
        changeTool(entry.id, { input: entry.input })
        break
      case "result":
        // Of those from before, a text may only have ended after the result.
        changeTool(entry.id, { result: { failed: entry.failed, text: entry.text }, ...(ready && { waits: false }) })
        break
    }
  }
  return { ...before, items, working, ready, place, limited }
}

/** Whether a text is still to come that belongs above this. */
export const isEarly = ({ items }: Conversation, item: Item) =>
  item.kind === "tool" && Boolean(item.waits && item.follows?.some((id) => !items.some((one) => one.id === id)))

/** Says what became of the pictures that came since the agent last did something. */
function markPictures(items: Item[], from: "shown" | "refused", to: "shown" | "refused") {
  const last = items.findLastIndex(({ kind }) => kind === "text" || kind === "tool" || kind === "ended")
  for (const [index, item] of items.entries()) {
    if (index <= last || item.kind !== "prompt") continue
    const files = item.files.map((file) => (file.picture === from ? { ...file, picture: to } : file))
    items[index] = { ...item, files }
  }
}
