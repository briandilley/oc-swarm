// What a local agent can do with remote sessions, once the person allowed it in that chat. There
// is no tool to answer a remote agent, share something, sign in or add an AI connection.

import type { Plugin } from "@opencode/plugin"
import { createHash, randomUUID } from "node:crypto"

import { careful } from "./careful.ts"
import { connectionOn, fromDevice, modelFor, named, repositoryOf, words } from "./named.ts"
import { PLAN_TOOLS, type PlanTool } from "./plans.ts"
import { all, about, ask, begin, excerpt, look, marked, nameOf, places, reach, read, send, settled, stateOf } from "./remote.ts"
import { aiConnections, arrived, checkStart, connectionChoices, Problem, type Session, sharedTools, stop } from "./server.ts"
import { inLine, titleOf, visible } from "./text.ts"
import { FROM_AGENT, personWrote, Updates } from "./updates.ts"

type Context = Plugin.Context
type ToolContext = Parameters<Parameters<Parameters<Context["tool"]["transform"]>[0]>[0]["add"]>[0] extends {
  execute: (input: never, context: infer C) => unknown
}
  ? C
  : never

const SEVERAL =
  "Several of the person's GitHub accounts reach this repository, and only they can choose one. Ask them to start this session with /swarm."

/** People can name this in OpenCode's rules to forbid all of it, as `remote_sessions*`. Its terminal
 * shows nothing of a question but the action, so what they would allow comes after it. */
const ACTION = "remote_sessions"
/** Stops an agent that goes in circles. */
const MOST_STARTED = 5
const MOST_WORKING = 3
/** How long one call may wait for a remote agent, in seconds. */
const LONGEST_WAIT = 600
const DAY = 24 * 60 * 60_000
const SENT = "sent/"
const LIST = "list"
const SEE_NAMES = "See the names of your machines, AI connections, shared tools and remote sessions"

/** What the person allowed in one chat. Only in memory, so that it ends with OpenCode at the latest. */
type Chat = {
  allowed: Set<string>
  /** The sessions that this chat started. */
  started: Set<string>
  /** Those of its plans, which the person approved there. */
  approved: Set<string>
  /** One after the other, so that two calls don't ask the same or pass a limit together. */
  last: Promise<unknown>
}

export class Tools {
  private readonly context: Context
  private readonly chats = new Map<string, Chat>()
  private readonly left: AbortSignal
  /** What chats hear about their plans. */
  readonly updates: Updates

  constructor(context: Context, left: AbortSignal) {
    this.context = context
    this.left = left
    this.updates = new Updates(context, left, (chat, sessions) => {
      // After OpenCode started again, the agent has to be allowed again to know any names.
      if (this.chats.get(chat)?.allowed.has(LIST)) for (const id of sessions) this.chat(chat).approved.add(id)
    })
  }

  /** OpenCode allows whatever no rule names, so this makes it ask. A rule that forbids it wins. */
  async register(available: () => boolean) {
    await this.context.permission.hook("evaluate", (event) => {
      if (!event.action.startsWith(`${ACTION}: `) || event.effect === "deny") return
      event.effect = "ask"
      event.message =
        "Your answer counts for this whole chat. What the agent reads there goes to the AI service of this chat. " +
        "It can't answer what remote agents ask you."
    })
    await this.context.tool.transform(careful((editor) => {
      if (!available()) return
      const add = (
        name: string,
        description: string,
        properties: Record<string, object>,
        required: string[],
        run: (input: Record<string, unknown>, context: ToolContext) => Promise<string>,
      ) =>
        editor.add({
          name,
          description,
          input: { type: "object", properties, required, additionalProperties: false },
          // Direct, because a program around it could take the marks off the text.
          options: { codemode: false },
          execute: async (input: unknown, context: ToolContext) => ({ content: await run(input as Record<string, unknown>, context) }),
        } as never)
      add(
        "remote_list",
        "Lists the person's remote machines, their AI connections, the tools that they share from their devices, and their remote sessions, where other agents work on those machines.",
        {},
        [],
        (_, context) => this.list(context),
      )
      add(
        "remote_start",
        "Starts a remote session: another agent works on one of the person's machines. Returns its id at once. The agent gets only " +
          "this prompt, and can't see this chat or local files. Then use remote_read with wait.",
        {
          prompt: { type: "string", description: "Everything that the agent has to know" },
          machine: { type: "string", description: "The machine's name" },
          connection: { type: "string", description: "The name of the AI connection. Can be left out if there is only one." },
          model: { type: "string", description: "The model. Without it, the one that was used last with this AI connection." },
          repository: { type: "string", description: "The https address of a Git repository to start with. Only what is pushed is there." },
          branch: { type: "string", description: "Its branch. Without it, the usual one." },
        },
        ["prompt", "machine"],
        (input, context) => this.start(input, context),
      )
      add(
        "remote_send",
        "Sends another prompt to a remote session. Its agent remembers what happened there before.",
        { session: SESSION, prompt: { type: "string", description: "The prompt" } },
        ["session", "prompt"],
        (input, context) => this.send(input, context),
      )
      add(
        "remote_read",
        "Reads what happened last in a remote session, and says whether its agent works, is done, or waits for the person.",
        {
          session: SESSION,
          wait: { type: "integer", description: `Waits up to this many seconds until the agent is done, at most ${LONGEST_WAIT}` },
          before: { type: "integer", description: "Reads earlier parts, before the one with this number" },
        },
        ["session"],
        (input, context) => this.read(input, context),
      )
      add(
        "remote_stop",
        "Stops the agent of a remote session that this chat started. The session stays and can continue.",
        { session: SESSION },
        ["session"],
        (input, context) => this.stop(input, context),
      )
      for (const { name, description, properties, required, run } of PLAN_TOOLS)
        add(name, description, properties, required, (input, context) => this.plan(run, input, context))
    }))
    void this.forgetOld().catch(() => {})
    void this.updates.begin().catch((error) => console.error("swarm: updates", error))
  }

  private async list(context: ToolContext) {
    await this.allow(context, LIST, SEE_NAMES)
    // Older servers don't know the address, and everything else still works.
    const none = (error: unknown) => {
      if (error instanceof Problem && error.status === 404) return []
      throw error
    }
    const [where, connections, known, shared] = await Promise.all([places(), reach(aiConnections), all(), reach(sharedTools).catch(none)])
    const lines = [
      "Machines:",
      ...where.map(({ machine }) => `- ${nameOf(machine.name)}, ${machine.system}`),
      ...(where.length ? [] : ["None can be used now. The person sets one up with /swarm or on the swarm's web page."]),
      "AI connections:",
      ...connections.map(({ name }) => `- ${nameOf(name)}`),
      ...(shared.length ? ["Shared tools, as remote_plan takes them:"] : []),
      ...shared.map((one) => `- ${fromDevice(one)}${one.away ? ", where OpenCode isn't open now" : ""}`),
      "Remote sessions, the newest first:",
      ...known.slice(0, MOST_LISTED).map((one) => `- ${about(one)}`),
      ...(known.length > MOST_LISTED ? [`and ${known.length - MOST_LISTED} older ones`] : known.length ? [] : ["None yet."]),
    ]
    return marked(lines.join("\n"))
  }

  private async start(input: Record<string, unknown>, context: ToolContext) {
    const root = await this.rootOf(context.sessionID)
    return this.inTurn(root, async (chat) => {
      // Names go to the AI service too, so they need the person's answer.
      const listed = chat.allowed.has(LIST)
      const place = named(await places(), words(input.machine), ({ machine }) => machine.name, "machine", listed)
      const connection = connectionOn(place.machine, await reach(connectionChoices), words(input.connection), listed)
      const repository = repositoryOf(input)
      const with_ = repository ? `, starting from ${inLine(repository.repository)}` : ""
      // As the person wants it for new sessions. Older servers don't say, and their agents ask.
      const { startsWithoutAsking: free, asksBecause } = place.machine
      const asks = ["They ask you before each command.", inLine(asksBecause ?? "")].join(" ").trim().replace(/\.$/, "")
      const how = free === undefined ? "" : `. ${free ? "They work without asking" : asks}`
      await this.allowNow(
        chat,
        context,
        // If that changed since they answered, they hear it.
        JSON.stringify([place.machine.id, connection.id, repository?.repository, free ?? false]),
        `Start sessions on ${nameOf(place.machine.name)} with your AI connection ${nameOf(connection.name)}${with_}, and work with those${how}`,
      )
      const known = await all()
      const model = await modelFor(connection, words(input.model), known)
      const what = { machineId: place.machine.id, sandboxId: place.sandbox, aiConnectionId: connection.id, model, text: written(input), ...repository }
      const { id: promptId, again } = await this.idFor(root, context, what)
      const before = again ? await reach((access) => arrived(access, promptId)) : undefined
      if (!before) this.checkLimits(chat, known)
      if (!before && repository) await this.checkAccount(repository.repository, place.sandbox, place.machine.id)
      const begins = async () => {
        try {
          return await begin({ ...what, promptId, ...(free === false && { withoutAsking: false }) }, context.signal)
        } catch (error) {
          // An older server doesn't answer the question before, and names them here.
          throw error instanceof Problem && error.message.startsWith("Several of your GitHub accounts") ? new Problem(SEVERAL) : error
        }
      }
      const id = before ?? (await begins())
      chat.started.add(id)
      return `The remote session started. Its id is ${id}. The person sees it with /swarm.`
    })
  }

  /** The server would refuse this with the names of the person's accounts, which the AI service doesn't need to know. */
  private async checkAccount(repository: string, sandbox: string, machine: string) {
    const choices = await reach((access) => checkStart(access, { repository, sandbox, machine })).catch(() => undefined)
    if (choices && !choices.chosen && choices.accounts.length > 1)
      throw new Problem(SEVERAL)
  }

  private checkLimits({ started }: Chat, known: Session[]) {
    if (started.size >= MOST_STARTED)
      throw new Problem(`This chat started ${started.size} remote sessions already, and can't start more. Send the next prompt to one of them.`)
    const working = known.filter(({ id, state }) => started.has(id) && state !== "idle" && state !== "notCloned").length
    if (working >= MOST_WORKING)
      throw new Problem(`${working} remote sessions of this chat are still at work, and it can't have more at once. Wait for one with remote_read, or stop one.`)
  }

  private async send(input: Record<string, unknown>, context: ToolContext) {
    const [root, id] = await this.maySee(input, context)
    const what = written(input)
    const sent = await this.idFor(root, context, [id, what])
    await send(id, sent.id, what, [], context.signal, { byAgent: true })
    return "The prompt was sent. Use remote_read with wait to see what comes of it."
  }

  private async read(input: Record<string, unknown>, context: ToolContext) {
    const [root, id] = await this.maySee(input, context)
    const wait = Math.min(Math.max(Number(input.wait) || 0, 0), LONGEST_WAIT) * 1000
    const now = await settled(id, wait, context.signal)
    let conversation = await read(id, context.signal)
    const { started, approved, allowed } = this.chat(root)
    // The plan doesn't cover what they talk about with its agent themselves.
    if (approved.has(id) && !started.has(id) && !allowed.has(id) && personWrote(conversation)) {
      await this.allow(context, id, `Read ${nameOf(titleOf(now))} on ${nameOf(now.machineName)}, where you wrote to the agent yourself`)
      conversation = await read(id, context.signal)
    }
    await this.updates.heard(now, conversation).catch(() => {})
    const waiting = now.waiting.length ? "\nA prompt still waits until the agent can read it." : ""
    return marked(`${nameOf(titleOf(now))}\n${visible(stateOf(now))}${waiting}\n\n${excerpt(conversation, input.before as number | undefined)}`)
  }

  private async stop(input: Record<string, unknown>, context: ToolContext) {
    const [root, id] = await this.maySee(input, context)
    const { started, approved } = this.chat(root)
    if (!started.has(id) && !approved.has(id)) throw new Problem("Only the person can stop this session, because this chat didn't start it.")
    await ask((access) => stop(access, id, { byAgent: true }))
    return "The remote agent is stopping."
  }

  /** Names of machines and AI connections are in every plan, so the agent has to be allowed to know them. */
  private async plan(run: PlanTool["run"], input: Record<string, unknown>, context: ToolContext) {
    await this.allow(context, LIST, SEE_NAMES)
    const root = await this.rootOf(context.sessionID)
    const { location } = await this.context.session.get({ sessionID: context.sessionID as never })
    const { text, plan, proposed, sessions = [] } = await run(input, {
      chat: root,
      folder: location.directory,
      signal: context.signal,
      idFor: async (what) => (await this.idFor(root, context, what)).id,
    })
    for (const id of sessions) this.chat(root).approved.add(id)
    // Now, so that news about it reach the agent together with this, and don't start it once more.
    if (proposed) await this.updates.follow(plan, root).catch((error) => console.error("swarm: updates", error))
    await this.updates.look(plan)
    return text
  }

  /** Sessions of the person need an answer of their own. This chat's and those of its plans don't. */
  private async maySee(input: Record<string, unknown>, context: ToolContext): Promise<[root: string, id: string]> {
    const id = words(input.session)
    const root = await this.rootOf(context.sessionID)
    const { started, approved, allowed } = this.chat(root)
    // Without asking the server again, whose answer could get lost.
    if (started.has(id) || approved.has(id) || allowed.has(id)) return [root, id]
    // The same for one that doesn't exist and one that is someone else's.
    if (!/^[0-9a-f-]{36}$/.test(id)) throw new Problem("There is no such remote session. Use an id from remote_list.")
    const one = await look(id)
    // Others read along there, so only the person writes to them.
    if (one.bot) throw new Problem("That session belongs to a bot of the person. Only they can use it.")
    await this.allow(context, id, `Read ${nameOf(titleOf(one))} on ${nameOf(one.machineName)}, and send prompts to its agent${one.withoutAsking ? ", which works without asking" : ""}`)
    return [root, id]
  }

  private async allow(context: ToolContext, key: string, what: string) {
    return this.inTurn(await this.rootOf(context.sessionID), (chat) => this.allowNow(chat, context, key, what))
  }

  private async allowNow(chat: Chat, context: ToolContext, key: string, what: string) {
    if (chat.allowed.has(key)) return
    context.signal.throwIfAborted()
    await this.context.permission.assert({
      sessionID: context.sessionID,
      agent: context.agent,
      source: { type: "tool", messageID: context.messageID, id: context.id },
      action: `${ACTION}: ${what}. This counts for the whole chat.`,
      resources: [what],
    })
    chat.allowed.add(key)
  }

  private chat(root: string): Chat {
    let chat = this.chats.get(root)
    if (!chat) this.chats.set(root, (chat = { allowed: new Set(), started: new Set(), approved: new Set(), last: Promise.resolve() }))
    return chat
  }

  private async inTurn<T>(root: string, run: (chat: Chat) => Promise<T>): Promise<T> {
    const chat = this.chat(root)
    const mine = chat.last.then(() => run(chat))
    chat.last = mine.catch(() => {})
    return mine
  }

  /** Subagents are part of the chat that they work for. */
  private async rootOf(id: string): Promise<string> {
    for (;;) {
      const { parentID } = await this.context.session.get({ sessionID: id as never })
      if (!parentID) return id
      id = parentID
    }
  }

  /**
   * The ID for something to send. OpenCode may end after it was sent and before the agent heard so,
   * and the agent then sends it again. It gets the same ID, and the server takes that only once.
   */
  private async idFor(root: string, { sessionID, messageID, id: call }: ToolContext, what: unknown): Promise<{ id: string; again: boolean }> {
    const key = `${SENT}${createHash("sha256").update(JSON.stringify([root, what])).digest("hex")}`
    const before = (await this.context.storage.get(key)) as Sent | undefined
    if (before && !(await this.wasReported(before))) return { id: before.id, again: true }
    const sent: Sent = { id: randomUUID(), sessionID, messageID, call, at: Date.now() }
    await this.context.storage.set(key, sent)
    return { id: sent.id, again: false }
  }

  /** Whether the agent heard that it was sent, so that the same again is meant to be another one. */
  private async wasReported({ sessionID, messageID, call }: Sent) {
    const messages = await this.context.session.context({ sessionID: sessionID as never })
    const message = messages.find(({ id }) => id === messageID)
    if (message?.type !== "assistant") return true
    return message.content.some((part) => part.type === "tool" && part.id === call && part.state.status === "completed")
  }

  private async forgetOld() {
    let after: string | undefined
    do {
      const page = await this.context.storage.scan({ prefix: SENT, ...(after ? { after } : {}) })
      for (const { key, value } of page.entries) if ((value as Sent).at < Date.now() - DAY) await this.context.storage.remove(key)
      after = page.next
    } while (after && !this.left.aborted)
  }
}

type Sent = { id: string; sessionID: string; messageID: string; call: string; at: number }

const MOST_LISTED = 30
const SESSION = { type: "string", description: "The id of the remote session" }

const written = (input: Record<string, unknown>) => {
  const prompt = words(input.prompt)
  if (!prompt) throw new Problem("Write a prompt.")
  return `${FROM_AGENT}\n\n${prompt}`
}
