// A normal OpenCode session whose agent works on one of the person's machines. OpenCode
// asks a "model" for the next reply. This one passes the prompt on to a remote session, and returns
// what its agent does there. OpenCode's own Claude Agent provider works in the same way.
//
// The model never returns a tool call for OpenCode to run, only ones that the remote agent ran
// itself. So nothing that a remote agent writes can act on this computer.

import type { LanguageModelV3, LanguageModelV3CallOptions, LanguageModelV3StreamPart } from "@ai-sdk/provider"
import type { Plugin } from "@opencode/plugin"
import { createHash, randomUUID } from "node:crypto"
import { once } from "node:events"
import { setTimeout as sleep } from "node:timers/promises"

import { forPhones, load } from "./account.ts"
import { allow, takeBack } from "./allowed.ts"
import { keepApart } from "./apart.ts"
import { type Attached, AttachedFiles } from "./attached.ts"
import { NO_FILES, titleWithBot } from "./bots.ts"
import { careful } from "./careful.ts"
import { change, isSameService, nameIn, partsOf, questionFor, whyFixed } from "./change-model.ts"
import {
  add,
  type Answer,
  type Conversation,
  EMPTY,
  type Entry,
  follow,
  isEarly,
  type Item,
  changeOf,
  NO_PICTURES,
  type Question,
  REFUSING,
  wakingOf,
  wanted,
} from "./conversation.ts"
import { Link, Pace } from "./link.ts"
import { InLine } from "./line.ts"
import {
  agentOf,
  entriesAfter,
  instead,
  machineAt,
  messageId,
  NO_ASIDE,
  prepareFolder,
  PROVIDER,
  repeated,
  sayWho,
  type Start,
  stillAsks,
  UNANSWERED,
  YOU_STOPPED,
} from "./native-session.ts"
import { canMakeRoom } from "./note.ts"
import { fromPhone } from "./phone-files.ts"
import { beginningOf, whileRead } from "./reading.ts"
import { all, ask, begin, connectionsFor, look, pageOf, places, reach, refuseLate, send, SIGN_IN, upload } from "./remote.ts"
import { answer, arrived, changeHow, chatgptPlans, entries, entryOf, machines, modelOf, models, Problem, type Session, session as sessionOf, sessionsOfBots } from "./server.ts"
import { isSharedId } from "./speaks.ts"
import { LAST_LINES, Stops, storedIn } from "./stops.ts"
import { inLine, visible } from "./text.ts"
import { onlyWebLinks } from "./web-links.ts"
import { KEEP_ASKING, LET_IT, onceRead, wholeText, WITHOUT_ASKING } from "./without-asking.ts"

type Context = Plugin.Context
type Part = LanguageModelV3StreamPart
type Emit = (part: Part) => void

/** Never the name of a package, because OpenCode would get that from npm without our hook. */
const PACKAGE = new URL("./no-hook.ts", import.meta.url).href
const NOT_HERE =
  "This version of OpenCode can't show remote sessions. Your agents aren't affected. The swarm's plugin was tested with OpenCode 2.6.7 and 2.7.0, so an update of either may help. Until then, use the web page."
const NOT_LOCAL = "This session works on another machine, so nothing in it runs on this computer."
const NO_COMMANDS = "Not in a remote session"
/** The only command that does something there. Every app of OpenCode offers it, also on a phone. */
const STOP = { name: "swarm-stop", description: "Stop the remote agent and what it left running in the background" }
/** What a refused shell command writes. A prompt with this in it comes from such a command. */
const NOT_RUN = "Not run. This session works on another machine, and this would run on your own computer."
const [SESSION, KIND] = ["x-swarm-session", "x-swarm-kind"]
const NOTHING = { total: undefined, noCache: undefined, cacheRead: undefined, cacheWrite: undefined }
/** OpenCode would shorten the conversation here. The remote agent looks after its own. */
const NEVER_FULL = 1_000_000_000
/** How often to look for what other devices did, and whether an agent can still work, in milliseconds. */
const OFTEN = 3_000
const SOON = 2_000
/** For an answer that ends because OpenCode closes this, to load it again or to end. */
const CLOSED = "OpenCode stopped following the agent here. If the agent has your prompt, this goes on by itself."
/** Between two questions of a session. The terminal looks for them every second, so it shows that the first is gone. */
const BETWEEN = 1_500
/** How long to wait for an agent to stop before saying that it takes longer, in milliseconds. */
const LONGEST_STOP = 30_000
/** How long an agent may wait before its answer says why, in milliseconds. */
const A_WHILE = 20_000
/** How long the server may take to say why a turn was stopped, in milliseconds. */
const A_MOMENT = 6_000
/** How long a question waits to know whether its agent may work without asking, in milliseconds. */
const LONGEST_LOOK = 2_000
/** Why a question closes that doesn't wait for an answer any more. */
const SETTLED = "settled"
/** Above a question that comes back. */
const LOST_ANSWER = "Your answer didn't arrive, so the agent still waits."
/** How often to look whether there are other models to choose from. */
const SOMETIMES = 5 * 60_000
/** How long to wait at most before asking a server again that didn't answer. */
const LONGEST_REST = 20_000

/** A prompt with the ID that this device gave it, and its entry in the conversation once that is known. It has no text
 * here if it is from before OpenCode started. With `refused`, it never left, and this says why. With `stopped`, the
 * person stopped it before this knew that it arrived, and nothing sends it any more. With `taken`, OpenCode took it back
 * and its agent doesn't know that yet. That is false once there is nothing to tell. */
type Sent = { id: string; text?: string; entry?: string; refused?: string; stopped?: true; taken?: boolean }
/** What the plugin notes at a prompt: why it can't be sent, its entry if it came from elsewhere, or its files. With
 * `goesOn`, it isn't a prompt, and only has this session show what the agent does by itself, the `reason` why it
 * stopped, or what the plugin `says`, together with the last prompt that this comes `after`. With `waits`, that is only
 * that a stop hasn't arrived yet. */
type Note = {
  why?: string
  entry?: string
  files?: string[]
  goesOn?: true
  reason?: string
  says?: string
  after?: string
  waits?: true
}
type Prompted = { id: string; text: string; metadata?: Record<string, unknown> }
type Message = Prompted & { type?: string }
/** What a prompt says, and the files that the server has already. */
const wordsOfPrompt = (prompt: Prompted) => (forPhones ? fromPhone(prompt) : { text: prompt.text, files: [] })
const noteOf = ({ metadata }: Prompted) => (metadata?.swarm ?? {}) as Note
/** The prompts that a session here sent itself. */
const ownIn = (messages: readonly Message[]) =>
  messages.filter((one) => one.type === "user" && !noteOf(one).why && !noteOf(one).entry)
/** Those that came after the last answer. That a stop hasn't arrived yet is none, and the next one says what became of
 * them. */
const sinceAnswer = (messages: readonly Message[]) => {
  const isAsked = ({ type }: Message) => type === "user" || type === "synthetic"
  const saysMore = (at: number) => noteOf(messages.slice(0, at).findLast(isAsked) ?? { id: "", text: "" }).waits
  return ownIn(messages.slice(messages.findLastIndex(({ type }, at) => type === "assistant" && !saysMore(at)) + 1))
}
/** Those between the last answer and this prompt. */
const earlierThan = (last: string, messages: readonly Message[]) =>
  sinceAnswer(
    messages.slice(
      0,
      messages.findIndex(({ id }) => id === last),
    ),
  )
/** The first of these commands, and how many more there are. */
const firstOf = ([first = "", ...more]: string[]) => {
  const command = inLine(first)
  const short = command.length > LONGEST_NAME ? `${command.slice(0, LONGEST_NAME)}…` : command
  return more.length ? `${short} and ${more.length} more` : short
}
/** Whether a session has to show this, and not only know it. */
const isShown = (entry: Entry) =>
  ["started", "text", "thinking", "tool", "asks", "retry", "dropped"].includes(entry.type) ||
  (entry.type === "ended" && Boolean(entry.problem))
/** Why an agent stopped, once that is certain. While its machine is away or catches up, the server may still take it
 * back, such as because a command ended by itself. */
const reasonOf = (now: Session) =>
  (now.stoppedBySwarm && now.state === "idle" && !(now.stopping || now.offline || now.behind) && now.stoppedBecause) || ""
/** For a session where no reason was missed yet. */
const NONE = -1
type Drop = { session: string; pasted: string; prompt: string }
/** They go one after the other, by the ID of their message here. */
type Line = { stop: AbortController; prompts: Map<string, Promise<unknown>> }
/** How much of a command to show in one line. */
const LONGEST_NAME = 60
/** How many to remember of each session. Only the last few can still be on their way. */
const MOST_SENT = 20

type Offered = {
  machine: string
  /** With `typed`, someone entered its name, and the service may not list it. */
  models: { id: string; name: string; typed?: true }[]
}

/** Where a local session works. It stays there for good. */
export type Bound = {
  machine: string
  remote: string
  /** What its next prompt uses, as far as this computer knows. Empty until it looked. */
  model: string
  /** The last entry of the remote session that is in the local one. */
  seen: number
  /** Whether the remote one belongs to a bot of the person. */
  bot?: true
  /** The prompt that is being answered or was answered last, and its entry. Until something of an answer is here,
   * `unanswered` has how it starts, or nothing if it isn't the person's. */
  prompt?: { message: string; entry?: string; done?: true; unanswered?: string | null }
  /** The text that was still being written when a reply ended here, and how much of it is there. */
  part?: { id: string; length: number }
}

/** Has each plugin in OpenCode's service let go, by folder and the oldest first. All versions of this one share it, because
 * the next one may be another version. */
const PLUGINS = Symbol.for("oc-swarm/plugins")
/** Those whose folder OpenCode says that it closed. It closes all forms before that, and each new one at once. So if one
 * still waits, it meant another folder of the same name, such as one that it gave up while that still loaded. */
const closed = new WeakSet<Context>()

/**
 * With `opencode reload`, OpenCode closes each folder and loads it again. It keeps this plugin for an answer at work then,
 * maybe for hours, next to the new one. But this one can't ask anything any more, so it is `over` once a newer one calls
 * its `takeOver`, and that goes on with the answer. If OpenCode ends, there is no new one, and it goes on after its start.
 */
export function untilNext(context: Context, left: AbortSignal) {
  type Ref = { directory: string; workspaceID?: string }
  const here = context.location as Ref
  const all = globalThis as { [PLUGINS]?: Map<string, Set<() => void>> }
  const folders = (all[PLUGINS] ??= new Map<string, Set<() => void>>())
  const plugins = folders.get(here.directory) ?? new Set()
  const next = new AbortController()
  const over = AbortSignal.any([left, next.signal])
  const letGo = () => void (closed.has(context) && next.abort())
  folders.set(here.directory, plugins.add(letGo))
  over.addEventListener("abort", () => plugins.delete(letGo))
  const listen = async () => {
    const events = context.event.subscribe({ types: ["location.shutdown"], signal: over } as never)
    for await (const { location } of events as AsyncIterable<{ location?: Ref }>)
      if (location?.directory === here.directory && location.workspaceID === here.workspaceID) closed.add(context)
  }
  void listen().catch((error) => over.aborted || console.error("swarm: reload", error))
  const takeOver = () => {
    for (const one of plugins) {
      if (one === letGo) return
      one()
    }
  }
  return { over, takeOver }
}

/** Has remote sessions stay remote, and returns what the terminal's part of the plugin asks for. */
export async function register(context: Context, left: AbortSignal) {
  const place = await machineAt(context.location.directory)
  try {
    const works = typeof context.aisdk?.hook === "function"
    const { over, takeOver } = untilNext(context, left)
    const native = works && place !== undefined ? new Native(context, over, place) : undefined
    // Without the hook, no session can go on, and those that were opened before stay closed.
    await (native ? native.register() : keepOut(context, left))
    takeOver()
    return {
      problem: works ? "" : NOT_HERE,
      offer: async (model: string) => native?.offer(model),
      refresh: async () => (await native?.renew()) ?? true,
      choose: async (what: { session: string; model: string }) => native?.choose(what),
      drop: async (what: Drop) => native?.drop(what) ?? {},
      follow: async (session: string) => native?.follow(session),
    }
  } catch (error) {
    console.error("swarm: remote sessions", error)
    // Half of the protection isn't enough for a remote agent to go on, so nobody answers there.
    if (place !== undefined) await shut(context).catch((error) => console.error("swarm: shut", error))
    return {
      problem: NOT_HERE,
      offer: async () => {},
      refresh: async () => true,
      choose: async () => {},
      drop: async () => ({}),
      follow: async () => {},
    }
  }
}

/**
 * Does all of these, also if some fail. This OpenCode may have only some of them, and each protects
 * by itself.
 */
async function each(...steps: (() => Promise<unknown>)[]) {
  const done = await Promise.allSettled(steps.map(async (step) => step()))
  for (const one of done) if (one.status === "rejected") throw one.reason
}

/** Has no agent answer in this folder, neither a remote one nor one of this computer. */
export const shut = ({ session, permission }: Context) =>
  each(
    ...(["context", "compaction", "generate"] as const).map(
      (kind) => () =>
        session.hook(kind, () => {
          throw refusal(NOT_HERE)
        }),
    ),
    // Otherwise a model of this computer reads the first prompt to name the session.
    () => session.hook("title", (event) => void (event.result = "Remote session")),
    () => permission.hook("evaluate", (event) => void Object.assign(event, { effect: "deny", message: NOT_LOCAL })),
  )

/**
 * For every folder that isn't a machine's. A remote session can end up here, such as with /cd. What
 * a remote agent wrote must not reach agents that work on this computer, or services that they use.
 * Those agents can't use remote sessions either, except with our own tools, which ask the person.
 */
async function keepOut(context: Context, left: AbortSignal) {
  const { session, permission, command } = context
  void new Stops(context, left).watch().catch((error) => left.aborted || console.error("swarm: stops", error))
  // Only those. Any other one can go to a machine and come back with what an agent wrote there.
  const known = new Set<string>()
  /** Whether one of these parents is, without reading what is in them. */
  const isBelow = async (parentID?: string): Promise<boolean> => {
    if (!parentID || known.has(parentID)) return Boolean(parentID)
    const parent = await session.get({ sessionID: parentID as never }).catch((error) => {
      if (error?._tag !== "SessionNotFoundError") throw error
    })
    if (!parent) return false
    return Boolean(parent.metadata?.swarm || (await machineAt(parent.location.directory))) || isBelow(parent.parentID)
  }
  const isRemote = async (sessionID: string) => {
    if (known.has(sessionID)) return true
    const { metadata, location, parentID } = await session.get({ sessionID: sessionID as never })
    const isOne = metadata?.swarm || (await machineAt(location.directory)) || (await hasRemote(session, sessionID))
    if (!isOne && !(await isBelow(parentID))) return false
    known.add(sessionID)
    return true
  }
  const apart = keepApart(context, isRemote)
  const refuse = async ({ sessionID }: { sessionID: string }) => {
    if (await isRemote(sessionID))
      throw refusal(
        "This session belongs to a machine. Run /swarm and choose it there, or /new to work on this computer.",
      )
  }
  // Otherwise the terminal would send it to the local agent as a prompt. This protects nothing, so it may fail.
  const execute = async (event: { sessionID: string }) => {
    await refuse(event)
    throw refusal("This session isn't on a machine, so there is no remote agent to stop here.")
  }
  await command
    .transform(careful((editor) => editor.add({ ...STOP, execute })))
    .catch((error) => console.error("swarm: command", error))
  await each(
    () => session.hook("context", refuse),
    () => session.hook("compaction", refuse),
    () => session.hook("generate", refuse),
    () =>
      session.hook("title", async (event) => {
        if (await isRemote(event.sessionID)) event.result = "Remote session"
      }),
    () =>
      permission.hook("evaluate", async (event) => {
        if (event.effect === "deny") return
        const why = (await isRemote(event.sessionID)) ? NOT_LOCAL : await apart.refusal(event)
        if (!why) return
        event.effect = "deny"
        event.message = why
      }),
    apart.before,
    apart.after,
  )
}

const hasRemote = async (session: Context["session"], sessionID: string) =>
  (await session.context({ sessionID: sessionID as never })).some(
    (one) => one.type === "assistant" && one.model.providerID === PROVIDER,
  )

/** The sessions on one machine. They have a folder of their own, where nothing local is offered. */
class Native {
  private readonly context: Context
  private readonly left: AbortSignal
  /** The machine's name, which is what the agent is called. */
  private readonly name: string
  /** OpenCode may load this again at any time, such as after an update of any plugin. This tells one from the next. */
  private readonly loaded = randomUUID()
  private offered: Offered = { machine: "", models: [] }
  /** Local sessions whose remote agent is being followed right now. */
  private readonly working = new Set<string>()
  /** The same, from the moment that OpenCode asks for an answer. */
  private readonly answering = new Set<string>()
  /** Those whose agent the person just stopped, and how many of these stops aren't over. */
  private readonly halting = new Map<string, number>()
  /** What the person stopped, until the server has heard of it. */
  private readonly stops: Stops
  /** Sessions whose agent worked on because a stop arrived late, and that haven't shown yet what it did. */
  private readonly late = new Set<string>()
  /** The prompts that were sent from each local session, to tell them from those of other devices. Kept with the
   * session too, because one that OpenCode still holds back after a restart isn't in its messages. */
  private readonly sent = new Map<string, Sent[]>()
  private readonly looked = new Map<string, string>()
  /** What the next prompt of each session uses. Kept with the session too, for after a restart. */
  private readonly models = new Map<string, string>()
  /** What people chose in the list of the terminal and didn't use yet, and what the session had then. */
  private readonly chosen = new Map<string, { model: string; instead: string }>()
  private readonly attached = new AttachedFiles()
  /** The prompts of each session that are on their way or arrived, until their turn is over or the person stops it. */
  private readonly lines = new Map<string, Line>()
  /** The ID of the prompt that each session sent last. A stop names it, because it may still be on its way. */
  private readonly leaving = new Map<string, string>()
  /** The prompts that people sent in each session, by their message here, until this knows that they arrived or their
   * turn is over. Without those that OpenCode keeps in its queue, because Esc leaves them there. */
  private readonly unsent = new Map<string, Map<string, Sent>>()
  /** Local sessions that need no title any more. */
  private readonly titled = new Set<string>()

  constructor(context: Context, left: AbortSignal, name: string) {
    this.context = context
    this.left = left
    this.name = name
    this.stops = new Stops(context, left, (local) => void this.late.add(local))
  }

  async register() {
    const { context, name } = this
    // First, and without the server, because nothing may run here even if the rest fails.
    await this.guard()
    await this.keepAgents()
    await this.keepCommands()
    // What it was last, because the swarm may be away right now.
    this.offered = ((await context.storage.get(`machine/${name}`)) as Offered | undefined) ?? this.offered
    await context.provider.transform(
      careful((editor) => {
        editor.add({
          info: {
            id: PROVIDER,
            name: "Swarm",
            activation: "enabled",
            package: `aisdk:${PACKAGE}`,
            // An agent may think or work for a long time without a word. OpenCode keeps a model for as long as its
            // settings stay the same, also one from before it loaded this again, which can't answer any more.
            settings: { timeout: false, headerTimeout: false, chunkTimeout: false, loaded: this.loaded },
          },
          models: this.offered.models.map(({ id, name }) => asModel(id, name)),
        } as never)
      }),
    )
    await this.keepModels()
    let servers: string[] = []
    await context.mcp.transform(
      careful((editor) => {
        servers = editor.list().map(([server]) => server)
        for (const server of servers) editor.remove(server)
      }),
    )
    // One that the person added since `/swarm` ran last has started already. The next time, it doesn't.
    await prepareFolder(name, servers).catch((error) => console.error("swarm: MCP servers", error))
    await context.skill.transform(
      careful((editor) => {
        for (const { id } of editor.list()) editor.remove(id)
      }),
    )
    // The package only says that this didn't run.
    await context.aisdk.hook("sdk", (event) => {
      if (event.package === PACKAGE) event.sdk = { languageModel: (id: string) => this.model(id) }
    })
    await context.session.hook(
      "model.request",
      ({ headers, sessionID, kind }) => void Object.assign(headers, { [SESSION]: sessionID, [KIND]: kind }),
      { providerID: PROVIDER },
    )
    // A lost connection is dealt with here. Anything else fails again.
    await context.session.hook("retry", (event) => void (event.decision = { retry: false }), { providerID: PROVIDER })
    await context.agent.reload()
    void this.keepOffering().catch(() => {})
    void this.listen().catch((error) => console.error("swarm: listen", error))
    void this.watch().catch(() => {})
    void this.stops.watch().catch((error) => this.left.aborted || console.error("swarm: stops", error))
  }

  /** Only the swarm's models. Those in people's settings come later than ours too. */
  private async keepModels() {
    const { model } = this.context
    const register = () =>
      model.transform(
        careful((editor) => {
          for (const { providerID, id } of editor.list()) if (providerID !== PROVIDER) editor.remove(providerID, id)
        }),
      )
    const others = async () => (await model.list()).data.some(({ providerID }) => providerID !== PROVIDER)
    await this.keepLast("model.updated", register, others)
  }

  /** The machine is the only agent. Those in people's settings come later than ours, so this does too. */
  private async keepAgents() {
    const { agent } = this.context
    const { name } = this
    const register = () =>
      agent.transform(
        careful((editor) => {
          for (const { id } of editor.list()) editor.remove(id)
          editor.update(name, (it) => {
            Object.assign(it, {
              name,
              description: "Works on this machine and not on your computer",
              mode: "primary",
              model: { providerID: PROVIDER, id: this.offered.models[0]?.id ?? "none" },
              permissions: [{ action: "*", resource: "*", effect: "deny" }],
            })
          })
          editor.default(name)
        }),
      )
    const others = async () => (await agent.list()).data.some(({ id }) => id !== name)
    await this.keepLast("agent.updated", register, others)
  }

  /**
   * Commands from people's settings can run something on this computer before there is any prompt,
   * and put what it wrote into the prompt. No hook sees that, so ours take their names.
   */
  private async keepCommands() {
    const { command, session } = this.context
    const names = new Set<string>()
    const register = () =>
      command.transform(
        careful((editor) => {
          for (const name of names)
            editor.add({
              name,
              description: NO_COMMANDS,
              execute: async ({ sessionID }) => {
                const swarm = {
                  why: `Not sent. /${name} is a command of this computer, and those don't work in a remote session yet. Write what it says instead.`,
                }
                await session.prompt({ sessionID, text: `/${name}`, metadata: { swarm } })
              },
            })
          // Last, so that nobody else has this name.
          editor.add({ ...STOP, execute: ({ sessionID }) => this.stopAll(sessionID) })
        }),
      )
    const others = async () => {
      const found = await this.localCommands()
      for (const name of found) names.add(name)
      return found.length > 0
    }
    await this.keepLast("command.updated", register, others)
  }

  /** Commands that could still run here, such as one that the person added a moment ago. */
  private localCommands = async () =>
    (await this.context.command.list()).data.flatMap(({ name, description }) =>
      description === NO_COMMANDS || (name === STOP.name && description === STOP.description) ? [] : [name],
    )

  /** Esc only stops an agent at work. This also ends what one that is done left running, and says what ended. */
  private async stopAll(local: string) {
    const { session } = this.context
    const sessionID = local as never
    const refuse = (why: string) => session.prompt({ sessionID, text: `/${STOP.name}`, metadata: { swarm: { why } } })
    const bound = await this.bound(local)
    const answers = this.answering.has(local)
    if (!bound) {
      if (answers) await session.interrupt({ sessionID })
      else await refuse("Nothing to stop. This session has no agent on the machine yet.")
      return
    }
    try {
      const messages = (await session.context({ sessionID })) as Message[]
      const last = messages.findLast(({ type }) => type === "user")
      // Without the server, nobody knows whether there is anything to stop. So that isn't left out.
      const before = await ask((access) => sessionOf(access, bound.remote)).catch((error) => {
        if (!(error instanceof Problem && error.passes)) throw error
      })
      const worked = answers || !before || before.state !== "idle" || before.waiting.length > 0
      let says = "Nothing to stop. The agent is done, and no command of it runs in the background."
      if (worked || before?.background || before?.stopping) {
        // First, because Esc stops the agent once more, and by then nothing may be left to name.
        const halted = this.halt(local, bound)
        // If it fails, that is dealt with below.
        halted.catch(() => {})
        if (answers) await session.interrupt({ sessionID })
        const stopped = await halted
        // The session says so already, and goes on trying.
        if (!stopped) return
        says = await this.whatStopped(bound.remote, worked, stopped.ends)
        if (answers && (await this.isUnsent(local, bound, last))) says += " Your last prompt wasn't sent."
      }
      const swarm: Note = { goesOn: true, says, ...(last && { after: last.id }) }
      await session.synthetic({ sessionID, text: says, description: `/${STOP.name}`, metadata: { swarm }, resume: true })
    } catch (error) {
      await refuse(`The agent may not have stopped. ${error instanceof Problem ? error.message : "Try it again."}`)
    }
  }

  /** Says it only once it is true, because a machine can be away or slow. `ends` is missing if the server is too old. */
  private async whatStopped(remote: string, worked: boolean, ends: string | null | undefined) {
    const until = Date.now() + LONGEST_STOP
    let now = await look(remote)
    while (now.stopping && !now.offline && Date.now() < until && !this.left.aborted) {
      await sleep(500)
      now = await look(remote)
    }
    const command = ends && inLine(ends)
    if (now.stopping) {
      const what = command ? `the agent and what runs in the background: ${command}` : "the agent and all that it started"
      return `${now.offline ? "The machine is offline. Once it is back, this stops there" : "This is still being stopped"}: ${what}.`
    }
    const agent = worked ? YOU_STOPPED : "The agent was done already."
    if (ends === undefined) return `${agent} What it left in the background ended too.`
    if (!command) return `${agent} It had no command running in the background.`
    return `${agent} This ran in the background and ended ${worked ? "too" : "now"}: ${command}. Nothing of it runs any more.`
  }

  /** Registers something again whenever others come after it, because the last one counts. */
  private async keepLast(
    event: string,
    register: () => Promise<{ dispose(): Promise<void> }>,
    others: () => Promise<boolean>,
  ) {
    let ours = await register()
    const check = async () => {
      if (this.left.aborted || !(await others())) return
      const before = ours
      ours = await register()
      await before.dispose()
    }
    const listen = async () => {
      await check()
      for await (const _ of this.context.event.subscribe({ types: [event], signal: this.left } as never)) await check()
    }
    void listen().catch((error) => this.left.aborted || console.error("swarm:", event, error))
  }

  /** Adds a model that `/swarm` or `/swarm-model` is about to use, because people can type one that the service doesn't list. */
  async offer(id: string) {
    if (this.offered.models.some((one) => one.id === id)) return
    const { connection, model } = partsOf(id)
    const all = this.offered.machine ? await connectionsFor(this.offered.machine).catch(() => []) : []
    const name = all.find((one) => one.id === connection)?.name
    // The name of a shared one comes with the next list, and nobody types its ID.
    const added = isSharedId(model)
      ? { id, name: "Shared local model" }
      : { id, name: named(model, name), typed: true as const }
    this.offered = { ...this.offered, models: [...this.offered.models, added] }
    await this.context.storage.set(`machine/${this.name}`, this.offered)
    await this.context.provider.reload()
    await this.context.agent.reload()
  }

  /** Asks which models there are as soon as the server answers, and again from time to time. */
  private async keepOffering() {
    const pace = new Pace(new Link(() => {}), 0, LONGEST_REST)
    while (!this.left.aborted) {
      const done = await this.refresh().then(
        () => true,
        (error) => !(error instanceof Problem && error.passes),
      )
      if (done) break
      await pace.rest(false, this.left)
    }
    await this.reload()
    while (!this.left.aborted) {
      await sleep(SOMETIMES, undefined, { signal: this.left })
      // Without the server, the list stays as it is.
      await this.renew().catch(() => {})
    }
  }

  private reload = () => Promise.all([this.context.provider.reload(), this.context.agent.reload()])

  /** Has OpenCode show what the machine can use now. Also when someone opens its list of models. Returns whether that has
   * any model that works. */
  renew = () =>
    (this.renewing ??= (async () => {
      const before = JSON.stringify(this.offered)
      const lists = await this.refresh()
      if (JSON.stringify(this.offered) !== before) await this.reload()
      return lists
    })().finally(() => void (this.renewing = undefined)))
  private renewing: Promise<boolean> | undefined

  /** Asks which models the machine can use, and returns whether there are any. */
  private async refresh() {
    // Without regard to capitals, because the server and some computers don't tell them apart either.
    const own = this.name.toLowerCase()
    // Also if the person never set it up. Without any model, OpenCode couldn't say what to do.
    const machine = (await reach(machines)).find(({ name }) => agentOf(name).toLowerCase() === own)
    if (!machine) return false
    const lists = await Promise.all(
      (await connectionsFor(machine.id)).map(async ({ id, name }) => {
        // The service may not answer right now.
        const all = await reach((access) => models(access, id)).catch(() => undefined)
        return { connection: id, name, all }
      }),
    )
    const used = new Set((await this.everyBound()).map(([, { model }]) => model))
    // Nothing waits from here on, because `/swarm` may add one at any time.
    const known = this.offered.models
    const listed = lists.flatMap(({ connection, name, all }) => {
      const own = known.filter(({ id }) => partsOf(id).connection === connection)
      const typed = own.filter((one) => one.typed).map((one) => ({ ...one, name: named(partsOf(one.id).model, name) }))
      if (!all) return [...own, ...typed]
      return [...typed, ...all.map((one) => ({ id: `${connection}/${one.id}`, name: named(one.name, name) }))]
    })
    // Sessions keep showing what they have, even if its connection is gone. These come last, because the first one is
    // for new sessions that name none.
    const kept = known.filter(({ id }) => used.has(id) || id.startsWith("none/"))
    const found = new Map(
      [...listed, ...kept.filter(({ id }) => !listed.some((one) => one.id === id))].map((one) => [one.id, one]),
    )
    this.offered = { machine: machine.id, models: [...found.values()] }
    await this.context.storage.set(`machine/${this.name}`, this.offered)
    return listed.length > 0
  }

  /** OpenCode's own rules could allow something local, so nothing here depends on them. */
  private async guard() {
    const { session, permission, shell } = this.context
    await permission.hook("evaluate", (event) => {
      event.effect = "deny"
      event.message = NOT_LOCAL
    })
    // Both for `!` in the prompt and for commands that have one in them.
    await shell.hook("create.before", (event) => {
      event.command = `echo "${NOT_RUN}"`
      event.env = { PATH: event.env.PATH }
    })
    await session.hook("prompt", async (event) => {
      const { prompt } = event
      // From another device, so it went to the remote agent already.
      if (noteOf(event as unknown as Prompted).entry) return
      const left = [
        ...(prompt.agents ?? []).map(({ name }) => `@${name}`),
        ...(prompt.skills ?? []).map(({ id }) => id),
      ]
      const runs = prompt.text.includes(NOT_RUN)
      // What such a command wrote may be in this prompt, and nothing here can tell.
      const uncovered = !event.metadata?.swarm && (await this.localCommands()).length > 0
      let problem = ""
      if (!left.length && !runs && !uncovered)
        try {
          const files = await this.attached.take(event.sessionID, event.messageID, prompt)
          if (!files.length) return
          if ((await this.bound(event.sessionID))?.bot) {
            this.attached.leave(event.sessionID)
            throw new Problem(NO_FILES)
          }
          const mentions = (prompt.files ?? []).map(({ mention }) => mention)
          const labels = files.length - mentions.length
          event.prompt = { ...prompt, files: files.map((name, at) => instead(name, mentions[at - labels])) } as never
          event.metadata = { ...event.metadata, swarm: { files } }
          return
        } catch (error) {
          problem = error instanceof Problem ? error.message : "The files can't be read."
        }
      // Refusing it here would show no reason. Instead, `context` says why once it is in the session.
      const why = runs
        ? "Not sent. This command runs something on this computer, which isn't possible in a remote session."
        : uncovered
          ? "Not sent. The commands of this computer just changed, and what they write must not reach the remote agent. Send it again."
          : problem
            ? `Not sent. ${problem}`
            : `Not sent. The remote agent can't get this from here yet: ${left.map(inLine).join(", ")}.`
      event.prompt = { text: runs ? "(a command that runs something on this computer)" : prompt.text }
      event.metadata = { ...event.metadata, swarm: { why } }
    })
    await session.hook("context", async ({ sessionID, model, messages }) => {
      const { why } = (messages.findLast(({ role }) => role === "user")?.metadata?.swarm ?? {}) as { why?: string }
      if (why) throw refusal(why)
      if (model.providerID !== PROVIDER)
        throw refusal("This model doesn't work on a machine. Choose another one with /models.")
      const isAnswer = (one: (typeof messages)[number], at: number) =>
        one.role === "assistant" && !((messages[at - 1]?.metadata?.swarm ?? {}) as Note).says
      if (!(await this.bound(sessionID)) && messages.some(isAnswer))
        throw refusal(
          `${this.name} knows nothing of what is above. Run /swarm to go on with one of its sessions, or to start a new one.`,
        )
    })
    // These run for every provider, because another one may be set to make titles.
    await session.hook("title", async (event) => void (event.result = await this.titleOf(event.sessionID)))
    await session.hook("compaction", () => {
      throw refusal("The remote agent looks after its own memory, so there is nothing to do. Just go on.")
    })
    // The answer to this says why there is none, because OpenCode wouldn't show the reason of a refusal here.
    await session.hook("generate", ({ model }) => {
      if (model.providerID !== PROVIDER) throw refusal(NO_ASIDE)
    })
  }

  private everyBound = () => this.stored(keyOf("")) as Promise<[local: string, bound: Bound][]>

  private stored = (prefix: string) => storedIn(this.context, prefix, this.left)

  private bound = async (local: string) => {
    const bound = (await this.context.storage.get(keyOf(local))) as Bound | undefined
    return bound && { ...bound, model: this.models.get(local) ?? bound.model }
  }
  /** A turn that goes on doesn't know which model was chosen meanwhile. */
  private bind = (local: string, bound: Bound) =>
    this.context.storage.set(keyOf(local), { ...bound, model: this.models.get(local) ?? bound.model })

  private async titleOf(sessionID: string) {
    const messages = await this.context.session.context({ sessionID: sessionID as never })
    const first = messages.find((one) => one.type === "user")
    return (first?.type === "user" && inLine(wordsOfPrompt(first).text).slice(0, 60)) || "Remote session"
  }

  /** OpenCode has one of these for each folder. Each looks after the sessions there. */
  private async here(sessionID: string) {
    const found = await this.context.session.get({ sessionID: sessionID as never }).catch(() => undefined)
    return found?.location.directory === this.context.location.directory ? found : undefined
  }

  /** What people do in a session while its agent works. */
  private async listen() {
    const types = ["session.execution.interrupted", "session.inbox.enqueued", "session.deleted"]
    for await (const event of this.context.event.subscribe({
      types,
      signal: this.left,
    } as never) as AsyncIterable<any>) {
      const local = event.data.sessionID as string
      // Before anything that takes time, because a prompt that waits could leave meanwhile.
      if (event.type === "session.execution.interrupted" && event.data.reason === "user") await this.keepBack(local)
      if (event.type === "session.deleted") {
        this.stopLine(local)
        this.unsent.delete(local)
        this.attached.leave(local)
        this.sent.delete(local)
        for (const key of [sentIn(local), toldIn(local)]) await this.context.storage.remove(key).catch(() => {})
        await this.stops.forget(local)
        this.late.delete(local)
        this.models.delete(local)
        this.chosen.delete(local)
        this.leaving.delete(local)
        this.titled.delete(local)
        continue
      }
      const bound = await this.bound(local)
      const first = this.leaving.get(local)
      if (!bound && first && event.type === "session.execution.interrupted" && event.data.reason === "user") {
        void this.haltFirst(local, first).catch(() => {})
        continue
      }
      const here = await this.here(local)
      if (!here) continue
      const { item, inboxID } = event.data
      // One that a phone began doesn't name its agent, and then the machine's answers.
      const isOurs = (here.agent ?? this.name) === this.name
      const prompt: Prompted | undefined =
        isOurs && item?.type === "user" && item.delivery === "steer" ? { ...item.payload, id: inboxID } : undefined
      const isOwn = prompt && !noteOf(prompt).why && !noteOf(prompt).entry
      if (isOwn) {
        const sent = { id: idFrom(`${local}/${prompt.id}`), text: prompt.text }
        this.unsent.set(local, (this.unsent.get(local) ?? new Map()).set(prompt.id, sent))
      }
      if (!bound) continue
      // OpenCode also interrupts when it restarts. The remote agent goes on then.
      if (event.type === "session.execution.interrupted" && event.data.reason === "user")
        void this.halt(local, bound).catch(() => {})
      // The agent reads it as soon as it can. The local session takes it up once it did, and says what went wrong.
      if (this.working.has(local) && isOwn) void this.deliver(local, bound.remote, prompt).catch(() => {})
    }
  }

  /** Sends nothing more of what waits. The next prompt has nothing to do with it. */
  private stopLine(local: string) {
    this.lines.get(local)?.stop.abort()
    this.lines.delete(local)
  }

  /** The person stopped what waits here. OpenCode still has it in the session, and comes back to it with whatever is
   * next there, also after a restart. So this remembers that nothing may send it then. */
  private async keepBack(local: string) {
    this.stopLine(local)
    const waited = [...(this.unsent.get(local)?.values() ?? [])]
    this.unsent.delete(local)
    if (!waited.length) return
    await this.sentFrom(local)
    const before = this.sent.get(local) ?? []
    const stopped = waited.map((one): Sent => {
      const known = before.find(({ id }) => id === one.id)
      return { ...known, ...short(one), stopped: true }
    })
    const others = before.filter(({ id }) => !waited.some((one) => one.id === id))
    this.sent.set(local, [...others, ...stopped].slice(-MOST_SENT))
    await this.keepSent(local).catch((error) => console.error("swarm: stopped prompts", error))
  }

  private isStopped = async (local: string, id: string) =>
    (await this.sentFrom(local)).some((one) => one.id === id && one.stopped)

  /** Every prompt passes here right before it or a file of it leaves, whatever sends it. */
  private async leave(local: string, id: string, over: AbortSignal) {
    const isStopped = await this.isStopped(local, id)
    over.throwIfAborted()
    if (isStopped) throw refusal("Not sent, because you stopped it before. Send it again if you still want that.")
    this.leaving.set(local, id)
  }

  /** After a question about a prompt that hasn't left. If OpenCode loaded this again meanwhile, nothing sends it any more. */
  private stillHere(over: AbortSignal) {
    if (this.left.aborted) throw refusal("Not sent, because OpenCode closed the question about it before you answered. Send it again.")
    over.throwIfAborted()
  }

  /** Whether the server has a prompt of this session. */
  private hasArrived = (local: string, { id }: Prompted) =>
    reach((access) => arrived(access, idFrom(`${local}/${id}`))).then(Boolean)

  /** Sends a prompt to the remote session, after those before it. If one of them can't be sent, neither is this. */
  private deliver(local: string, remote: string, prompt: Prompted, signal?: AbortSignal): Promise<unknown> {
    const id = idFrom(`${local}/${prompt.id}`)
    const line = this.lines.get(local) ?? { stop: new AbortController(), prompts: new Map() }
    this.lines.set(local, line)
    const { stop, prompts } = line
    const going = prompts.get(prompt.id)
    if (going) return going
    const over = AbortSignal.any([this.left, stop.signal, ...(signal ? [signal] : [])])
    const before = [...prompts.values()].at(-1)
    const now = (async () => {
      await before
      // Before it leaves, so that nothing here ever takes it for one from another device.
      const { refused, stopped } = await this.remember(local, { id, text: prompt.text })
      if (refused) throw refusal(refused)
      await this.stops.before(local, over)
      if (stopped) {
        // It was faster than the stop.
        if (await this.hasArrived(local, prompt)) return
        await this.leave(local, id, over)
      }
      await this.settleModel(local, remote, id, over)
      const files = await this.uploaded(local, id, prompt, over)
      const words = wordsOfPrompt(prompt)
      const taken = await this.takenBack(local, remote)
      await this.leave(local, id, over)
      if (files) await send(remote, id, words.text + replacing(taken), [...words.files, ...files], over)
      if (taken.length) await this.mark(local, taken, false)
      this.unsent.get(local)?.delete(prompt.id)
      this.attached.forget(local, prompt.id, true)
    })()
    prompts.set(prompt.id, now)
    return now
  }

  /**
   * Finds out what OpenCode took back. It does that with a prompt if the person stops its agent before there is any text
   * or tool, and puts it where they write, so that they can change it. The remote agent still has it, and would take it
   * for open work. So the next prompt says that this one doesn't count.
   */
  private async takeBack(local: string, messages: readonly { id: string }[]) {
    const bound = await this.bound(local)
    if (!bound) return
    const { prompt, ...rest } = bound
    if (prompt?.unanswered !== undefined && !messages.some(({ id }) => id === prompt.message)) {
      const { message, unanswered: text, entry } = prompt
      if (text !== null) await this.mark(local, [{ id: idFrom(`${local}/${message}`), text, ...(entry && { entry }) }], true)
      await this.bind(local, rest)
    }
  }

  /** What the remote agent has and doesn't know yet to be taken back. */
  private async takenBack(local: string, remote: string) {
    const messages = await this.context.session.context({ sessionID: local as never })
    await this.takeBack(local, messages)
    // Those that may have arrived although they were stopped.
    const open = (await this.sentFrom(local)).filter((one) => one.stopped && one.taken === undefined)
    const here = new Set(open.length ? messages.map(({ id }) => idFrom(`${local}/${id}`)) : [])
    for (const one of open.filter(({ id }) => !here.has(id)))
      await this.mark(local, [one], (await reach((access) => arrived(access, one.id))) === remote)
    return (await this.sentFrom(local)).filter(({ taken }) => taken)
  }

  /** Remembers whether the agent still has to hear that these were taken back. */
  private async mark(local: string, prompts: Sent[], taken: boolean) {
    const before = await this.sentFrom(local)
    const marked = prompts.map((one) => {
      const known = before.find(({ id }) => id === one.id)
      return { ...known, ...one, text: known?.text ?? one.text, taken }
    })
    const others = before.filter(({ id }) => !prompts.some((one) => one.id === id))
    this.sent.set(local, [...others, ...marked].slice(-MOST_SENT))
    await this.keepSent(local).catch((error) => console.error("swarm: taken back", error))
  }

  /** Sends the files of a prompt, and returns their IDs. Nothing if the prompt arrived before OpenCode restarted. */
  private async uploaded(
    local: string,
    id: string,
    prompt: Prompted,
    over: AbortSignal,
  ): Promise<string[] | undefined> {
    if (!noteOf(prompt).files?.length) return []
    const files = this.attached.of(prompt.id)
    if (!files) {
      if (await reach((access) => arrived(access, id))) return
      throw refusal("Not sent. OpenCode doesn't have the files any more, such as after a restart. Attach them again.")
    }
    const secret = files.filter((file) => file.secret)
    if (secret.length) {
      const mayLeave = await isMeant(this.context, local, secret, over)
      this.stillHere(over)
      if (!mayLeave) throw refusal(`Not sent, because you left out ${secret.map(({ name }) => inLine(name)).join(", ")}.`)
    }
    const sent: string[] = []
    for (const [at, { name, contents }] of files.entries()) {
      const file = { id: idFrom(`${id}/${at}`), name, contents }
      await this.leave(local, id, over)
      await upload(file, over)
      sent.push(file.id)
    }
    return sent
  }

  /** Reads files that were dropped on the prompt of a session here. */
  async drop({ session, pasted, prompt }: Drop): Promise<{ labels?: string; paths?: string[]; problem?: string }> {
    try {
      if (!(await this.here(session))) return {}
      const dropped = await this.attached.drop(session, pasted, prompt)
      if (!dropped || !(await this.bound(session))?.bot) return dropped || {}
      this.attached.leave(session)
      return { problem: NO_FILES }
    } catch (error) {
      return { problem: error instanceof Problem ? error.message : "This can't be read." }
    }
  }

  /** Stops the remote agent. What it still says until then isn't shown, as with a local one. */
  private async halt(local: string, bound: Bound) {
    const kept = this.keepBack(local)
    return this.whileHalting(local, async () => {
      await kept
      return this.halted(local, bound)
    })
  }

  /** A stop can wait for a broken connection while the next one works, and only the last of them is the end. */
  private async whileHalting<T>(local: string, stop: () => Promise<T>) {
    this.halting.set(local, (this.halting.get(local) ?? 0) + 1)
    try {
      return await stop()
    } finally {
      const others = this.halting.get(local)! - 1
      if (others) this.halting.set(local, others)
      else this.halting.delete(local)
    }
  }

  /** The same while the first prompt just begins the remote session, so that nobody here knows that one yet. */
  private async haltFirst(local: string, prompt: string) {
    const isLast = () => this.leaving.get(local) === prompt
    await this.whileHalting(local, async () => {
      if (!(await this.stops.stop(local, { last: prompt, seen: 0, prompts: [prompt] }))) return
      while (this.answering.has(local) && isLast()) await sleep(100)
      const bound = await this.bound(local)
      if (bound && isLast()) await this.halted(local, bound)
    })
  }

  /** Returns nothing if the stop got lost. */
  private async halted(local: string, { remote, ...bound }: Bound) {
    const left = this.leaving.get(local)
    const { seen } = (await this.bound(local)) ?? bound
    const prompts = (await this.sentFrom(local)).filter(({ refused }) => !refused).map(({ id }) => id)
    const stopped = await this.stops.stop(local, { remote, last: left, seen, prompts })
    if (!stopped) return
    const until = Date.now() + LAST_LINES
    for (;;) {
      const now = await look(remote)
      if (now.state === "idle") await this.passOver(local, remote)
      // It counts as idle at once, and its machine still sends the last of what it did. That is no news either.
      const isOver = now.state === "idle" && (!now.stopping || now.offline || Date.now() > until)
      // What follows the next prompt shows by itself.
      if (isOver || this.left.aborted || this.leaving.get(local) !== left) return stopped
      await sleep(500)
    }
  }

  /** Takes all that is in the remote session for known here. */
  private async passOver(local: string, remote: string) {
    const before = await this.bound(local)
    if (!before) return
    const last = (await this.after(remote, before.seen)).findLast(({ number }) => number !== undefined)
    // The answer that was stopped may have read on meanwhile.
    const bound = (await this.bound(local)) ?? before
    const seen = Math.max(last?.number ?? 0, bound.seen)
    if (!seen) return
    if (seen > bound.seen || (bound.prompt && !bound.prompt.done))
      await this.bind(local, { ...bound, seen, ...(bound.prompt && { prompt: { ...bound.prompt, done: true } }) })
    // The person knows why it stopped, whatever else happens to it.
    await this.tell(local, seen)
  }

  /** Follows a session from now on that the person opened here, also before anyone writes something in it. */
  async follow(local: string) {
    const start = ((await this.here(local))?.metadata?.swarm ?? {}) as Start
    if (!start.remote) return
    const known = await this.bound(local)
    const machine = start.machine ?? this.offered.machine
    const bound: Bound = known ?? { machine, model: "", remote: start.remote, seen: 0, ...(start.bot && { bot: true }) }
    if (!known) await this.bind(local, bound)
    // Without the server, the next look finds it.
    void look(bound.remote)
      .then((now) => (this.isFree(local) ? this.compare(local, bound, now) : undefined))
      .catch(() => this.looked.delete(local))
  }

  /** Has everything appear in the local sessions that happens in their remote ones, whatever began it. */
  private async watch() {
    void this.tidy().catch((error) => this.left.aborted || console.error("swarm: tidy", error))
    while (!this.left.aborted) {
      await sleep(OFTEN, undefined, { signal: this.left })
      // Whatever goes wrong, there is a next time. Otherwise nobody would hear of what an agent asks.
      await this.compareAll().catch(() => {})
    }
  }

  private async compareAll() {
    const known = await this.everyBound()
    const ofBots = known.some(([, { bot }]) => bot) ? (await reach(sessionsOfBots)).sessions : []
    const remote = new Map([...(await all()), ...ofBots].map((one) => [one.id, one]))
    if (!remote.size) return
    for (const [local, bound] of known) {
      const now = remote.get(bound.remote)
      if (!now) continue
      await this.keepTitle(local, now).catch(() => {})
      if (!this.isFree(local)) continue
      // One that fails is looked at again the next time, and doesn't keep the others from their turn.
      await this.compare(local, bound, now).catch(() => this.looked.delete(local))
    }
  }

  /** Gives a local session the title of its remote one, unless it has a title already. OpenCode has an agent of this
   * computer think of one, and none may work here. */
  private async keepTitle(local: string, now: Session) {
    if (!now.title.trim() || this.titled.has(local)) return
    const here = await this.here(local)
    if (here && !here.title) await this.context.session.update({ sessionID: local as never, title: titleWithBot(now) })
    this.titled.add(local)
  }

  /** Whether nothing here says what the remote agent does right now. */
  private isFree = (local: string) => !this.answering.has(local) && !this.halting.has(local) && !this.stops.has(local)

  /** Has a local session catch up with what happened to its remote one. */
  private async compare(local: string, before: Bound, now: Session) {
    const model = modelOf(now)
    // What someone chose here and didn't use yet stays, until a prompt meets it.
    if (model && model !== before.model && (await this.here(local))) await this.show(local, model)
    const when = [now.activeAt, now.state, now.problem, reasonOf(now)].join()
    if (!now.activeAt || this.looked.get(local) === when || !(await this.here(local))) return
    this.looked.set(local, when)
    // Another answer may have come here since then.
    const bound = (await this.bound(local)) ?? before
    const messages = (await this.context.session.context({ sessionID: local as never })) as Message[]
    const found = await this.after(bound.remote, bound.seen)
    // These messages may be older than what was found, if someone sent a prompt here meanwhile.
    const isKnown = async (entry: Prompted) =>
      (await this.isOwn(local, entry)) || (await this.isHere(local, messages, entry))
    for (const entry of found) {
      if (entry.type === "prompt" && !(await isKnown(entry))) return this.takeUp(local, entry)
      if (isShown(entry)) return this.goOn(local, bound, messages, now, found)
    }
    // It asked before, and nothing here shows that any more.
    if (now.state === "asking" && !now.problem) return this.goOn(local, bound, messages, now, found)
    // The agent hasn't read these yet, such as while its repository is cloned.
    for (const prompt of (await look(bound.remote)).waiting)
      if (!(await isKnown(prompt))) return this.takeUp(local, prompt)
    await this.explain(local, bound, messages, now)
  }

  /** Whether a local session can show something now that comes after what it has. */
  private async isNext(local: string, bound: Bound, messages: Message[]) {
    if (!this.isFree(local)) return false
    if (bound.prompt && !messages.some(({ id }) => id === bound.prompt?.message)) {
      // What the person undid here has to come first. The next prompt says so.
      if (bound.prompt.unanswered === undefined) return false
      await this.takeBack(local, messages)
    }
    // Otherwise this is about something that an answer here has shown meanwhile, or is about to.
    if (!(await this.isAtWork(local)) && (await this.bound(local))?.seen === bound.seen) return true
    this.looked.delete(local)
    return false
  }

  /** Whether OpenCode isn't done with a local session. After it loaded this again, it takes a few seconds until it asks
   * for an answer that broke off. Without anyone to say so in time, this looks again later. */
  private isAtWork = (local: string) =>
    Promise.race([
      this.context.session.wait({ sessionID: local as never }).then(
        () => false,
        () => false,
      ),
      sleep(500, true, { ref: false }),
    ])

  /**
   * Has a local session say why its agent stopped, if no answer there did. An agent that only waits for a command has no
   * open answer that could. Each reason comes once, because the agent has to do something new before there is another.
   */
  private async explain(local: string, bound: Bound, messages: Message[], now: Session) {
    // An older server. Nobody knows whether anything was ended.
    if (now.stoppedBySwarm === undefined) return
    const told = (await this.context.storage.get(toldIn(local))) as number | undefined
    // What the plugin finds when it looks for the first time may be from days ago.
    if (told === undefined) return this.tell(local, now.stoppedBySwarm ? bound.seen : NONE)
    const reason = reasonOf(now)
    if (!reason || told === bound.seen || !(await this.isNext(local, bound, messages))) return
    await this.context.session.synthetic({
      sessionID: local as never,
      // Another window may find it too, and the same one counts once.
      id: messageId(`${local}/${bound.seen}/stopped`) as never,
      text: "The remote agent stopped.",
      description: "The agent stopped",
      metadata: { swarm: { goesOn: true, reason } satisfies Note },
      resume: true,
    })
  }

  /** Remembers that a local session said why its agent stopped after this entry. */
  private async tell(local: string, seen: number) {
    await this.context.storage.set(toldIn(local), seen)
    // Someone may have deleted it just before that, and then nothing else would remove this.
    if (await this.isGone(local)) await this.context.storage.remove(toldIn(local))
  }

  /** Has a local session show what the agent does without a new prompt. That asks no AI service for anything. */
  private async goOn(local: string, bound: Bound, messages: Message[], now: Session, found: Entry[]) {
    if (!(await this.isNext(local, bound, messages))) return
    const last = found.at(-1)?.number ?? bound.seen
    const woken = found.find((entry) => entry.type === "started" && entry.after?.length)
    const wasLate = this.late.delete(local)
    const goesOn = wasLate
      ? "What the agent did until your stop arrived"
      : woken?.type === "started"
        ? `${firstOf(woken.after!)} ended, and the agent goes on`
        : "The agent goes on"
    await this.context.session.synthetic({
      sessionID: local as never,
      // The same one counts once.
      id: messageId(`${local}/${last}/${now.activeAt}/${now.state}`) as never,
      text: "The remote agent goes on.",
      description: now.state === "asking" ? "The agent needs your answer" : goesOn,
      metadata: { swarm: { goesOn: true } },
      resume: true,
    })
  }

  private async sentFrom(local: string) {
    const known = this.sent.get(local)
    if (known) return known
    const stored = ((await this.context.storage.get(sentIn(local))) ?? []) as Sent[]
    // Someone else may have asked at the same time.
    const now = this.sent.get(local) ?? stored
    this.sent.set(local, now)
    return now
  }

  private async remember(local: string, { id, text }: Sent) {
    const before = await this.sentFrom(local)
    const known = before.find((one) => one.id === id)
    if (known?.text !== undefined) return known
    const added: Sent = { ...known, ...short({ id, text }) }
    this.sent.set(local, [...before.filter((one) => one !== known), added].slice(-MOST_SENT))
    // The prompt goes on without this. It could then only show up a second time here, after a restart.
    await this.keepSent(local).catch((error) => console.error("swarm: sent prompts", error))
    return added
  }

  private keepSent = async (local: string) =>
    this.context.storage.set(
      sentIn(local),
      (await this.sentFrom(local)).filter(({ text }) => text !== undefined),
    )

  /** Forgets what this kept of sessions that someone deleted while it didn't run. */
  private async tidy() {
    const { storage } = this.context
    const kept = [...(await this.stored(sentIn(""))), ...(await this.stored(toldIn("")))]
    for (const local of new Set(kept.map(([local]) => local)))
      if (await this.isGone(local)) for (const key of [sentIn(local), toldIn(local)]) await storage.remove(key)
  }

  /** Whether someone deleted a local session. */
  private isGone = (local: string) =>
    this.context.session.get({ sessionID: local as never }).then(
      () => false,
      (error) => error?._tag === "SessionNotFoundError",
    )

  /** Whether a prompt in the remote session came from this local one. */
  private async isOwn(local: string, entry: { id: string; text: string }) {
    for (const one of (await this.sentFrom(local)).toReversed())
      if (!one.refused && (await isEntryOf(one, entry))) return true
    return false
  }

  /** Whether one of these messages is a prompt of the remote session, wherever it came from. */
  private async isHere(local: string, messages: Message[], entry: { id: string; text: string }) {
    if (messages.some((one) => noteOf(one).entry === entry.id)) return true
    const known = await this.sentFrom(local)
    for (const { id } of ownIn(messages).slice(-MOST_SENT).toReversed()) {
      const sent = idFrom(`${local}/${id}`)
      // From before OpenCode started, if this doesn't know it.
      const one = known.find((other) => other.id === sent) ?? { id: sent }
      if (!known.includes(one)) this.sent.set(local, [one, ...(this.sent.get(local) ?? [])].slice(-MOST_SENT))
      if (await isEntryOf(one, entry)) return true
    }
    return false
  }

  /** Adds a prompt from elsewhere to a local session. The ID has it there once. */
  private async takeUp(local: string, entry: Parameters<typeof repeated>[1]) {
    await this.context.session
      .prompt(repeated(local, entry) as never)
      .catch((error) => console.error("swarm: take up", error))
  }

  private async after(remote: string, seen: number) {
    const account = await load()
    return account ? entriesAfter(account, remote, seen, this.left) : []
  }

  private model = (modelId: string): LanguageModelV3 => ({
    specificationVersion: "v3",
    provider: PROVIDER,
    modelId,
    supportedUrls: {},
    doGenerate: () => Promise.reject(new Error("Remote agents only stream")),
    doStream: async (options) => ({ stream: this.reply(modelId, options) }),
  })

  private reply(model: string, { headers, abortSignal }: LanguageModelV3CallOptions) {
    const left = new AbortController()
    const signal = AbortSignal.any([left.signal, this.left, ...(abortSignal ? [abortSignal] : [])])
    return new ReadableStream<Part>({
      start: async (controller) => {
        const emit: Emit = (part) => void (left.signal.aborted || controller.enqueue(part))
        emit({ type: "stream-start", warnings: [] })
        const end = () => {
          emit({
            type: "finish",
            finishReason: { unified: "stop", raw: undefined },
            usage: { inputTokens: NOTHING, outputTokens: { total: undefined, text: undefined, reasoning: undefined } },
          })
          if (!left.signal.aborted) controller.close()
        }
        // It doesn't touch what the agent does meanwhile.
        if (headers?.[KIND] === "generate") {
          say(emit, NO_ASIDE)
          return end()
        }
        const local = headers?.[SESSION] ?? ""
        try {
          if (headers?.[KIND] !== "primary" || !local) throw new Error("A remote agent only answers prompts.")
          this.answering.add(local)
          await this.turn(local, model, signal, emit)
          end()
        } catch (error) {
          const isClosed = this.left.aborted && (error as Error)?.name === "AbortError"
          if (!left.signal.aborted) controller.error(isClosed ? refusal(CLOSED) : error)
        } finally {
          this.working.delete(local)
          this.answering.delete(local)
          // This only showed one answer, and more may be there already.
          this.looked.delete(local)
        }
      },
      cancel: () => left.abort(),
    })
  }

  /**
   * Says why the agent takes a while, and what it doesn't find any more. Waits for that only for a moment. This is for
   * older servers. Others say it in the conversation, because this comes too late once the sandbox runs again.
   */
  private async tellWaking({ remote, seen }: Bound, emit: Emit) {
    const now = await Promise.race([look(remote).catch(() => undefined), sleep(SOON, undefined, { ref: false })])
    if (!now?.sandboxState) return
    if ((await this.after(remote, seen).catch(() => [])).some(({ type }) => type === "woke")) return
    const goesOn = now.waits || now.problem ? "" : " It wakes up now, and your prompt starts by itself."
    say(emit, `Your sandbox was asleep.${goesOn}${now.endedPrograms ? ` ${visible(now.endedPrograms)}` : ""}`)
  }

  /** Passes the newest prompt on, and returns what happens after it, until the next one or the end. */
  private async turn(local: string, model: string, signal: AbortSignal, emit: Emit) {
    const prompts: string[] = []
    try {
      await this.pass(local, model, prompts, signal, emit)
    } finally {
      const line = this.lines.get(local)
      for (const id of prompts) {
        // Whatever comes next doesn't wait for one that failed, and hears of it only once.
        line?.prompts.delete(id)
        // If someone stopped it, `listen` still has to hear of that.
        if (!signal.aborted) this.unsent.get(local)?.delete(id)
        this.attached.forget(local, id, false)
      }
      if (!line?.prompts.size) this.lines.delete(local)
    }
  }

  /** Why a new session can't start here. A phone offers every machine, also one that the person never set up. */
  private async whyNowhere(id: string) {
    const machine = (await reach(machines)).find((one) => one.id === id)
    if (machine && !machine.personal.length && !machine.unavailable)
      return `Not sent. Set up “${inLine(machine.name)}” on the swarm's web page first, then send this again.`
    return "This machine or its AI connection isn't there any more."
  }

  private async pass(local: string, model: string, prompts: string[], signal: AbortSignal, emit: Emit) {
    const began = Date.now()
    const messages = await this.context.session.context({ sessionID: local as never })
    const last = messages.findLast((one) => one.type === "user")
    await this.takeBack(local, messages)
    let bound = await this.bound(local)
    const at = messages.findLastIndex((one) => one.type === "synthetic" && noteOf(one as Prompted).goesOn)
    const lastAt = messages.findLastIndex((one) => one === last)
    // One that had its turn was sent then, or the person heard why not. It never goes later, without them.
    const hadTurn = messages.slice(lastAt + 1, Math.max(at, 0)).some(({ type }) => type === "idle")
    const { says, after, reason } = at > lastAt ? noteOf(messages[at] as Prompted) : {}
    if (says) say(emit, says)
    // The same if someone stopped it.
    if (says && last?.id === after) return
    const stays = async (bound: Bound) =>
      hadTurn ||
      (last && (await this.isStopped(local, idFrom(`${local}/${last.id}`)))) ||
      !(await this.isUnsent(local, bound, last))
    if (bound && at > lastAt && (await stays(bound))) {
      for (const one of sinceAnswer(messages as Message[])) await this.sayStopped(local, one, emit)
      if (says) return
      if (reason) return this.giveReason(local, bound, reason, emit)
      const earlier = messages.slice(0, at) as Message[]
      return this.showMore(local, bound, messages[at]!.id, earlier, signal, emit)
    }
    if (last?.type !== "user") throw new Error("There is no prompt.")
    // `context` refuses it too, but only if nothing is below it. After a restart, OpenCode adds a line of its own.
    const { why } = noteOf(last as Prompted)
    if (why) throw refusal(why)
    // OpenCode asks again by itself, such as after an answer without any text.
    if (bound?.prompt?.message === last.id && bound.prompt.done) return say(emit, "Nothing new.")
    if (bound?.prompt && !messages.some(({ id }) => id === bound?.prompt?.message)) {
      // Only this once. The next prompt goes on from here.
      await this.bind(local, { ...bound, prompt: { message: last.id, done: true } })
      throw refusal(
        "Not sent. What you undid is only gone here, and the remote agent still knows it. Send your prompt again to go on anyway.",
      )
    }
    // Not again after a restart of OpenCode.
    const isNew = bound?.prompt?.message !== last.id
    if (!noteOf(last).entry) {
      // A session that hasn't begun can't have an answer without its agent.
      const { remote } = bound ?? {}
      await this.stops.before(local, signal, (text) => remote && say(emit, text))
      bound = await this.bound(local)
    }
    const [connection = "", ...rest] = model.split("/")
    const promptId = idFrom(`${local}/${last.id}`)
    const from = noteOf(last).entry
    const { metadata } = await this.context.session.get({ sessionID: local as never })
    const begins = (metadata?.swarm ?? {}) as Start
    // The one that the person chose, even if it got another name since.
    if (!begins.machine && !this.offered.machine) await this.refresh()
    const machine = begins.machine ?? this.offered.machine
    if (!bound && begins.remote) {
      bound = { machine, model: "", remote: begins.remote, seen: 0, ...(begins.bot && { bot: true }) }
      await this.bind(local, bound)
    }
    // OpenCode asks once for all that came while the agent worked. Those before the last one went already.
    const before = earlierThan(last.id, messages as Prompted[])
    // Nobody can say of the others what became of them if the session never began.
    if (!bound) for (const one of before) await this.sayStopped(local, one, emit)
    const earlier = bound ? before : []
    prompts.push(...earlier.map(({ id }) => id), last.id)
    for (const one of earlier) {
      const going = this.lines.get(local)?.prompts.get(one.id)
      if (going) await going
      // Written at the same moment as the last one, and nobody stopped it.
      else if (this.unsent.get(local)?.has(one.id)) await this.deliver(local, bound!.remote, one, signal)
      // The plugin may not remember the stop, if an older one was there.
      else if (!(await this.hasArrived(local, one))) sayNotSent(one, emit)
    }
    if (!bound) {
      const place = (await places()).find(
        (one) => one.machine.id === machine && (!begins.sandbox || one.sandbox === begins.sandbox),
      )
      if (!place || !(await connectionsFor(machine)).some(({ id }) => id === connection))
        throw new Problem(await this.whyNowhere(machine))
      const words = wordsOfPrompt(last)
      const what = {
        machineId: machine,
        sandboxId: place.sandbox,
        aiConnectionId: connection,
        model: rest.join("/"),
        text: words.text,
        ...(begins.address && { repository: begins.address, branch: begins.branch }),
        ...(begins.gitAccount && { gitAccountId: begins.gitAccount }),
        // For notifications, which have to open this one.
        ...(forPhones && { appSession: local }),
      }
      // What this asked until here goes on after the computer slept, but the prompt doesn't.
      refuseLate(began)
      const more = await this.uploaded(local, promptId, last, signal)
      const files = more && [...words.files, ...more]
      await this.leave(local, promptId, signal)
      const remote = files
        ? await begin({ ...what, promptId, ...(files.length && { files }) }, signal)
        : (await reach((access) => arrived(access, promptId)))!
      this.unsent.get(local)?.delete(last.id)
      this.attached.forget(local, last.id, true)
      bound = { machine, model, remote, seen: 0 }
      this.models.set(local, model)
      await this.context.session.update({
        sessionID: local as never,
        metadata: { ...metadata, swarm: { ...begins, remote: bound.remote } },
      })
    } else {
      if (!from) await this.deliver(local, bound.remote, last, signal)
    }
    // What someone else wrote to a bot isn't this person's to take back.
    const unanswered = from && bound.bot ? null : inLine(wordsOfPrompt(last).text).slice(0, LONGEST_NAME + 1)
    const prompt =
      bound.prompt?.message === last.id ? bound.prompt : { message: last.id, unanswered, ...(from && { entry: from }) }
    bound = { ...bound, prompt }
    await this.bind(local, bound)
    this.working.add(local)
    if (!from) await this.remember(local, { id: promptId, text: last.text })
    if (!from && isNew) await this.tellWaking(bound, emit)
    const isIt = (entry: Prompted) => isEntryOf({ id: promptId, text: last.text }, entry)
    if (!(await this.stream(local, bound, isIt, signal, emit))) say(emit, "The agent stopped without an answer.")
  }

  /** Whether the person sent a prompt at the same moment as the agent went on. */
  private async isUnsent(local: string, bound: Bound, last: Prompted | undefined) {
    if (!last || !ownIn([{ ...last, type: "user" }]).length || last.id === bound.prompt?.message) return false
    return !(await this.hasArrived(local, last))
  }

  /** Says of a prompt that the person stopped that it wasn't sent, unless it was faster. */
  private async sayStopped(local: string, one: Prompted, emit: Emit) {
    if ((await this.isStopped(local, idFrom(`${local}/${one.id}`))) && !(await this.hasArrived(local, one)))
      sayNotSent(one, emit)
  }

  /** Ends an answer with why the agent stopped, like one that was open when that happened. */
  private async giveReason(local: string, bound: Bound, reason: string, emit: Emit) {
    const now = await look(bound.remote).catch(() => undefined)
    // Someone went on with it at the same moment, or a command ended by itself after all.
    if (now && !now.stoppedBySwarm) return say(emit, "Nothing new.")
    await this.tell(local, bound.seen)
    throw refusal(reason)
  }

  /** Returns what the agent did without a new prompt, until the next one or the end. */
  private async showMore(
    local: string,
    bound: Bound,
    message: string,
    earlier: Message[],
    signal: AbortSignal,
    emit: Emit,
  ) {
    const isSame = bound.prompt?.message === message
    if (isSame && bound.prompt?.done) return say(emit, "Nothing new.")
    const now = { ...bound, prompt: isSame ? bound.prompt! : { message } }
    // The answer to a prompt that came at the same moment may have shown all of it.
    const isOver = (await look(bound.remote)).state === "idle"
    if (isOver && !(await this.after(bound.remote, bound.seen)).some(isShown)) {
      await this.bind(local, { ...now, prompt: { message, done: true } })
      return say(emit, "Nothing new.")
    }
    await this.bind(local, now)
    this.working.add(local)
    // Prompts whose answer broke off here, such as because the machine was away.
    const isIt = (entry: Prompted) => this.isHere(local, earlier, entry)
    if (!(await this.stream(local, now, isIt, signal, emit, true))) say(emit, "The agent stopped without an answer.")
  }

  /**
   * OpenCode may name another model with a prompt. If the person chose it in the list, and it is of the same AI
   * connection, it just goes along. Otherwise this asks before anything leaves. A prompt from another device
   * never gets here.
   */
  private async settleModel(local: string, remote: string, prompt: string, over: AbortSignal) {
    const chosen = (await this.context.session.get({ sessionID: local as never })).model
    const bound = await this.bound(local)
    if (!bound || chosen?.providerID !== PROVIDER) return
    // Whatever they chose before, they took it back.
    if (chosen.id === bound.model) return void this.chosen.delete(local)
    const now = await look(remote)
    const model = modelOf(now)
    if (chosen.id === model) return this.use(local, model)
    const stays = async (why: string, instead = model) => {
      const refused = `Not sent. ${why}`
      if (instead) {
        // First, and not without it. With the other model, nothing would be wrong with this prompt any more, and
        // OpenCode asks for its answer again if it ends before it could say this.
        const sent = await this.sentFrom(local)
        this.sent.set(
          local,
          sent.map((one) => (one.id === prompt ? { ...one, refused } : one)),
        )
        await this.keepSent(local)
        await this.show(local, instead)
      }
      return refusal(refused)
    }
    const meanwhile = (other: string) =>
      stays(
        `Meanwhile, ${this.nameOf(other)} was chosen for this session on another device. Send your prompt again to go on with that, or choose another model.`,
        other,
      )
    // What the person saw when they chose is what this computer knew.
    if (model && bound.model && model !== bound.model) throw await meanwhile(model)
    if (now.bot) {
      if (!model) return
      throw await stays("The model is the same for all sessions of a bot, and only its page changes it. Send your prompt again to go on.")
    }
    const why = await whyFixed(now, () => reach(chatgptPlans))
    if (why) throw await stays(why)
    const wasChosen = this.wasChosen(local, chosen.id, bound.model)
    if (!wasChosen || !model || !isSameService(model, chosen.id)) {
      const { title, about, options } = await questionFor(now, chosen.id, wasChosen, this.nameOf)
      const field = {
        key: "model",
        type: "string",
        title: "The next prompt",
        description: about,
        required: true,
        options,
      }
      const given = await filledIn(this.context, local, title, [field], over)
      this.stillHere(over)
      if (given?.model === "keep" && model) return this.show(local, model)
      if (given?.model !== "change") throw refusal("Not sent, because you didn't choose a model.")
    }
    let then: string | undefined
    try {
      then = modelOf(await change(remote, now, chosen.id, over))
    } catch (error) {
      if (!(error instanceof Problem) || error.passes || over.aborted) throw error
      const gone = "This AI connection can't be used here any more. Choose another model."
      throw await stays(error.status === 404 ? gone : error.message, modelOf(await look(remote)))
    }
    if (then && then !== chosen.id) throw await meanwhile(then)
    await this.use(local, chosen.id)
  }

  /** Whether the person chose this in the list, for the session as it still is. */
  private wasChosen(local: string, model: string, instead: string) {
    const chosen = this.chosen.get(local)
    return chosen?.model === model && chosen.instead === instead
  }

  /** The person chose a model in the list of the terminal, or with `/swarm-model`. Forgotten after a restart, and then this asks. */
  async choose({ session, model }: { session: string; model: string }) {
    const bound = (await this.here(session)) && (await this.bound(session))
    if (bound) this.chosen.set(session, { model, instead: bound.model })
  }

  /** What the list in OpenCode calls a model. */
  private nameOf = (id: string) => nameIn(this.offered.models)(id)

  /** Remembers what the next prompt uses. */
  private async use(local: string, model: string) {
    this.models.set(local, model)
    this.chosen.delete(local)
    const bound = await this.bound(local)
    if (bound) await this.bind(local, bound)
  }

  /** Has a local session show the model that its remote one uses for the next prompt. */
  private async show(local: string, model: string) {
    await this.offer(model)
    await this.context.session.switchModel({
      sessionID: local as never,
      model: { providerID: PROVIDER, id: model } as never,
    })
    await this.use(local, model)
  }

  /**
   * Shows what comes after a prompt, and returns whether there was anything. `isIt` finds that prompt. With `goesOn`,
   * the agent may be at work already, and there may be several prompts from before.
   */
  private async stream(
    local: string,
    bound: Bound,
    isIt: (entry: Prompted) => Promise<boolean>,
    signal: AbortSignal,
    emitted: Emit,
    goesOn = false,
  ) {
    const account = await load()
    if (!account) throw new Problem(SIGN_IN, 401)
    const { context } = this
    // Whatever stops the agent from now on is new here.
    if ((await context.storage.get(toldIn(local))) === undefined) await this.tell(local, NONE)
    const page = await pageOf(account, bound.remote)
    const prompt = { ...bound.prompt! }
    const over = new AbortController()
    const forms = new Map<string, AbortController>()
    // One at a time, and never one right after the other. An app shows the next one that it has as soon as the first
    // is gone, and a tap or a click for that one would answer it.
    let asked = Promise.resolve()
    // What an earlier reply here ended with, such as when OpenCode was closed, isn't said twice.
    const written = new Map<string, number>(bound.part && [[bound.part.id, bound.part.length]])
    const open = new Set<string>()
    let { part } = bound
    let saved = Date.now()
    let conversation: Conversation = EMPTY
    const line = new InLine([local])
    let [last, seen, begun, shown] = [0, bound.seen, false, false]
    let problem: Error | undefined
    let beganHere = false
    const out: Emit = (part) => {
      // From now on, OpenCode keeps the prompt if the person stops the agent. What it thinks doesn't count.
      if (prompt.unanswered !== undefined && (part.type === "text-delta" || part.type.startsWith("tool-"))) {
        delete prompt.unanswered
        beganHere = true
      }
      emitted(part)
    }
    const emit: Emit = (part) => {
      shown = true
      out(part)
    }
    const save = async (more: object = {}) => {
      // After a stop, this can end long after the session went on without it, such as if its connection broke.
      const now = await this.bound(local)
      if (now && (now.seen > seen || now.prompt?.message !== prompt.message)) return
      await this.bind(local, { ...bound, seen, part, prompt: { ...prompt, ...more } })
    }
    const finish = async (until: number) => {
      seen = until
      await save({ done: true })
      over.abort(SETTLED)
    }
    const take = async (entry: Entry) => {
      const number = entry.number ?? 0
      if (over.signal.aborted || (number && number <= last)) return
      last = Math.max(last, number)
      conversation = add(conversation, [entry])
      line.at(conversation.place, conversation.limited)
      // The local session has this already.
      if (number && number <= seen) {
        if (entry.type === "prompt" && entry.id === prompt.entry) begun = true
        // A command that still ran is shown again, together with what it returned.
        for (const item of conversation.items)
          if ((item.kind !== "tool" || item.result) && !isEarly(conversation, item)) written.set(item.id, Infinity)
        return
      }
      if (entry.type === "prompt") {
        if ((!prompt.entry || (goesOn && !shown)) && (await isIt(entry))) prompt.entry = entry.id
        if (entry.id === prompt.entry) {
          begun = true
          seen = number
          return save()
        }
        // One from here waited for the same as this one, and stands above it already.
        if (!begun && !goesOn && (await this.isOwn(local, entry))) return
        if (!begun && !goesOn)
          return say(
            emit,
            entry.message ? sayWho(entry) : `Meanwhile, from another device: ${visible(entry.text)}`,
            entry.id,
          )
        // The next one gets an answer of its own in the local session too.
        if (!shown && begun) say(emit, "The agent answers this together with what comes next.")
        await finish(number - 1)
        if (!(await this.isOwn(local, entry))) await this.takeUp(local, entry)
        return
      }
      if (goesOn && number) begun = true
      if (entry.type === "dropped" && entry.id === prompt.entry) {
        problem = new Error(entry.problem ?? "The agent stopped before it read this.")
        return finish(number)
      }
      for (const item of conversation.items) {
        // OpenCode only adds at the end.
        if (isEarly(conversation, item)) continue
        if (item.kind === "without-asking") {
          // The agent did nothing yet, so this is no answer. The terminal has a key, and says above the prompt which.
          if (!written.has(item.id)) say(out, changeOf(item, forPhones && page), item.id)
          written.set(item.id, Infinity)
        } else if (item.kind === "woke") {
          // No answer either. The agent may take a while until there is one.
          if (!written.has(item.id)) say(out, wakingOf(item), item.id)
          written.set(item.id, Infinity)
        } else if (item.kind !== "question") partOf(item, written, open, emit, page)
        else if (item.settled) forms.get(item.id)?.abort(SETTLED)
        else if (!forms.has(item.id)) {
          const settled = new AbortController()
          forms.set(item.id, settled)
          const gone = AbortSignal.any([settled.signal, over.signal, signal])
          asked = asked.then(async () => {
            if (gone.aborted) return
            await answerIn(context, local, bound.remote, item, gone)
            await sleep(BETWEEN)
          })
        }
      }
      const writing = conversation.items.findLast(
        (item) => (item.kind === "text" || item.kind === "thinking") && item.writing,
      )
      part = writing && { id: writing.id, length: written.get(writing.id) ?? 0 }
      // Without anything to show, this ended a turn from before.
      if (entry.type === "ended" && begun && (!goesOn || shown || entry.problem)) {
        const why = (entry.stopped || entry.problem) && (await this.whyEnded(bound.remote, entry, signal))
        if (why) await this.tell(local, number)
        if (why || entry.problem) problem = new Error(why || entry.problem)
        return finish(number)
      }
      // After a restart, this goes on after the last thing that is complete.
      if (number) {
        seen = number
        await save()
      } else if (beganHere || (part && Date.now() - saved > 1_000)) {
        beganHere = false
        saved = Date.now()
        await save()
      }
    }
    async function* each(lines: AsyncIterable<unknown[]>) {
      for await (const some of lines) {
        for (const entry of some as Entry[]) if (typeof entry?.type === "string") await take(entry)
        yield some
      }
    }
    const end = async (found?: Error) => {
      problem = found
      if (found) await this.tell(local, seen)
      else await finish(Math.max(seen, last))
      over.abort()
    }
    // This is no answer of the agent.
    const wait = (why: string) => say(out, why, "waits")
    void this.notice(bound.remote, AbortSignal.any([over.signal, signal]), end, wait, page).catch(() => {})
    // Only for this answer. What arrives for another one says nothing about a request that fails here.
    const link = new Link(() => {})
    const clock = new AbortController()
    // After the computer slept, this shouldn't wait until its old connection counts as dead.
    link.watchClock(clock.signal)
    await follow(
      async (after, stopped) => each(await entries(account, bound.remote, after, stopped)),
      link,
      AbortSignal.any([over.signal, signal]),
      () => {},
    ).finally(() => {
      clock.abort()
      line.over()
    })
    if ((signal.aborted || problem) && part) await save().catch(() => {})
    signal.throwIfAborted()
    if (problem) throw problem
    if (!over.signal.aborted) throw new Problem("The remote session can't be read any more.")
    return shown
  }

  /** Why the swarm ended a turn, if it did. A daemon that started again says first that the turn is over. */
  private async whyEnded(remote: string, { stopped }: { stopped?: true }, left: AbortSignal) {
    const until = Date.now() + (stopped ? A_MOMENT : 0)
    for (;;) {
      const now = await look(remote).catch(() => undefined)
      // Without a stop, that could also be about its AI connection or plan, and `problem` says more.
      if (now?.stoppedBySwarm || (stopped && now?.stoppedBecause)) return now.stoppedBecause ?? ""
      // Someone stopped it, or it does something else already. Older servers don't say it.
      if (now?.stoppedBySwarm === undefined || now.stoppedNote || now.state !== "idle" || left.aborted || Date.now() >= until) return ""
      await sleep(500)
    }
  }

  /**
   * Looks for what isn't part of the conversation. `end` hears that the agent can't go on until somebody does
   * something, or without a problem that it is done. `wait` hears once what it waits for, if that takes a while. It
   * goes on by itself then. OpenCode's terminal says so at once, above the prompt, but other apps can't. On the `page`
   * of the session, the person can stop what has its place.
   */
  private async notice(
    remote: string,
    left: AbortSignal,
    end: (problem?: Error) => Promise<void>,
    wait: (why: string) => void,
    page: string | undefined,
  ) {
    let rested = false
    let since = 0
    let told = false
    while (!left.aborted) {
      await sleep(OFTEN, undefined, { signal: left })
      const now = await look(remote).catch(() => undefined)
      if (!now || left.aborted) continue
      const isStuck = now.state === "notCloned" || now.needsConnection
      const isDone = now.state === "idle" && now.waiting.length === 0
      const why = now.endedBecause ?? (isStuck ? now.problem : null) ?? (isStuck || isDone ? now.stoppedBecause : null)
      if (why) return end(new Error(why))
      since = now.problem ? since || Date.now() : 0
      if (now.problem && !told && Date.now() - since > A_WHILE) {
        told = true
        wait(page && canMakeRoom(now) ? `${now.problem}\n${page}` : now.problem)
      }
      // The conversation says so first. Only what came after the end of a turn has no end of its own.
      const rests = isDone && !now.stopping && !now.behind
      if (rests && rested) return end()
      rested = rests
    }
  }
}

/** Without the place in the code, which OpenCode would show too. */
const refusal = (message: string) => Object.assign(new Error(message), { stack: message })

const keyOf = (local: string) => `native/${local}`
const sentIn = (local: string) => `native-sent/${local}`
/** The entry after which this session said why its agent stopped, or `NONE`. */
const toldIn = (local: string) => `native-told/${local}`
/** Only as much of a prompt as `isEntryOf` compares. */
const short = ({ id, text }: Sent): Sent => ({ id, text: text?.slice(0, 1_000) })
const REPLACES = "\n\n(This replaces my "
/** What a prompt says for its agent at the end if the person took back others before. Everyone who reads the session
 * elsewhere still has those, so this is for them too. */
const replacing = (taken: Sent[]) => {
  const all = taken.map(({ text }) => (text?.trim() ? `message “${firstOf([text])}”` : "message without text"))
  return all.length ? `${REPLACES}${all.join(" and my ")}, which I took back.)` : ""
}
/** Whether an entry is this prompt. Servers from before 0054 don't say, so this compares how both start. */
async function isEntryOf(sent: Sent, entry: { id: string; text: string }) {
  sent.entry ??= await ask((access) => entryOf(access, sent.id)).catch((error) => {
    if (sent.text === undefined || sent.stopped) throw error
    return undefined
  })
  // One that was stopped may never have arrived, and then someone wrote the same elsewhere.
  if (sent.entry || sent.text === undefined || sent.stopped) return sent.entry === entry.id
  const [text] = entry.text.split(REPLACES)
  return sent.text.slice(0, 1_000).trim() === text!.slice(0, 1_000).trim()
}

/** Two AI connections can have the same model. */
const named = (model: string, connection?: string) => inLine(connection ? `${model} (${connection})` : model)

function asModel(id: string, name: string) {
  return {
    id,
    modelID: id,
    providerID: PROVIDER,
    name,
    capabilities: { tools: true, input: ["text"], output: ["text"] },
    variants: [],
    time: { released: 0 },
    cost: [],
    status: "active",
    enabled: true,
    limit: { context: NEVER_FULL, output: 0 },
  }
}

function idFrom(text: string) {
  const hex = createHash("sha256").update(text).digest("hex")
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-4${hex.slice(13, 16)}-8${hex.slice(17, 20)}-${hex.slice(20, 32)}`
}

function say(emit: Emit, text: string, id = "swarm") {
  emit({ type: "text-start", id })
  emit({ type: "text-delta", id, delta: onlyWebLinks(text) })
  emit({ type: "text-end", id })
}

const sayNotSent = (prompt: Prompted, emit: Emit) =>
  say(emit, `This wasn't sent, because it was stopped before: ${visible(wordsOfPrompt(prompt).text).slice(0, 200)}`)

/** What is new in a part of the conversation. */
function partOf(item: Item, written: Map<string, number>, open: Set<string>, emit: Emit, page: string | undefined) {
  const before = written.get(item.id)
  if (item.kind === "text" || item.kind === "thinking") {
    const kind = item.kind === "text" ? "text" : "reasoning"
    if (before === Infinity) return
    const text = onlyWebLinks(item.text, item.writing)
    if (!open.has(item.id)) {
      if (text.length <= (before ?? 0)) return
      open.add(item.id)
      emit({ type: `${kind}-start`, id: item.id })
    }
    if (text.length > (before ?? 0)) emit({ type: `${kind}-delta`, id: item.id, delta: text.slice(before ?? 0) })
    if (!item.writing) emit({ type: `${kind}-end`, id: item.id })
    written.set(item.id, item.writing ? text.length : Infinity)
  } else if (item.kind === "retry") {
    // It can try many times in one answer, and usually for the same reason.
    const id = item.pictures ? item.id : `retry-${item.problem}`
    if (written.has(item.id) || written.has(id)) return
    const why = inLine(item.problem)
    say(
      emit,
      item.pictures ? `${NO_PICTURES}${page ? ` See ${page} for details.` : ""}` : `The AI service had a problem. Trying again.${why && ` It said: ${why}`}`,
      item.id,
    )
    for (const one of [id, item.id]) written.set(one, Infinity)
  } else if (item.kind === "model" && before === undefined) {
    say(emit, `Now with ${inLine(item.model)} (${inLine(item.connection)}).`, item.id)
    written.set(item.id, Infinity)
  } else if (item.kind === "tool") {
    if (before === undefined && item.input !== undefined) {
      emit({
        type: "tool-call",
        toolCallId: item.id,
        toolName: item.name,
        input: JSON.stringify(item.input),
        providerExecuted: true,
      })
      written.set(item.id, 1)
    }
    if (written.get(item.id) === 1 && item.result) {
      emit({
        type: "tool-result",
        toolCallId: item.id,
        toolName: item.name,
        result: { type: item.result.failed ? "error" : "text", value: item.result.text },
        isError: item.result.failed,
      })
      written.set(item.id, Infinity)
    }
  }
}

/**
 * Has the person answer what the remote agent asks. This is a form and not a permission question,
 * because OpenCode can be set to allow all of those by itself, and doesn't show a plugin's details.
 */
async function answerIn(context: Context, local: string, remote: string, question: Question, over: AbortSignal) {
  const { title, about, command, inputs, session } = wanted(question)
  const page = question.unknown && `${(await load())?.server}/sessions/${encodeURIComponent(remote)}`
  const elsewhere = page && `This version of the plugin doesn't know this question. Update it, or answer here:\n${page}`
  // All of it is in the text of the field, because no other part of a form shows in every app: the terminal leaves out
  // the title of the field, and others that of the form.
  const does = inputs.map(([name, value]) => `${inLine(name)}: ${value}`)
  const details = [`${title}.`, elsewhere, about, command && `$ ${command}`, ...does]
    .filter(Boolean)
    .join("\n\n")
  const all = visible(details)
  const refuse = { value: "refuse", label: "Refuse" }
  // Shared tools ask either way. An app on a phone has no button to turn it off again, so its form doesn't turn it on.
  const now = question.shared || question.unknown || forPhones ? undefined : await lookSoon(remote)
  // The setting may have answered it, together with one before, and a refusal here would come too late.
  if (now?.withoutAsking && !(await asksStill(remote, question.id, over).catch(() => true))) return
  // One with a line break in it would look like two.
  const similar = question.similar.map(inLine)
  const allowed = [
    { value: "once", label: "Allow once" },
    ...(session
      ? [{ value: "session", label: "Allow for this session", description: [session, ...similar].join("\n") }]
      : []),
  ]
  // After the refusal, whose number people know. OpenCode takes a number at once.
  const everything = now?.mayWorkWithoutAsking && !now.bot
    ? [{ value: "all", label: "Allow this and everything after it", description: now.withoutAskingMeans }]
    : []
  const read = { value: "read", label: "Read all of it", description: "You can allow it after that" }
  // Everything has to be on the screen before anyone can allow it, and OpenCode's terminal doesn't scroll here.
  const tooLong = (all: string) => {
    const whole = [all, ...similar].join("\n")
    return !question.unknown && beginningOf(whole) !== whole
  }
  const fields = (all: string, isLong: boolean) => [
    {
      key: "answer",
      type: "string",
      title: question.unknown ? "Your answer" : "Do you allow this?",
      description: isLong ? `${beginningOf(all)}\n\n… This is only the beginning.` : all,
      required: true,
      options: [...(question.unknown ? [] : isLong ? [read] : allowed), refuse, ...(isLong ? [] : everything)],
    },
    {
      key: "reason",
      type: "string",
      title: "Why not?",
      description: question.shared ? REFUSING.shared : REFUSING.own,
      when: [{ key: "answer", op: "eq", value: "refuse" }],
    },
  ]
  /** Why it comes back, if so. */
  let why = ""
  const asks = { question: question.id, remote }
  try {
    for (;;) {
      const title = "The remote agent asks"
      const text = why ? `${why}\n\n${all}` : all
      let given = await filledIn(context, local, `${title} (esc refuses)`, fields(text, tooLong(text)), over, { asks })
      if (given?.answer === "read") {
        const about = { asks, whole: asks }
        given = await whileRead(question.id, over, (over) =>
          filledIn(context, local, title, fields(text, false), over, about),
        )
        // They went back without an answer.
        if (!given && !over.aborted) continue
      }
      if (!given) return
      if (given.answer === "all") {
        const confirm = async (text: string) => {
          const how = await filledIn(context, local, LET_IT, [toConfirm(text)], over, { asks })
          return how?.how === "without"
        }
        const done = await allowAll(remote, confirm)
        // The server allows this question together with that. Shown again, it would offer a refusal that comes too late.
        if (done === true && !(await asksStill(remote, question.id, over).catch(() => false))) return
        why = done === true ? "" : done
        await sleep(BETWEEN, undefined, { signal: over })
        continue
      }
      const { answer: chosen = "refuse", reason = "" } = given as { answer?: Answer; reason?: string }
      // First, because the call may arrive before this hears that the answer did.
      if (question.shared && chosen !== "refuse") await allow(question.id)
      if (await answered(remote, question.id, chosen, reason, over)) return
      if (question.shared && chosen !== "refuse") await takeBack(question.id)
      why = LOST_ANSWER
      await sleep(BETWEEN)
    }
  } catch (error) {
    if (!over.aborted) console.error("swarm: question", error)
  }
}

/** Without waiting for long, because the agent waits for an answer. */
const lookSoon = (remote: string) =>
  Promise.race([ask((access) => sessionOf(access, remote)).catch(() => undefined), sleep(LONGEST_LOOK, undefined)])

/** Whether the server still waits for an answer to this. It doesn't list all questions if there are very many. */
const asksStill = (remote: string, question: string, over: AbortSignal) =>
  ask((access) => stillAsks(access, remote, question, over))

const toConfirm = (text: string) => ({
  key: "how",
  type: "string",
  title: LET_IT,
  description: text,
  required: true,
  options: [
    { value: "ask", label: KEEP_ASKING },
    { value: "without", label: WITHOUT_ASKING },
  ],
})

/** Has the agent work without asking, once the person has read what that means. Otherwise, says why it doesn't, or
 * nothing if they changed their mind. */
async function allowAll(remote: string, confirm: (text: string) => Promise<boolean>): Promise<true | string> {
  try {
    const done = await onceRead(
      (read) => ask((access) => changeHow(access, remote, { withoutAsking: true, read })),
      (unread) => confirm(wholeText(unread)),
    )
    return done ? true : ""
  } catch (error) {
    if (!(error instanceof Problem)) throw error
    return error.passes ? LOST_ANSWER : error.message
  }
}

/**
 * Sends an answer once, and returns whether it arrived. If the connection breaks, this finds that out, however long it
 * takes. It never sends the answer again by itself, because the person may have changed their mind by then.
 */
async function answered(remote: string, question: string, chosen: Answer, reason: string, over: AbortSignal) {
  try {
    await ask((access) => answer(access, remote, question, chosen, reason))
    return true
  } catch (error) {
    if (!(error instanceof Problem) || !error.passes) throw error
  }
  const pace = new Pace(new Link(() => {}), 0, LONGEST_REST)
  for (;;) {
    await pace.rest(false, over)
    over.throwIfAborted()
    try {
      // If it arrived, the session itself ends this.
      if (await asksStill(remote, question, over)) return false
    } catch (error) {
      if (!(error instanceof Problem) || !error.passes) throw error
    }
  }
}

/** Enter alone doesn't send them, because it may have been for the prompt. */
async function isMeant(context: Context, local: string, files: Attached[], over: AbortSignal) {
  const it = files.length === 1 ? "it" : "them"
  const field = {
    key: "send",
    type: "string",
    title: `Send ${it} to the remote agent?`,
    description:
      `${files.map(({ secret }) => visible(secret!)).join("\n")}\n\nBy the name or folder, this may be a key or a password. ` +
      "The remote agent can read what you add, and its AI service may get it.",
    required: true,
    options: [
      { value: "no", label: `Don't send ${it}`, description: "Your prompt isn't sent either" },
      { value: "yes", label: `Send ${it} anyway` },
    ],
  }
  // In the title, because OpenCode's terminal doesn't show the one of a single field.
  const title = files.length === 1 ? "Does this file hold secrets?" : "Do these files hold secrets?"
  return (await filledIn(context, local, title, [field], over))?.send === "yes"
}

/** Shows a form and waits for what the person fills in. Empty if they close it, and nothing if it is over before. */
export async function filledIn(
  context: Context,
  local: string,
  title: string,
  fields: object[],
  over: AbortSignal,
  swarm?: object,
) {
  const { form } = context.session
  const metadata = { kind: "question", ...(swarm && { swarm }) }
  const { id } = await form.create({ sessionID: local, title, metadata, fields } as never)
  const at = { sessionID: local, formID: id } as never
  for (;;) {
    // The terminal has to know whether the question still waits.
    const about = over.reason === SETTLED ? {} : { message: UNANSWERED }
    // OpenCode may have closed it at this moment.
    if (over.aborted) return void (await form.cancel({ ...(at as object), ...about } as never).catch(() => {}))
    const wasClosed = closed.has(context)
    const { state } = await form.get(at)
    if (state.status === "answered") return state.answer as Record<string, unknown>
    if (state.status === "pending" && wasClosed) closed.delete(context)
    await sleep(300)
    if (state.status === "pending") continue
    // OpenCode says right after it closed all forms that it did, and then nobody refused anything.
    if (!closed.has(context)) return over.aborted ? undefined : {}
    if (!over.aborted) await once(over, "abort")
    return
  }
}
