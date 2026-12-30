// The plugin in the container `phones`, where each person has an OpenCode that shows all of their remote sessions.
// Nobody opens them there with `/swarm`, so this brings them in and keeps the list up to date. Once a session is
// there, `native.ts` follows it as anywhere else.

import type { Plugin } from "@opencode/plugin"
import { Rpc } from "@opencode/plugin/rpc"
import { createHash } from "node:crypto"
import { setTimeout as sleep } from "node:timers/promises"

import { forPhones } from "./account.ts"
import { Link, Pace } from "./link.ts"
import { type Bound, register as registerNative, shut } from "./native.ts"
import { agentOf, entriesAfter, folderOf, machineAt, prepareFolder, PROVIDER, type Start } from "./native-session.ts"
import { fromPhone } from "./phone-files.ts"
import { historyOf } from "./phones-history.ts"
import { all, pageOf, reach } from "./remote.ts"
import { machines, modelOf, type Session } from "./server.ts"
import { inLine, titleOf } from "./text.ts"

/** How many sessions are always there. Older ones stay on the web page. */
const NEWEST = 50
/** How many to get from the server at once. */
const AT_ONCE = 6
/** How often to look for new ones, in milliseconds. */
const OFTEN = 3_000
const LONGEST_REST = 15_000
const MOST_LISTED = 200
const LONGEST_NAME = 60

const PHONES = "oc-swarm-phones"
const Phones = Rpc.define({
  id: PHONES,
  methods: {
    /** The keeper asks this once OpenCode listens at this address, and waits until the list is complete. */
    fill: {
      input: {
        type: "object",
        properties: { address: { type: "string" } },
        required: ["address"],
        additionalProperties: false,
      },
      output: { type: "object", additionalProperties: false },
    },
    /** Adds a model in the folder of a machine, because services don't list all that sessions use. */
    offer: {
      input: {
        type: "object",
        properties: { model: { type: "string" } },
        required: ["model"],
        additionalProperties: false,
      },
      output: { type: "object", additionalProperties: false },
    },
  },
  events: {},
})

type Local = {
  id: string
  /** One that began on a phone has none at first. */
  title?: string
  time: { archived?: number }
  location: { directory: string }
  metadata?: { swarm?: Start }
}
/** What the server said about a session when it was copied, and which name it has had from there since. */
type Copied = { when: string; title: string }

export async function register(context: Plugin.Context, left: AbortSignal) {
  const isMachine = (await machineAt(context.location.directory)) !== undefined
  // First, because nothing else may ever answer here.
  const native = isMachine ? await registerNative(context, left) : void (await shut(context))
  let sessions: Sessions | undefined
  await context.rpc.register(Phones, {
    fill: async (input) => {
      if (!isMachine) await (sessions ??= new Sessions(context, left, (input as { address: string }).address)).filled
      return {}
    },
    offer: async (input) => {
      await native?.offer((input as { model: string }).model)
      return {}
    },
  })
}

/** The same one each time, so that the app still knows it after the copies here were thrown away. */
const localId = (remote: string) => `ses_${createHash("sha256").update(remote).digest("hex").slice(0, 26)}`
const copiedIn = (local: string) => `phones/${local}`
const boundIn = (local: string) => `native/${local}`
const whenOf = ({ activeAt, state }: Session) => [activeAt, state].join()

class Sessions {
  /** Once the list is complete for the first time. */
  readonly filled: Promise<void>
  private readonly context: Plugin.Context
  private readonly left: AbortSignal
  private readonly address: string

  constructor(context: Plugin.Context, left: AbortSignal, address: string) {
    this.context = context
    this.left = left
    this.address = address
    this.filled = this.fill()
    void this.filled.then(() => this.follow()).catch(() => {})
  }

  /** The server may be busy, or start later than this. */
  private async fill() {
    const pace = new Pace(new Link(() => {}), 0, OFTEN)
    while (!this.left.aborted) {
      if (await this.update(true).then(() => true, this.report)) return
      await pace.rest(false, this.left)
    }
  }

  private async follow() {
    const pace = new Pace(new Link(() => {}), OFTEN, LONGEST_REST)
    let worked = true
    while (!this.left.aborted) {
      await pace.rest(worked, this.left)
      worked = await this.update(false).catch(this.report)
    }
  }

  private report = (error: unknown) => {
    if (!this.left.aborted) console.error("swarm: sessions for phones", error)
    return false
  }

  /**
   * Brings in what is new. What was here already only needs that at the start, because after that it is followed.
   * Says whether all of it worked. One session that can't be copied doesn't keep the others away.
   */
  private async update(first: boolean) {
    const [remote, places] = await Promise.all([all(), reach(machines)])
    const names = new Set(places.map(({ name }) => name))
    const wanted = remote.filter(({ state }, at) => at < NEWEST || state !== "idle")
    for (const { machineName } of wanted) names.add(machineName)
    for (const name of names) await this.open(name)
    // After the server's list, so that a session that was just started from here is known.
    const local = await this.list()
    const active = new Set(Object.keys((await this.ask<{ data: object }>("GET", "/api/session/active")).data))
    const known = new Map(local.flatMap((one) => (one.metadata?.swarm?.remote ? [[one.metadata.swarm.remote, one]] : [])))
    const isStarting = local.some(({ id, metadata }) => !metadata?.swarm?.remote && active.has(id))
    let worked = true
    const missing: { session: Session; before?: Local }[] = []
    for (const session of wanted) {
      const before = known.get(session.id)
      if (!before) {
        if (!isStarting) missing.push({ session })
      } else if (first && !active.has(before.id) && (await this.isOld(before.id, session)))
        missing.push({ session, before })
      else if (!(await this.name(before, session).then(() => true, this.report))) worked = false
    }
    // The oldest first, because OpenCode takes the last one that came for the newest.
    missing.reverse()
    for (let at = 0; at < missing.length; at += AT_ONCE) {
      const some = missing.slice(at, at + AT_ONCE)
      const entries = some.map(({ session }) => entriesAfter(forPhones!, session.id, 0, this.left))
      for (const [index, found] of (await Promise.allSettled(entries)).entries()) {
        const { session, before } = some[index]!
        try {
          if (found.status === "rejected") throw found.reason
          await this.copy(session, found.value, before)
        } catch (error) {
          if (this.left.aborted) throw error
          worked = this.report(error)
        }
      }
    }
    const still = new Set(remote.map(({ id }) => id))
    for (const [id, one] of known) if (!still.has(id) && !active.has(one.id)) await this.remove(one.id)
    return worked
  }

  /** Whether something happened in it that isn't here. A prompt that never left stays, and is followed instead. */
  private async isOld(local: string, session: Session) {
    if ((await this.copied(local))?.when === whenOf(session)) return false
    const bound = (await this.context.storage.get(boundIn(local))) as Bound | undefined
    if (bound?.prompt && !bound.prompt.done) return false
    const messages = await this.context.session.context({ sessionID: local as never })
    return !messages.some((one) => (one as { metadata?: { swarm?: { why?: string } } }).metadata?.swarm?.why)
  }

  private copied = async (local: string) => (await this.context.storage.get(copiedIn(local))) as Copied | undefined

  /** The AI names a session after its first prompt. A name that someone gave it on the phone stays. */
  private async name({ id, title }: Local, session: Session) {
    const copied = (await this.copied(id)) ?? { when: "", title: title ?? "" }
    const now = session.title ? titleOf(session) : (title ?? (await this.firstWords(id)))
    if (!now || copied.title === now) return
    if (!title || title === copied.title) await this.ask("PATCH", `/api/session/${id}`, { title: now })
    await this.context.storage.set(copiedIn(id), { ...copied, title: now } satisfies Copied)
  }

  /** What stands in for a name until the server knows one. */
  private async firstWords(local: string) {
    const messages = await this.context.session.context({ sessionID: local as never })
    const first = messages.find(({ type }) => type === "user")
    return first?.type === "user" ? inLine(fromPhone(first).text).slice(0, LONGEST_NAME) : ""
  }

  private async copy(session: Session, entries: Parameters<typeof historyOf>[0], before?: Local) {
    const { machineName, machineId } = session
    const local = before?.id ?? localId(session.id)
    const archived = before?.time.archived
    const title = titleOf(session)
    const own = before?.title && before.title !== (await this.copied(local))?.title ? before.title : title
    const directory = folderOf(machineName)
    const id = modelOf(session) ?? `none/${session.model}`
    const at = Date.parse(session.activeAt ?? "") || Date.now()
    const agent = agentOf(machineName)
    const model = { providerID: PROVIDER, id }
    const { messages, seen, prompt } = historyOf(entries, { local, agent, model, at, working: session.state !== "idle", page: await pageOf(forPhones!, session.id) })
    await this.ask("POST", `/api/rpc/${PHONES}/offer${within(directory)}`, { input: { model: id } })
    if (before) await this.remove(local)
    const bound: Bound = { machine: machineId ?? "", remote: session.id, model: id, seen, ...(prompt && { prompt: { ...prompt, done: true } }) }
    // Before it is there, so that nobody goes on with it from the beginning.
    await this.context.storage.set(boundIn(local), bound)
    const start: Start = { remote: session.id, ...(machineId && { machine: machineId }) }
    await this.ask("POST", "/api/experimental/session/import", {
      info: {
        id: local,
        // OpenCode puts in the right one.
        projectID: "global",
        agent,
        model,
        title: own,
        cost: 0,
        tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
        // Nobody has to be told about what happened before.
        time: { created: at, updated: at, idle: at, viewed: at, ...(archived && { archived }) },
        location: { directory },
        metadata: { swarm: start },
      },
      messages,
      location: { directory },
    })
    await this.context.storage.set(copiedIn(local), { when: whenOf(session), title } satisfies Copied)
  }

  private async remove(local: string) {
    await this.ask("DELETE", `/api/session/${local}`)
    for (const key of [copiedIn(local), boundIn(local)]) await this.context.storage.remove(key)
  }

  /** Has the plugin run in the folder of a machine, so that sessions there are followed and new ones can start. */
  private async open(machine: string) {
    await prepareFolder(machine, [])
    const path = `/api/rpc/${PHONES}/fill${within(folderOf(machine))}`
    // OpenCode loads it with the first request, and refuses them until it has.
    for (let tries = 0; ; tries++)
      try {
        return await this.ask("POST", path, { input: { address: this.address } })
      } catch (error) {
        if (tries === 100) throw error
        await sleep(50, undefined, { signal: this.left })
      }
  }

  /** Also the archived ones. */
  private async list() {
    const found: Local[] = []
    let cursor = ""
    do {
      const { data, cursor: more } = await this.ask<{ data: Local[]; cursor: { next: string | null } }>(
        "GET",
        `/api/session?limit=${MOST_LISTED}${cursor && `&cursor=${encodeURIComponent(cursor)}`}`,
      )
      found.push(...data)
      cursor = (data.length === MOST_LISTED && more.next) || ""
    } while (cursor)
    return found
  }

  /** Asks this OpenCode itself, for what plugins can't do in any other way. */
  private async ask<T>(method: string, path: string, body?: object): Promise<T> {
    const who = Buffer.from(`opencode:${process.env.SWARM_PHONES_PASSWORD}`).toString("base64")
    const response = await fetch(this.address + path, {
      method,
      headers: { authorization: `Basic ${who}`, ...(body && { "content-type": "application/json" }) },
      signal: this.left,
      ...(body && { body: JSON.stringify(body) }),
    })
    const text = await response.text()
    // Without the answer, which can have parts of a session in it.
    if (!response.ok) throw new Error(`${method} ${path.split("?")[0]}: ${response.status}`)
    return (text ? JSON.parse(text) : undefined) as T
  }
}

const within = (directory: string) => `?${new URLSearchParams({ "location[directory]": directory })}`
